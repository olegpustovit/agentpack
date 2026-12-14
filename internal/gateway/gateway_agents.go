package gateway

import (
	"cmp"
	"context"
	"crypto/rand"
	"database/sql"
	"errors"
	"fmt"
	"net/http"
	"path/filepath"
	"runtime"
	"slices"
	"sync"
	"time"

	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
	"golang.org/x/sync/singleflight"
)

// Account probes run each CLI, so their answers are kept briefly and refreshed after a sign-in.
const agentAccountsTTL = time.Minute

type agentAccount struct {
	harness.Account
	Harness       string `json:"harness"`
	CheckRequired bool   `json:"check_required,omitempty"`
}

type agentAccounts struct {
	mu       sync.Mutex
	at       time.Time
	accounts []agentAccount
	attempts map[string]*loginAttempt // by harness; one sign-in per agent at a time
	// generation counts finished sign-ins; a probe round that saw an older one isn't kept.
	generation int
	probing    singleflight.Group // concurrent readers share one round of probes
}

// passiveProbes skips native account and usage probes nobody asked for: on macOS they can raise Keychain
// prompts and start agents. Tests turn it off to exercise the probing path.
var passiveProbes = runtime.GOOS == "darwin"

func (c *agentAccounts) read(ctx context.Context, fresh bool) []agentAccount {
	probe := !passiveProbes || fresh
	c.mu.Lock()
	if !fresh && !c.at.IsZero() && (!probe || time.Since(c.at) < agentAccountsTTL) {
		defer c.mu.Unlock()
		return c.accounts
	}
	c.mu.Unlock()
	if !probe {
		var accounts []agentAccount
		for _, agent := range network.Agents {
			if agent.Login == nil {
				continue
			}
			_, err := passiveAgentPath(agent.Target)
			account := harness.Account{Installed: err == nil}
			if account.Installed {
				account.Methods = agent.Login.Methods
			}
			accounts = append(accounts, agentAccount{Account: account, Harness: string(agent.Target), CheckRequired: account.Installed})
		}
		return accounts
	}
	accounts, _, _ := c.probing.Do("accounts", func() (any, error) {
		c.mu.Lock()
		generation := c.generation
		c.mu.Unlock()
		// One reader leaving must not cut the probes short for the others.
		ctx, cancel := context.WithTimeout(context.WithoutCancel(ctx), 20*time.Second)
		defer cancel()
		accounts := make([]agentAccount, len(network.Agents))
		var wg sync.WaitGroup
		for i, agent := range network.Agents {
			if agent.Login == nil {
				continue
			}
			wg.Go(func() {
				account := agent.Login.Account(ctx)
				if account.Installed {
					account.Methods = agent.Login.Methods
					account.SignOut = account.SignedIn && agent.Login.Logout != nil
				}
				accounts[i] = agentAccount{Account: account, Harness: string(agent.Target)}
			})
		}
		wg.Wait()
		accounts = slices.DeleteFunc(accounts, func(account agentAccount) bool { return account.Harness == "" })
		c.mu.Lock()
		defer c.mu.Unlock()
		if generation == c.generation {
			c.at, c.accounts = time.Now(), accounts
		}
		return accounts, nil
	})
	return accounts.([]agentAccount)
}

// forget drops cached accounts after a sign-in or sign-out, including a probe round still running.
func (c *agentAccounts) forget() {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.at = time.Time{}
	c.generation++
}

func (c *agentAccounts) attempt(name, id string) *loginAttempt {
	c.mu.Lock()
	defer c.mu.Unlock()
	if attempt := c.attempts[name]; attempt != nil && attempt.current().ID == id {
		return attempt
	}
	return nil
}

func (g *Gateway) registerAgents(mux routeRegistrar) {
	mux.HandleFunc("GET /api/agent-snapshot", g.serveAgentSnapshot)
	mux.HandleFunc("GET /api/agent-sessions", g.serveAgentSessions)
	mux.HandleFunc("GET /api/agents", func(w http.ResponseWriter, r *http.Request) {
		network.WriteJSON(w, map[string]any{"agents": g.agents.read(r.Context(), r.URL.Query().Get("fresh") == "1")})
	})
	mux.HandleFunc("GET /api/agents/shared", func(w http.ResponseWriter, r *http.Request) {
		agents, err := g.sharedSignIns(r.Context())
		if err != nil {
			fail(w, r, err)
			return
		}
		network.WriteJSON(w, map[string]any{"agents": agents})
	})
	mux.HandleFunc("POST /api/agents/{harness}/login", func(w http.ResponseWriter, r *http.Request) {
		var input struct {
			Method string `json:"method"`
		}
		if !network.ReadJSON(w, r, &input) {
			return
		}
		name := r.PathValue("harness")
		agent, ok := network.AgentEntry(name)
		if !ok {
			http.Error(w, "unknown agent", http.StatusBadRequest)
			return
		}
		event := obs.From(r.Context())
		if event != nil {
			event.Set("harness", name)
		}
		if err := g.requireUnstagedVaultProvider(r.Context()); err != nil {
			fail(w, r, err)
			return
		}
		flow, err := agent.Login.Login(input.Method)
		if err != nil {
			http.Error(w, err.Error(), http.StatusBadRequest)
			return
		}
		// One sign-in per agent: a new one replaces the last, whose command may hold the same login.
		g.agents.mu.Lock()
		if previous := g.agents.attempts[name]; previous != nil {
			previous.Cancel()
		}
		g.agents.mu.Unlock()
		attempt, err := startLogin(flow)
		if err != nil {
			fail(w, r, err)
			return
		}
		g.agents.mu.Lock()
		if g.agents.attempts == nil {
			g.agents.attempts = map[string]*loginAttempt{}
		}
		// A sign-in started at the same moment loses: its command must not keep running unseen.
		if other := g.agents.attempts[name]; other != nil && other != attempt {
			other.Cancel()
		}
		g.agents.attempts[name] = attempt
		g.agents.mu.Unlock()
		obs.Go("gateway.agent_login", func() {
			<-attempt.done
			step := attempt.current()
			_, done := obs.Start(context.Background(), "gateway", "agent_login")
			done.Set("harness", name)
			done.Set("state", step.State)
			if step.State == "failed" {
				done.Set("error", step.Error)
			}
			done.End()
			g.agents.forget()
			if step.State == "done" {
				g.syncAgentCredentials(context.Background(), name) // share the new sign-in now, and continue the chats that waited for it
			}
		})
		step, err := attempt.waitLink(r.Context())
		if err != nil {
			fail(w, r, err)
			return
		}
		network.WriteJSON(w, step)
	})
	mux.HandleFunc("POST /api/agents/{harness}/logout", func(w http.ResponseWriter, r *http.Request) {
		name := r.PathValue("harness")
		agent, ok := network.AgentEntry(name)
		if !ok || agent.Login.Logout == nil {
			http.Error(w, "this agent can't be signed out from here", http.StatusBadRequest)
			return
		}
		if event := obs.From(r.Context()); event != nil {
			event.Set("harness", name)
		}
		err := g.stopSharingAgentCredential(r.Context(), agent.Target, agent.Login, agent.Login.Logout)
		g.agents.forget()
		if err != nil {
			fail(w, r, err)
			return
		}
		network.WriteJSON(w, map[string]bool{"signed_out": true})
	})
	mux.HandleFunc("GET /api/agents/{harness}/login/{id}", func(w http.ResponseWriter, r *http.Request) {
		if attempt := g.agents.attempt(r.PathValue("harness"), r.PathValue("id")); attempt != nil {
			network.WriteJSON(w, attempt.current())
			return
		}
		http.Error(w, "sign-in not found", http.StatusGone)
	})
	mux.HandleFunc("POST /api/agents/{harness}/login/{id}", func(w http.ResponseWriter, r *http.Request) {
		var input struct {
			Input string `json:"input"`
		}
		if !network.ReadJSON(w, r, &input) {
			return
		}
		attempt := g.agents.attempt(r.PathValue("harness"), r.PathValue("id"))
		if attempt == nil {
			http.Error(w, "sign-in not found", http.StatusGone)
			return
		}
		if err := attempt.Submit(r.Context(), input.Input); err != nil {
			http.Error(w, err.Error(), http.StatusConflict)
			return
		}
		network.WriteJSON(w, attempt.current())
	})
	mux.HandleFunc("DELETE /api/agents/{harness}/login/{id}", func(w http.ResponseWriter, r *http.Request) {
		if attempt := g.agents.attempt(r.PathValue("harness"), r.PathValue("id")); attempt != nil {
			attempt.Cancel()
		}
		w.WriteHeader(http.StatusNoContent)
	})
}

// sharedSignIn is how one agent's sign-in is shared on the mesh: metadata only, never the file or its hash.
type sharedSignIn struct {
	Harness        string    `json:"harness"`
	State          string    `json:"state"` // shared, stopped, none or expired
	PublisherNode  string    `json:"publisher_node,omitempty"`
	UpdatedAt      time.Time `json:"updated_at,omitzero"`
	ExpiresAt      time.Time `json:"expires_at,omitzero"`
	RenewerNode    string    `json:"renewer_node,omitempty"`
	RefreshErrorAt time.Time `json:"refresh_error_at,omitzero"`
}

// sharedSignIns reads the replicated rows; it opens no sign-in file.
func (g *Gateway) sharedSignIns(ctx context.Context) ([]sharedSignIn, error) {
	roles, err := g.store.Main(ctx)
	if err != nil {
		return nil, err
	}
	result := []sharedSignIn{}
	for _, agent := range network.Agents {
		if agent.Login == nil || agent.Login.Credential == nil {
			continue
		}
		path := agent.Login.Credential()
		if path == "" {
			continue
		}
		key := agentCredentialKey(agent.Target, path)
		var expiry func([]byte) time.Time
		if agent.Login.FreshnessExpires {
			expiry = agent.Login.Freshness
		}
		shared, err := g.sharedAgentMetadata(ctx, key, expiry)
		if err != nil {
			return nil, err
		}
		row := sharedSignIn{Harness: string(agent.Target), State: "none"}
		if shared.Modified > 0 {
			row.UpdatedAt = time.UnixMilli(shared.Modified).UTC()
		}
		if !shared.SignedIn {
			if shared.Rev > 0 {
				row.State = "stopped"
			}
			result = append(result, row)
			continue
		}
		row.State, row.PublisherNode = "shared", shared.Node
		row.ExpiresAt = shared.ExpiresAt
		if agent.Login.Refresh != nil {
			row.RenewerNode = cmp.Or(roles.MainNode, shared.Node)
			if at, ok := g.refreshFailed.Load(signInRevision{key, shared.Rev}); ok {
				row.RefreshErrorAt = at.(time.Time).UTC()
			}
		}
		if !row.ExpiresAt.IsZero() && row.ExpiresAt.Before(time.Now()) || !row.RefreshErrorAt.IsZero() {
			row.State = "expired"
		}
		result = append(result, row)
	}
	return result, nil
}

// requireOwner admits enabled owners through browser, CLI, MCP or a peer
// forwarding an account. Bare peer identities and unknown actors are denied.
// The local CLI retains setup and shutdown authority before the first account exists.
func (g *Gateway) requireOwner(w http.ResponseWriter, r *http.Request) bool {
	allowed, err := g.isOwner(r.Context())
	if err != nil {
		if event := obs.From(r.Context()); event != nil {
			event.Fail(err)
		}
	}
	if !allowed {
		http.Error(w, "only the owner can change this", http.StatusForbidden)
	}
	return allowed
}

func (g *Gateway) isOwner(ctx context.Context) (bool, error) {
	actor, ok := session.ActorFrom(ctx)
	if !ok || !(actor.Kind == "browser" || actor.Kind == "local" || actor.Kind == "mcp" || actor.Kind == "peer" && actor.Account) {
		return false, nil
	}
	var allowed bool
	err := g.store.Reader.QueryRowContext(ctx, `SELECT EXISTS(
		SELECT 1 FROM users WHERE email=? AND role='owner' AND disabled=0
	) OR (? AND NOT EXISTS(SELECT 1 FROM users))`, actor.User, actor.Kind == "local" && !actor.Account).Scan(&allowed)
	return allowed, err
}

// reloadSignedOutChats restarts this node's chats of harness whose last word was a sign-in request,
// once for each sign-in this machine holds, so they continue without anyone at the browser: a
// running chat restarts its agent, and one that stopped in the last day starts. It runs every
// credential round, not only when a sign-in arrives, since an agent can fail on a token another
// machine rotated just before this one installed the new file. Other chats keep running; their
// agents refresh their own tokens.
func (g *Gateway) reloadSignedOutChats(ctx context.Context, harness string, signIn [32]byte) {
	target, err := network.HarnessTarget(harness)
	if err != nil {
		return
	}
	// Seek the latest notice and any newer reply by kind so long tails don't scan event bodies.
	// Older adapters only said so in the description, which the chat's sign-in card also accepts.
	// Older stopped chats wait for a message, so a sign-in does not start every chat it ever refused.
	waiting, err := session.QuerySessions(ctx, g.store.Reader, "SELECT "+session.SessionColumns+" FROM sessions s WHERE node_id="+state.LocalNodeSQL+
		` AND transport='acp' AND harness IN (?,?) AND closed_at=0 AND archived_at=0 AND (ended_at=0 OR ended_at>?)
		AND (SELECT (json_extract(body,'$.payload.code')='auth_required'
		OR json_extract(body,'$.payload.title')='The agent could not run this prompt' AND json_extract(body,'$.payload.description') LIKE '%Authentication required%'
		OR json_extract(body,'$.payload.title') LIKE 'Could not start %' AND (json_extract(body,'$.payload.description') LIKE '% is not signed in on %'
			OR json_extract(body,'$.payload.description') LIKE '%access token could not be refreshed%'
			OR json_extract(body,'$.payload.description') LIKE '%refresh token was revoked%'))
		AND NOT EXISTS (SELECT 1 FROM conversation_events e
			WHERE e.session_id=s.id AND e.kind IN ('agent_message_chunk','tool_call') AND e.seq>n.seq)
		FROM conversation_events n WHERE n.session_id=s.id AND n.kind='notice' ORDER BY n.seq DESC LIMIT 1)`,
		string(target), target.LauncherName(), session.SessionTimestamp(time.Now().Add(-24*time.Hour)))
	waiting = slices.DeleteFunc(waiting, func(info session.SessionInfo) bool {
		// The swap claims the chat for this sign-in: a chat that fails again on it waits for the next.
		tried, _ := g.signInRetries.Swap(info.ID, signIn)
		return tried == signIn
	})
	if err == nil && len(waiting) == 0 {
		return
	}
	ctx, event := obs.Start(ctx, "gateway", "reload_signed_out_chats")
	event.Set("harness", harness)
	defer event.End()
	if err != nil {
		event.Fail(err)
		return
	}
	states := network.WorkerStates(ctx, g.options.Home, waiting)
	var failures []error
	for _, info := range waiting {
		if !info.EndedAt.IsZero() {
			g.chatLifecycle.Lock()
			_, err = g.claimResume(ctx, info.ID, "", "", true)
			g.chatLifecycle.Unlock()
			if errors.Is(err, errResumeConflict) || errors.Is(err, errNotResumable) {
				err = nil // started by hand meanwhile, or not a chat this machine can resume
			}
		} else if info.State = states[info.ID]; info.State.Running && !network.SessionFilesDeferred(info) {
			_, err = network.RestartWorkerWhenIdle(ctx, g.options.Home, info.ID, rand.Text())
		}
		if err != nil {
			failures = append(failures, fmt.Errorf("session %s: %w", info.ID, err))
		}
	}
	event.Fail(errors.Join(failures...))
}

func (g *Gateway) serveAgentSessions(w http.ResponseWriter, r *http.Request) {
	query := r.URL.Query()
	directory, node, harness := query.Get("directory"), query.Get("node"), query.Get("harness")
	if directory == "" || node != "" || runtime.GOOS == "darwin" && query.Get("explicit") != "1" {
		if directory != "" && node == "" {
			var err error
			node, err = g.nodeID(r.Context())
			if err != nil {
				meshReadError(w, r, err)
				return
			}
		}
		sessions, err := g.meshAgentSessions(r.Context(), node, directory, harness)
		if err != nil {
			meshReadError(w, r, err)
			return
		}
		network.WriteJSON(w, map[string]any{"sessions": sessions})
		return
	}

	if !g.knownDirectory(r.Context(), directory) || harness == "" {
		http.Error(w, "choose a recent folder from this node", http.StatusBadRequest)
		return
	}
	account := sessionAccount(r.Context())
	var definitionRoot, modeName string
	err := g.store.Reader.QueryRowContext(r.Context(), `SELECT definition_root,mode FROM sessions
		WHERE node_id=`+state.LocalNodeSQL+` AND hidden=0 AND transport<>'shell' AND directory=? AND harness=?`+sessionVisibilityFilter+`
		ORDER BY last_used DESC,id DESC LIMIT 1`, filepath.Clean(directory), harness, account).Scan(&definitionRoot, &modeName)
	if err != nil && !errors.Is(err, sql.ErrNoRows) {
		fail(w, r, err)
		return
	}
	sessions, err := network.ListAgentSessions(r.Context(), g.options.Home, directory, harness, definitionRoot, modeName)
	if err != nil {
		fail(w, r, err)
		return
	}
	local, err := g.nodeID(r.Context())
	if err != nil {
		meshReadError(w, r, err)
		return
	}
	folderID, err := network.FolderIdentity(directory)
	if err != nil {
		fail(w, r, err)
		return
	}
	unavailable, err := network.UnavailableNativeIDs(r.Context(), g.store, folderID, harness, account)
	if err != nil {
		meshReadError(w, r, err)
		return
	}
	sessions = slices.Clone(sessions)
	sessions = slices.DeleteFunc(sessions, func(session network.AgentSession) bool { return unavailable[session.ID] })
	for i := range sessions {
		sessions[i].NodeID = local
		sessions[i].Reachable = true
	}
	network.WriteJSON(w, map[string]any{"sessions": sessions})
}
