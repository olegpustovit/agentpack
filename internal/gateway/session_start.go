package gateway

import (
	"bytes"
	"context"
	"crypto/rand"
	"crypto/sha256"
	"database/sql"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"github.com/olegpustovit/agentpack/internal/gateway/crew"
	"io"
	"io/fs"
	"net/http"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"time"

	"github.com/olegpustovit/agentpack/internal/acp"
	"github.com/olegpustovit/agentpack/internal/gateway/mcp"
	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/gateway/projectartifacts"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

func (g *Gateway) registerSessions(mux routeRegistrar) {
	mux.HandleFunc("POST "+crewBuildStartPath, g.serveCrewBuildStart)
	mux.HandleFunc("POST /api/local/sessions/{id}/presence", g.servePresence)
	mux.HandleFunc("DELETE /api/local/sessions/{id}/presence", g.servePresence)
	mux.HandleFunc("GET /api/sessions", g.serveSessions)
	mux.HandleFunc("GET /api/sessions/{id}", g.serveSessionRow)
	mux.HandleFunc("GET /api/sessions/{id}/shells", g.serveChatShells)
	mux.HandleFunc("POST /api/sessions/{id}/detach-shell", g.detachShell)
	mux.HandleFunc("POST /api/sessions", g.serveStartSession)
	mux.HandleFunc("POST /api/sessions/{id}/fork", g.serveForkSession)
	mux.HandleFunc("POST /api/sessions/{id}/harness", g.serveSwitchHarness)
	mux.HandleFunc("POST /api/sessions/{id}/tools", g.setChatTools)
	mux.HandleFunc("POST /api/sessions/{id}/stop", g.serveStopSession)
	mux.HandleFunc("PATCH /api/sessions/{id}", g.serveUpdateSession)
	mux.HandleFunc("POST /api/sessions/{id}/restart", g.serveRestartSession)
	mux.HandleFunc("POST /api/sessions/{id}/resume", g.serveResumeSession)
}

func (g *Gateway) serveStartSession(w http.ResponseWriter, r *http.Request) {
	var input chatStartRequest
	// 28 MiB holds MaxBlobBytes of images as base64, plus the rest of the request.
	if !network.ReadJSONLimit(w, r, &input, 28<<20) {
		return
	}
	name, err := network.NormalizeSessionName(input.Name)
	if err != nil {
		badRequest(w, err.Error())
		return
	}
	input.Name = name
	if input.ChatStartOptions != (network.ChatStartOptions{}) || len(input.Config) > 0 {
		if input.Transport != "acp" || !input.ChatStartOptions.Valid() || !network.ValidConfigSelections(input.Config) {
			http.Error(w, "agent options must be valid ACP choices for a chat", http.StatusBadRequest)
			return
		}
	}
	if err := checkFirstImages(input); err != nil {
		http.Error(w, err.Error(), http.StatusBadRequest)
		return
	}
	actor, ok := session.ActorFrom(r.Context())
	if !ok {
		actor = session.BrowserActor(g.auth.email(r))
	}
	// Only the verified peer hosting the chat can attest that its agent made the request.
	if chat := r.Header.Get(mesh.StartChatHeader); callerOf(r.Context()) == callerPeer &&
		actor.Account && !actor.ForwardedBrowser && input.Transport == "acp" && input.ParentID == "" && network.ValidSessionID(chat) {
		origin, err := session.StoredSession(r.Context(), g.store.Reader, chat)
		if err != nil && !errors.Is(err, session.ErrSessionNotFound) {
			fail(w, r, err)
			return
		}
		if err == nil && origin.NodeID == actor.StableNodeID && origin.Transport == "acp" && actor.CanWriteSession(origin) {
			actor.Chat, actor.Agent = origin.ID, origin.Harness
		}
	}
	if trace := r.URL.Query().Get("retry_start"); trace != "" {
		info, err := g.retryChatPreparation(r.Context(), actor, input.ID, trace)
		writeSessionStart(w, r, info, err)
		return
	}
	if input.Transport == "shell" {
		if input.GitHub != nil {
			badRequest(w, "shell sessions cannot start from a GitHub repository")
			return
		}
		g.startShell(w, r, actor, input)
		return
	}
	if input.Transport == "acp" || (input.ID != "" && input.Transport != "terminal") {
		if input.ID == "" {
			input.ID = "session-" + network.RandomToken()[:32]
		}
		info, err := g.claimChatStart(r.Context(), actor, input)
		writeSessionStart(w, r, info, err)
		return
	}
	info, err := g.claimTerminalStart(r.Context(), actor, input)
	writeSessionStart(w, r, info, err)
}

func (g *Gateway) serveForkSession(w http.ResponseWriter, r *http.Request) {
	source, err := g.forkSource(r.Context(), r.PathValue("id"))
	if err != nil {
		http.Error(w, "session unavailable", http.StatusNotFound)
		return
	}
	if source.Transport != "acp" || source.AgentSessionID == "" {
		http.Error(w, "only ACP sessions with a native session ID can be forked", http.StatusBadRequest)
		return
	}
	if !session.AuthorizeWrite(w, r, source) {
		return
	}
	actor, ok := session.ActorFrom(r.Context())
	if !ok {
		actor = session.BrowserActor(g.auth.email(r))
	}
	var input struct {
		ID       string `json:"id"`
		ParentID string `json:"parent_id"`
		Name     string `json:"name"`
	}
	// Agentpack tools can set a helper’s parent and display name.
	if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 4<<10)).Decode(&input); err != nil && !errors.Is(err, io.EOF) {
		http.Error(w, "invalid request", http.StatusBadRequest)
		return
	}
	name, err := network.NormalizeSessionName(input.Name)
	if err != nil {
		badRequest(w, err.Error())
		return
	}
	if input.ID == "" {
		input.ID = "session-" + network.RandomToken()[:32]
	}
	info, err := g.claimChatStart(r.Context(), actor, chatStartRequest{
		ID: input.ID, Directory: source.Directory, Harness: source.Harness,
		Mode: source.Mode, Transport: "acp", ParentID: input.ParentID, Name: name, Tools: &source.Tools,
		forkSessionID: source.AgentSessionID, definitionRoot: source.DefinitionRoot,
		forkKeepNativeSubagents: source.KeepNativeSubagents,
		forkCodeMode:            source.CodeMode,
		forkReplaceShell:        source.ReplaceShell,
		forkAccountPrivate:      source.IsAccountPrivate(),
	})
	writeSessionStart(w, r, info, err)
}

func (g *Gateway) forkSource(ctx context.Context, id string) (session.SessionInfo, error) {
	info, cached := sessionRow(ctx, id)
	if !cached {
		var err error
		info, err = session.StoredSession(ctx, g.store.Reader, id)
		if err != nil {
			return session.SessionInfo{}, err
		}
	}
	local, err := g.nodeID(ctx)
	if err != nil {
		return session.SessionInfo{}, err
	}
	if info.NodeID != local || !info.ArchivedAt.IsZero() {
		return session.SessionInfo{}, session.ErrSessionUnavailable
	}
	return info, nil
}

func (g *Gateway) serveSwitchHarness(w http.ResponseWriter, r *http.Request) {
	var input struct {
		Harness string `json:"harness"`
	}
	if !network.ReadJSON(w, r, &input) {
		return
	}
	if _, err := network.HarnessTarget(input.Harness); err != nil {
		http.Error(w, "unknown agent", http.StatusBadRequest)
		return
	}
	if !g.authorizeACPWriteByID(w, r, r.PathValue("id")) {
		return
	}
	info, err := g.switchHarness(r.Context(), r.PathValue("id"), input.Harness)
	switch {
	case errors.Is(err, session.ErrSessionNotFound):
		http.Error(w, "session not found", http.StatusNotFound)
	case errors.Is(err, errResumeConflict):
		http.Error(w, errResumeConflict.Error(), http.StatusConflict)
	case errors.Is(err, errNotResumable):
		http.Error(w, errNotResumable.Error(), http.StatusBadRequest)
	case err != nil:
		http.Error(w, "Couldn't switch the chat's agent.", http.StatusInternalServerError)
	default:
		network.WriteJSON(w, publicSession(info))
	}
}

func (g *Gateway) serveStopSession(w http.ResponseWriter, r *http.Request) {
	if !g.authorizeACPWriteByID(w, r, r.PathValue("id")) {
		return
	}
	requestID := r.Header.Get("Idempotency-Key")
	if requestID != "" && !network.ValidOperationID(requestID) {
		http.Error(w, "invalid stop request ID", http.StatusBadRequest)
		return
	}
	if err := g.stopSession(r.Context(), r.PathValue("id"), requestID); err != nil {
		fail(w, r, err)
		return
	}
	network.WriteJSON(w, map[string]bool{"stopped": true})
}

func (g *Gateway) serveUpdateSession(w http.ResponseWriter, r *http.Request) {
	var input struct {
		Name   *string `json:"name"`
		Closed *bool   `json:"closed"`
	}
	if !network.ReadJSON(w, r, &input) {
		return
	}
	if !g.authorizeACPWriteByID(w, r, r.PathValue("id")) {
		return
	}
	if input.Closed != nil {
		g.setSessionClosed(w, r, *input.Closed)
		return
	}
	if input.Name == nil {
		http.Error(w, "name is required", http.StatusBadRequest)
		return
	}
	name, err := network.NormalizeSessionName(*input.Name)
	if err != nil {
		http.Error(w, err.Error(), http.StatusBadRequest)
		return
	}
	info, err := network.RenameSession(r.Context(), g.store, g.options.Home, r.PathValue("id"), name)
	switch {
	case errors.Is(err, session.ErrSessionNotFound):
		http.Error(w, "session not found", http.StatusNotFound)
	case errors.Is(err, session.ErrSessionUnavailable):
		http.Error(w, "session unavailable", http.StatusBadGateway)
	case err != nil:
		http.Error(w, "could not save session name", http.StatusInternalServerError)
	default:
		network.WriteJSON(w, publicSession(info))
	}
}

func (g *Gateway) serveRestartSession(w http.ResponseWriter, r *http.Request) {
	var input struct {
		network.RestartOperation
		GitIdentity *string `json:"git_identity"`
	}
	if !network.ReadJSON(w, r, &input) {
		return
	}
	if input.OperationID == "" && input.GitIdentity != nil {
		input.OperationID = network.RandomToken()[:32]
	}
	if !network.ValidOperationID(input.OperationID) {
		http.Error(w, "restart requires a valid operation_id", http.StatusBadRequest)
		return
	}
	if !g.authorizeACPWriteByID(w, r, r.PathValue("id")) {
		return
	}
	id := r.PathValue("id")
	if input.GitIdentity != nil {
		lock := &g.gitIdentityRestarts[int(sha256.Sum256([]byte(id))[0])%len(g.gitIdentityRestarts)]
		lock.Lock()
		defer lock.Unlock()
		if err := g.saveGitIdentityRestart(r.Context(), id, input.OperationID, *input.GitIdentity); err != nil {
			gitIdentityFailure(w, r, err)
			return
		}
	}
	if err := network.RestartWorker(r.Context(), g.options.Home, id, input.OperationID); err != nil {
		if event := obs.From(r.Context()); event != nil {
			event.Fail(err)
		}
		if errors.Is(err, network.ErrWorkerControlRejected) {
			http.Error(w, "session restart was rejected", http.StatusConflict)
		} else {
			http.Error(w, "restart outcome unavailable; retry with the same operation_id", http.StatusBadGateway)
		}
		return
	}
	network.WriteJSON(w, map[string]bool{"restarted": true})
}

func (g *Gateway) setSessionClosed(w http.ResponseWriter, r *http.Request, closed bool) {
	ctx, id := r.Context(), r.PathValue("id")
	var stamp int64
	query := "UPDATE sessions SET closed_at=? WHERE id=? AND archived_at=0"
	if closed {
		stamp = time.Now().UnixNano()
		query = "UPDATE sessions SET closed_at=CASE WHEN closed_at=0 THEN ? ELSE closed_at END WHERE id=? AND archived_at=0"
	}
	var saved int64
	err := g.store.DB.QueryRowContext(ctx, query+" RETURNING closed_at", stamp, id).Scan(&saved)
	switch {
	case errors.Is(err, sql.ErrNoRows):
		http.Error(w, "session unavailable", http.StatusConflict)
	case err != nil:
		if event := obs.From(ctx); event != nil {
			event.Fail(err)
		}
		http.Error(w, "Couldn't update the session.", http.StatusInternalServerError)
	default:
		if closed {
			g.dropAutoResume(id)
			g.finishClosedSession(ctx, id, saved, saved == stamp)
		}
		network.WriteJSON(w, map[string]bool{"closed": closed})
	}
}

// The worker's owner handles the side effects after either a local Close or replication.
func (g *Gateway) finishClosedSession(ctx context.Context, id string, stamp int64, removeWorktree bool) {
	if _, active := g.closingChats.LoadOrStore(id, struct{}{}); active {
		return
	}
	if !g.beginBackground(&g.operations) {
		g.closingChats.Delete(id)
		return
	}
	obs.Go("gateway.close_stop", func() {
		defer g.operations.Done()
		defer g.closingChats.Delete(id)
		ctx, cancel := context.WithTimeout(context.WithoutCancel(ctx), network.WorkerRequestTimeout(http.MethodPost, "/stop"))
		defer cancel()
		ctx, event := obs.Start(ctx, "gateway", "close_stop")
		defer event.End()
		event.Set("session_id", id)
		info, err := session.StoredSession(ctx, g.store.Reader, id)
		if err != nil {
			event.Fail(err)
			return
		}
		local, err := g.nodeID(ctx)
		if err != nil {
			event.Fail(err)
			return
		}
		if session.SessionTimestamp(info.ClosedAt) != stamp || !info.ArchivedAt.IsZero() {
			return
		}
		if info.NodeID != local {
			g.closeCodeMCP(ctx, id, false)
			return
		}
		g.dropAutoResume(id)
		if err := g.stopSession(ctx, id, ""); err != nil {
			event.Fail(err)
			return
		}
		event.Fail(network.ParkActiveGoalStopped(ctx, g.store.DB, id))
		if removeWorktree {
			g.removeClosedWorktree(ctx, info)
		}
	})
}

func (g *Gateway) serveResumeSession(w http.ResponseWriter, r *http.Request) {
	var input struct {
		Text string `json:"text"`
	}
	if !network.ReadJSON(w, r, &input) {
		return
	}
	if !g.authorizeACPWriteByID(w, r, r.PathValue("id")) {
		return
	}
	queueID := r.Header.Get("Idempotency-Key")
	if queueID != "" && !network.ValidOperationID(queueID) {
		http.Error(w, "invalid prompt ID", http.StatusBadRequest)
		return
	}
	info, err := g.resumeSession(r.Context(), r.PathValue("id"), input.Text, queueID)
	switch {
	case errors.Is(err, session.ErrSessionNotFound):
		http.Error(w, "session not found", http.StatusNotFound)
	case errors.Is(err, errResumeConflict):
		http.Error(w, errResumeConflict.Error(), http.StatusConflict)
	case errors.Is(err, errNotResumable), errors.Is(err, errUnknownFolder):
		http.Error(w, err.Error(), http.StatusBadRequest)
	case err != nil:
		if event := obs.From(r.Context()); event != nil {
			event.Fail(err)
		}
		http.Error(w, "Couldn't resume the chat.", http.StatusInternalServerError)
	default:
		if input.Text == "" {
			queueID = ""
		}
		network.WriteJSON(w, struct {
			session.SessionInfo
			Queued string `json:"queued,omitempty"`
		}{publicSession(info), queueID})
	}
}

type chatStartRequest struct {
	network.ChatStartOptions
	Config         map[string]json.RawMessage `json:"config,omitempty"`
	ID             string                     `json:"id,omitempty"`
	Directory      string                     `json:"directory"`
	Harness        string                     `json:"harness"`
	Mode           string                     `json:"mode"`
	Transport      string                     `json:"transport,omitempty"`
	AgentSessionID string                     `json:"agent_session_id,omitempty"`
	Resume         string                     `json:"resume,omitempty"`
	ParentID       string                     `json:"parent_id,omitempty"`
	Name           string                     `json:"name,omitempty"`
	Place          string                     `json:"place,omitempty"`
	FirstMessage   string                     `json:"first_message,omitempty"`
	Tools          *bool                      `json:"tools,omitempty"`

	GitIdentity *string             `json:"git_identity,omitempty"`
	GitHub      *gitHubSessionStart `json:"github,omitempty"`

	// Worktree is "new" or an existing worktree of Directory; Carry brings uncommitted changes.
	Worktree     string `json:"worktree,omitempty"`
	WorktreeName string `json:"worktree_name,omitempty"`
	Carry        bool   `json:"carry,omitempty"`
	// Packages and MCPServers are added to a GitHub clone before its agent starts.
	Packages   []string                  `json:"packages,omitempty"`
	MCPServers []registry.MCPServerInput `json:"mcp_servers,omitempty"`
	// FirstImages travel with the first message; omitempty keeps older claim fingerprints.
	FirstImages []firstImage `json:"first_images,omitempty"`

	crewLink                *session.CrewLink
	crewProjectKey          string
	forkSessionID           string
	definitionRoot          string
	worktreeBase            string
	forkKeepNativeSubagents bool
	forkCodeMode            bool
	forkReplaceShell        bool
	forkAccountPrivate      bool
}

var errStartInstallOwner = errors.New("only the owner can add MCP servers or Library packages")

type startPlan struct {
	chatStartRequest
	Fork string `json:"fork,omitempty"`
}

type firstImage struct {
	Name   string `json:"name"`
	Width  int    `json:"width"`
	Height int    `json:"height"`
	Data   []byte `json:"data"`
}

// checkFirstImages refuses a request before it claims anything.
func checkFirstImages(input chatStartRequest) error {
	if len(input.FirstImages) == 0 {
		return nil
	}
	if input.Transport != "acp" || input.ID == "" {
		return errors.New("attachments need a chat with a request ID")
	}
	if len(input.FirstImages) > network.MaxPromptImages {
		return errors.New("too many attachments")
	}
	total := 0
	for _, image := range input.FirstImages {
		total += len(image.Data)
		if total > network.MaxBlobBytes {
			return errors.New("attachments are over 20 MiB")
		}
		if image.Width < 0 || image.Height < 0 || len(image.Data) == 0 {
			return errors.New("invalid attachment")
		}
	}
	return nil
}

var (
	errStartClaim           = errors.New("session ID already claimed")
	errInvalidChatID        = errors.New("invalid chat ID")
	errInvalidTerminalID    = errors.New("invalid terminal session ID")
	errTerminalStartUnknown = errors.New("terminal launch outcome unknown. Check this session before starting another")
	errResumeOwnFolder      = errors.New("a resumed conversation keeps its own folder")
)

const insertStartClaim = `INSERT INTO session_start_requests (session_id, fingerprint)
	SELECT ?, ? WHERE NOT EXISTS (SELECT 1 FROM sessions WHERE id=?) ON CONFLICT(session_id) DO NOTHING`

const startPreparationFailed = "start_preparation_failed"
const startWorkerFailed = "start_failed"

func clientSessionToken(id string) string {
	token, prefixed := strings.CutPrefix(id, "session-")
	if !prefixed || !network.ValidSessionID(id) || len(token) != 32 || token != strings.ToLower(token) {
		return ""
	}
	if _, err := hex.DecodeString(token); err != nil {
		return ""
	}
	return token
}

func startFingerprint(actor session.Actor, input chatStartRequest) [sha256.Size]byte {
	return sha256.Sum256(network.MustRawJSON(struct {
		Actor   session.Actor
		Input   chatStartRequest
		Fork    string            `json:",omitempty"`
		Crew    *session.CrewLink `json:",omitempty"`
		Project string            `json:",omitempty"`
		Private bool              `json:",omitempty"`
	}{actor, input, input.forkSessionID, input.crewLink, input.crewProjectKey, input.forkAccountPrivate}))
}

func (g *Gateway) claimChatStart(ctx context.Context, actor session.Actor, input chatStartRequest) (session.SessionInfo, error) {
	token := clientSessionToken(input.ID)
	if input.Transport != "acp" || token == "" {
		return session.SessionInfo{}, errInvalidChatID
	}
	fingerprint := startFingerprint(actor, input)
	if info, err := readStartClaim(ctx, g.store.Reader, input.ID, fingerprint[:]); !errors.Is(err, sql.ErrNoRows) {
		return info, err
	}
	if err := g.validateGitIdentityOverride(ctx, actor, input.GitIdentity); err != nil {
		return session.SessionInfo{}, err
	}
	directory := filepath.Clean(input.Directory)
	if input.GitHub != nil {
		if _, err := g.gitHubStartIdentity(ctx, actor, input); err != nil {
			return session.SessionInfo{}, err
		}
		// The checkout discovers its own path. The browser only has a preview.
		directory = ""
	}
	if len(input.Packages) > 0 || len(input.MCPServers) > 0 {
		if input.GitHub == nil {
			return session.SessionInfo{}, fmt.Errorf("%w: packages are added only to a new clone", errGitHubInput)
		}
		// The same rule as POST /api/mcp/servers and Library installs.
		if len(input.MCPServers) > 0 || slices.ContainsFunc(input.Packages, projectartifacts.IsLibraryInstall) {
			if owner, err := g.isOwner(session.WithActor(ctx, actor)); err != nil || !owner {
				return session.SessionInfo{}, errors.Join(errStartInstallOwner, err)
			}
		}
	}
	info := session.SessionInfo{
		ID: input.ID, Directory: directory, DefinitionRoot: input.definitionRoot, Harness: input.Harness,
		Mode: input.Mode, Transport: input.Transport, AgentSessionID: network.CmpOr(input.AgentSessionID, input.Resume),
		ParentID: input.ParentID, Name: input.Name, StartedBy: &actor, GitIdentity: input.GitIdentity,
		ConversationState: "starting", Reachable: true, CrewLink: input.crewLink, ProjectKey: input.crewProjectKey,
	}
	// An agent's top-level start remembers its creator so the list can nest it.
	if input.ParentID == "" {
		info.OriginID = actor.Chat
	}
	if input.forkSessionID != "" {
		info.Tools = input.Tools != nil && *input.Tools
		info.KeepNativeSubagents = input.forkKeepNativeSubagents
		info.CodeMode = input.forkCodeMode
		info.ReplaceShell = input.forkReplaceShell
		info.AccountPrivate = input.forkAccountPrivate
	} else if err := g.applyAgentDefaults(ctx, &info, input.Tools); err != nil {
		return session.SessionInfo{}, err
	}
	if input.crewLink != nil && harnessHasCodeMode(info.Harness) {
		info.Tools, info.CodeMode = true, true
	}
	if input.Worktree != "" && info.AgentSessionID != "" {
		return session.SessionInfo{}, errResumeOwnFolder
	}
	source := info
	if input.forkSessionID != "" {
		source.AgentSessionID = input.forkSessionID
	}
	if err := network.AuthorizeACPResume(ctx, g.store, actor, source); err != nil {
		return session.SessionInfo{}, err
	}
	if input.GitHub != nil {
		// Checking the worktree requires the repository on disk. The repository already names the project.
		info.ProjectOrigin = network.CanonicalOrigin(strings.ToLower("github.com/" + input.GitHub.Owner + "/" + input.GitHub.Name))
		info.ProjectKey = info.ProjectOrigin
	} else if input.Worktree == "new" {
		if !g.startableDirectory(ctx, actor, info.Directory) {
			return session.SessionInfo{}, errUnknownFolder
		}
		// A failed preparation must not resume in the main folder by mistake.
		info.Directory = ""
	} else if input.Worktree != "" {
		if err := g.preflightSessionWorktree(ctx, actor, input); err != nil {
			return session.SessionInfo{}, err
		}
		info.Directory = ""
	} else if folder, ok := g.workspaceFor(ctx, info.Directory); ok {
		if main, _, err := worktreeMain(ctx, folder, info.Directory); err == nil && g.startableDirectory(ctx, actor, main) {
			info.WorktreeOf = main
			if info.DefinitionRoot == "" {
				info.DefinitionRoot = g.definitionRootFor(ctx, main, info.Directory)
			}
		} else if !g.startableDirectory(ctx, actor, info.Directory) {
			return session.SessionInfo{}, errUnknownFolder
		}
	} else if !g.startableDirectory(ctx, actor, info.Directory) {
		return session.SessionInfo{}, errUnknownFolder
	}
	var err error
	if info.NodeID, err = g.nodeID(ctx); err != nil {
		return session.SessionInfo{}, err
	}
	// The worktree has no folder yet; list the chat under its main folder's project meanwhile.
	if input.GitHub == nil && input.Worktree != "" {
		git, _ := paths.LookPathForBackground("git")
		info.WorktreeOf = filepath.Clean(input.Directory)
		info.ProjectOrigin = network.ProjectOrigin(ctx, git, info.WorktreeOf)
		info.ProjectKey = network.CmpOr(info.ProjectKey, network.ProjectKey(ctx, git, info.NodeID, info.WorktreeOf))
	}
	if info.Directory != "" {
		if info.FolderID, err = network.FolderIdentity(info.Directory); err != nil {
			return session.SessionInfo{}, err
		}
	}
	info.StartedAt = time.Now().UTC()
	info.LastUsed = info.StartedAt
	args, err := session.SessionValues(info)
	if err != nil {
		return session.SessionInfo{}, err
	}
	// Hashed outside the write transaction; the bytes are stored after it commits.
	var images []acp.PromptImage
	for _, image := range input.FirstImages {
		sum := sha256.Sum256(image.Data)
		images = append(images, acp.PromptImage{Sha: hex.EncodeToString(sum[:]),
			Name: network.SanitizePromptImageName(image.Name), Width: image.Width, Height: image.Height})
	}
	mentions := crew.PromptMentions(ctx, g.store, actor, info, input.FirstMessage)
	claim := fingerprint[:]
	if input.GitHub != nil || input.Worktree != "" || input.forkSessionID != "" {
		// The transcript owns the prompt and blobs. Keep the workspace and fork source for retries.
		plan := startPlan{chatStartRequest{Directory: input.Directory, GitHub: input.GitHub,
			Worktree: input.Worktree, WorktreeName: input.WorktreeName, Carry: input.Carry,
			Packages: input.Packages, MCPServers: input.MCPServers}, input.forkSessionID}
		claim = append(claim, network.MustRawJSON(plan)...)
	}
	inserted := false
	err = state.Transaction(ctx, g.store.DB, func(tx *sql.Tx) error {
		if input.crewLink != nil {
			var enabled bool
			if err := tx.QueryRowContext(ctx, "SELECT EXISTS(SELECT 1 FROM users WHERE email=? AND incarnation=? AND disabled=0)", actor.User, actor.Incarnation).Scan(&enabled); err != nil {
				return err
			}
			if !enabled {
				return errStartClaim
			}
		}
		result, err := tx.ExecContext(ctx, insertStartClaim, info.ID, claim, info.ID)
		if err != nil {
			return err
		}
		count, err := result.RowsAffected()
		if err != nil || count == 0 {
			return err
		}
		inserted = true
		if _, err := tx.ExecContext(ctx, session.InsertSessionSQL, args...); err != nil {
			return err
		}
		if err := network.SaveChatStartOptions(ctx, tx, info.ID, input.ChatStartOptions, input.Config); err != nil {
			return err
		}
		if prompt := strings.TrimSpace(input.FirstMessage); prompt != "" || len(images) > 0 {
			message := acp.PromptInput{Text: prompt, Images: images, QueueID: token, Mentions: mentions}
			if actor.Chat != "" && input.ParentID == "" {
				message.From = &acp.PromptFrom{Session: actor.Chat, Agent: actor.Agent, Kind: "start"}
			}
			return appendStartingPrompt(ctx, tx, info.ID, network.QueuedPrompt{ID: token, Input: message})
		}
		return nil
	})
	if err != nil {
		return session.SessionInfo{}, err
	}
	if !inserted {
		existing, err := readStartClaim(ctx, g.store.Reader, input.ID, fingerprint[:])
		if errors.Is(err, sql.ErrNoRows) {
			err = errStartClaim
		}
		return existing, err
	}
	// The blobs must be there before the worker reads the queued prompt.
	if err := g.storeFirstImages(ctx, info.ID, input.FirstImages); err != nil {
		failedCtx, event := obs.Start(context.WithoutCancel(ctx), "gateway", "store_first_images")
		event.Set("session_id", info.ID)
		event.Fail(err)
		g.failStart(failedCtx, info, errors.New("The attached files could not be saved. Start the chat again."), "")
		event.End()
		return session.StoredSession(context.WithoutCancel(ctx), g.store.Reader, info.ID)
	}
	g.noteNamedSecrets(ctx, actor, info, input.FirstMessage)
	g.startInBackground(ctx, info, input.forkSessionID, &input)
	return info, nil
}

// storeFirstImages writes a new chat's images to its blob store. A failed advertisement only costs
// peers their hint of where the bytes are, so it does not fail the start.
func (g *Gateway) storeFirstImages(ctx context.Context, id string, images []firstImage) error {
	if len(images) == 0 {
		return nil
	}
	dir, err := sessionBlobDir(g.options.Home, id)
	if err != nil {
		return err
	}
	for _, image := range images {
		sha, err := network.StoreSessionBlob(dir, image.Data)
		if err != nil {
			return err
		}
		if err := network.AdvertiseBlob(context.WithoutCancel(ctx), g.store, id, sha, int64(len(image.Data))); err != nil {
			_, event := obs.Start(ctx, "gateway", "advertise_first_image")
			event.Set("session_id", id)
			event.Fail(err)
			event.End()
		}
	}
	return nil
}

func readStartClaim(ctx context.Context, db *sql.DB, id string, fingerprint []byte) (session.SessionInfo, error) {
	var existing []byte
	if err := db.QueryRowContext(ctx, "SELECT fingerprint FROM session_start_requests WHERE session_id=?", id).Scan(&existing); err != nil {
		return session.SessionInfo{}, err
	}
	if len(existing) < sha256.Size || !bytes.Equal(existing[:sha256.Size], fingerprint) {
		return session.SessionInfo{}, errStartClaim
	}
	return session.StoredSession(ctx, db, id)
}

// Retry only the workspace failure named by this notice. A replay after a second failed attempt
// must not start yet another checkout, and a normal start replay never retries preparation.
func (g *Gateway) retryChatPreparation(ctx context.Context, actor session.Actor, id, trace string) (session.SessionInfo, error) {
	if clientSessionToken(id) == "" {
		return session.SessionInfo{}, errInvalidChatID
	}
	g.chatLifecycle.Lock()
	defer g.chatLifecycle.Unlock()
	info, err := session.StoredSession(ctx, g.store.Reader, id)
	if errors.Is(err, session.ErrSessionNotFound) {
		return info, errStartClaim
	}
	if err != nil {
		return info, err
	}
	local, err := g.nodeID(ctx)
	if err != nil {
		return info, err
	}
	if info.NodeID != local || !actor.CanWriteSession(info) || info.Transport != "acp" || !info.ArchivedAt.IsZero() || !info.ClosedAt.IsZero() {
		return session.SessionInfo{}, errStartClaim
	}
	if info.EndedAt.IsZero() {
		return info, nil
	}
	var claim []byte
	if err := g.store.Reader.QueryRowContext(ctx, "SELECT fingerprint FROM session_start_requests WHERE session_id=?", id).Scan(&claim); err != nil {
		return session.SessionInfo{}, err
	}
	if len(claim) <= sha256.Size {
		return session.SessionInfo{}, errStartClaim
	}
	var request chatStartRequest
	if err := json.Unmarshal(claim[sha256.Size:], &request); err != nil {
		return session.SessionInfo{}, fmt.Errorf("read workspace preparation: %w", err)
	}
	now := time.Now().UTC()
	result, err := g.store.DB.ExecContext(ctx, `UPDATE sessions SET conversation_state='starting',ended_at=0,last_used=?
		WHERE id=? AND node_id=`+state.LocalNodeSQL+` AND ended_at=? AND directory='' AND archived_at=0 AND closed_at=0
		AND (SELECT json_extract(body, '$.payload.trace_id') FROM conversation_events
			WHERE session_id=? AND kind='notice' AND json_extract(body, '$.payload.code')=? ORDER BY seq DESC LIMIT 1)=?`,
		session.SessionTimestamp(now), id, session.SessionTimestamp(info.EndedAt), id, startPreparationFailed, trace)
	if err != nil {
		return session.SessionInfo{}, err
	}
	if changed, err := result.RowsAffected(); err != nil || changed != 1 {
		return session.SessionInfo{}, errors.Join(errStartClaim, err)
	}
	info.ConversationState, info.EndedAt, info.LastUsed, info.Reachable = "starting", time.Time{}, now, true
	g.startInBackground(session.WithActor(ctx, actor), info, "", &request)
	return info, nil
}

func (g *Gateway) terminalStartClaim(ctx context.Context, actor session.Actor, id string, fingerprint []byte) (session.SessionInfo, error) {
	info, err := readStartClaim(ctx, g.store.Reader, id, fingerprint)
	if errors.Is(err, session.ErrSessionNotFound) {
		return info, errTerminalStartUnknown
	}
	if err != nil {
		return info, err
	}
	local, err := g.nodeID(ctx)
	if err != nil {
		return session.SessionInfo{}, err
	}
	if info.NodeID != local || info.Transport != "terminal" || !actor.CanWriteSession(info) {
		return session.SessionInfo{}, errStartClaim
	}
	if !info.State.Interactive {
		return session.SessionInfo{}, errTerminalStartUnknown
	}
	info.Reachable = true
	return info, nil
}

// Claim before creating a worktree or launching a worker. Once admitted, a dropped response
// cannot cause a second worker for the same request, even if no terminal row was published yet.
func (g *Gateway) claimTerminalStart(ctx context.Context, actor session.Actor, input chatStartRequest) (session.SessionInfo, error) {
	var fingerprint [sha256.Size]byte
	if input.ID != "" {
		if clientSessionToken(input.ID) == "" {
			return session.SessionInfo{}, errInvalidTerminalID
		}
		fingerprint = startFingerprint(actor, input)
		if info, err := g.terminalStartClaim(ctx, actor, input.ID, fingerprint[:]); !errors.Is(err, sql.ErrNoRows) {
			return info, err
		}
	}
	if err := g.validateGitIdentityOverride(ctx, actor, input.GitIdentity); err != nil {
		return session.SessionInfo{}, err
	}
	if err := g.prepareGitHubStart(ctx, actor, &input); err != nil {
		if event := obs.From(ctx); event != nil {
			event.Fail(err)
		}
		return session.SessionInfo{}, err
	}
	resume := network.CmpOr(input.AgentSessionID, input.Resume)
	if input.Worktree != "" && resume != "" {
		return session.SessionInfo{}, errResumeOwnFolder
	}
	if err := g.preflightSessionWorktree(ctx, actor, input); err != nil {
		return session.SessionInfo{}, err
	}
	if input.ID != "" {
		if !g.beginBackground(&g.starting) {
			return session.SessionInfo{}, errTerminalStartUnknown
		}
		defer g.starting.Done()
		var cancel context.CancelFunc
		ctx, cancel = context.WithTimeout(context.WithoutCancel(ctx), sessionStartTimeout)
		defer cancel()
		claim, err := g.store.DB.ExecContext(ctx, insertStartClaim, input.ID, fingerprint[:], input.ID)
		if err != nil {
			return session.SessionInfo{}, fmt.Errorf("claim terminal start: %w", err)
		}
		inserted, err := claim.RowsAffected()
		if err != nil {
			return session.SessionInfo{}, err
		}
		if inserted == 0 {
			info, err := g.terminalStartClaim(ctx, actor, input.ID, fingerprint[:])
			if errors.Is(err, sql.ErrNoRows) {
				err = errStartClaim
			}
			return info, err
		}
	}
	directory, definitionRoot := input.Directory, ""
	if input.Worktree != "" {
		main := filepath.Clean(input.Directory)
		var err error
		directory, err = g.newSessionWorktree(ctx, actor, main, input.Worktree, input.WorktreeName, input.worktreeBase, input.Carry)
		if err != nil {
			return session.SessionInfo{}, &sessionWorktreeError{err}
		}
		definitionRoot = g.definitionRootFor(ctx, main, directory)
	}
	launched, err := g.startSession(ctx, actor, session.SessionInfo{
		ID: input.ID, Directory: directory, DefinitionRoot: definitionRoot, Harness: input.Harness, Mode: input.Mode,
		Transport: input.Transport, AgentSessionID: resume, ParentID: input.ParentID, Name: input.Name, GitIdentity: input.GitIdentity,
	}, "")
	if err != nil {
		return session.SessionInfo{}, err
	}
	if input.ID == "" {
		return launched, nil
	}
	if launched.ID != input.ID {
		return session.SessionInfo{}, errors.New("terminal worker did not use its claimed session ID")
	}
	return g.terminalStartClaim(ctx, actor, input.ID, fingerprint[:])
}

// launchSession starts a terminal session synchronously. A chat answers at once: its row is written
// as "starting" with a gateway-chosen ID, and pack sync plus the agent launch carry on in the
// background, so the browser can open the chat and type while the agent comes up.
func (g *Gateway) launchSession(ctx context.Context, info session.SessionInfo, forkSessionID string) (session.SessionInfo, error) {
	if info.Transport != "acp" {
		id, err := g.options.Start(ctx, info, forkSessionID)
		info.ID = id
		return info, err
	}
	info.ID = network.NewSessionID()
	info.ConversationState = "starting"
	info.StartedAt = time.Now().UTC()
	info.LastUsed = info.StartedAt
	if err := session.UpsertSession(ctx, g.store.DB, info); err != nil {
		return session.SessionInfo{}, err
	}
	g.startInBackground(ctx, info, forkSessionID, nil)
	return info, nil
}

// Bound the work that can outlive a dropped launch response. A cold chat launch may need the npm
// tree's five-minute download budget before the ACP handshake.
const sessionStartTimeout = 7 * time.Minute

const interruptedStartGrace = 2 * time.Minute

func (g *Gateway) startInBackground(ctx context.Context, info session.SessionInfo, forkSessionID string, request *chatStartRequest) {
	if !g.beginBackground(&g.starting) {
		return
	}
	background := context.WithoutCancel(ctx)
	stopCtx, stop := context.WithCancelCause(background)
	g.startingChats.Store(info.ID, &stop)
	obs.Go("gateway.start_session", func() {
		defer g.starting.Done()
		defer g.startingChats.CompareAndDelete(info.ID, &stop)
		defer stop(nil)
		startCtx, cancel := context.WithTimeout(stopCtx, sessionStartTimeout)
		defer cancel()
		startCtx, event := obs.Start(startCtx, "gateway", "start_session")
		defer event.End()
		event.Set("session_id", info.ID)
		event.Set("harness", info.Harness)
		err := g.prepareChatWorkspace(startCtx, &info, request)
		code := startWorkerFailed
		if err != nil && request != nil && (request.GitHub != nil || request.Worktree != "") {
			code = startPreparationFailed
		}
		if err == nil {
			_, err = g.options.Start(startCtx, info, forkSessionID)
		}
		if err != nil && errors.Is(context.Cause(stopCtx), errStartStopped) {
			// Stopped on purpose (Close, Move): end the row without a failure notice.
			if err := session.EndSession(background, g.store.DB, info.ID, session.TerminalState{}); err != nil {
				_, event := obs.Start(background, "gateway", "end_stopped_start")
				event.Set("session_id", info.ID)
				event.Fail(err)
				event.End()
			}
		} else if err != nil {
			event.Fail(err)
			g.failStart(context.WithoutCancel(startCtx), info, err, code)
		}
	})
}

var errStartStopped = errors.New("stopped while starting")

// stopWorker stops a chat's worker. A chat still launching here has its launch cancelled, which also
// kills a worker that has not announced itself; such a worker refuses /stop while its agent starts.
func (g *Gateway) stopWorker(ctx context.Context, id string) error {
	stop, starting := g.startingChats.Load(id)
	if cancel, ok := stop.(*context.CancelCauseFunc); ok {
		(*cancel)(errStartStopped)
	}
	if err := network.StopWorker(ctx, g.options.Home, id); err != nil && !(starting && errors.Is(err, network.ErrWorkerControlRejected)) {
		return err
	}
	return nil
}

func (g *Gateway) prepareChatWorkspace(ctx context.Context, info *session.SessionInfo, request *chatStartRequest) error {
	if request == nil || (request.GitHub == nil && request.Worktree == "") {
		return g.restoreSessionWorktree(ctx, *info)
	}
	actor, ok := session.ActorFrom(ctx)
	if !ok {
		actor = *info.StartedBy
	}
	if request.GitHub != nil {
		if err := g.prepareGitHubStart(ctx, actor, request); err != nil {
			return fmt.Errorf("could not prepare %s/%s: %w", request.GitHub.Owner, request.GitHub.Name, err)
		}
		var before network.ProjectContents
		if len(request.Packages) > 0 {
			var err error
			if before, err = g.options.Packages(ctx, request.Directory); err != nil {
				return fmt.Errorf("could not read %s: %w", request.Directory, err)
			}
		}
		// No agent runs here yet, so nothing restarts.
		for _, spec := range request.Packages {
			if err := g.options.Install(ctx, request.Directory, spec, false, ""); err != nil {
				return fmt.Errorf("could not add %s: %w", spec, err)
			}
		}
		for _, server := range request.MCPServers {
			if err := g.options.InstallMCP(ctx, request.Directory, server, false); err != nil {
				return fmt.Errorf("could not add %s: %w", server.Name, err)
			}
		}
		if len(request.Packages) > 0 {
			if err := g.startPluginLogins(ctx, actor, request.Directory, before); err != nil {
				return fmt.Errorf("could not choose MCP logins: %w", err)
			}
		}
	}
	main := filepath.Clean(request.Directory)
	info.Directory = main
	if request.Worktree != "" {
		if request.Worktree == "new" {
			if err := g.preflightSessionWorktree(ctx, actor, *request); err != nil {
				return fmt.Errorf("could not create the worktree: %w", err)
			}
		}
		dir, err := g.newSessionWorktree(ctx, actor, main, request.Worktree, request.WorktreeName, request.worktreeBase, request.Carry)
		if err != nil {
			return fmt.Errorf("could not prepare the worktree: %w", err)
		}
		info.Directory = dir
		folder, ok := g.workspaceFor(ctx, dir)
		if !ok {
			return errNotWorktree
		}
		info.WorktreeOf, _, err = worktreeMain(ctx, folder, dir)
		if err != nil {
			return err
		}
		info.DefinitionRoot = g.definitionRootFor(ctx, main, dir)
	}
	var err error
	if info.FolderID, err = network.FolderIdentity(info.Directory); err != nil {
		return err
	}
	result, err := g.store.DB.ExecContext(ctx, "UPDATE sessions SET directory=?,folder_id=?,worktree_of=?,definition_root=? WHERE id=? AND closed_at=0 AND archived_at=0 AND ended_at=0 AND node_id="+state.LocalNodeSQL,
		info.Directory, info.FolderID, info.WorktreeOf, info.DefinitionRoot, info.ID)
	if err != nil {
		return err
	}
	if changed, err := result.RowsAffected(); err != nil || changed != 1 {
		return errors.Join(session.ErrSessionUnavailable, err)
	}
	return nil
}

func (g *Gateway) stopSession(ctx context.Context, id, requestID string) error {
	if requestID == "" {
		if err := g.stopWorker(ctx, id); err != nil {
			return err
		}
		g.closeCodeMCP(ctx, id, false)
		return nil
	}
	record, err := network.ReadWorkerRecord(g.options.Home, id)
	if err != nil && !errors.Is(err, fs.ErrNotExist) {
		return err
	}
	fingerprint := sha256.Sum256([]byte(record.Secret))
	var claimed []byte
	if err := g.store.DB.QueryRowContext(ctx, `INSERT INTO session_stop_requests(session_id,request_id,worker_fingerprint)
		VALUES (?,?,?) ON CONFLICT(session_id,request_id) DO UPDATE SET request_id=excluded.request_id RETURNING worker_fingerprint`,
		id, requestID, fingerprint[:]).Scan(&claimed); err != nil {
		return err
	}
	if record.Secret == "" || !bytes.Equal(claimed, fingerprint[:]) {
		return nil
	}
	if err := network.ControlWorkerRecord(ctx, record, "stop", requestID); err != nil {
		return err
	}
	g.closeCodeMCP(ctx, id, false)
	return nil
}

var (
	errResumeConflict = errors.New("This chat is already running or starting.")
	errNotResumable   = errors.New("This chat cannot be resumed.")
	errUnknownFolder  = errors.New("choose a recent folder from this node")
)

// resumeSession brings a stopped chat back under its own ID: the worker reloads the agent's
// conversation, continues the same transcript and gets prompt (if any) once it runs.
func (g *Gateway) resumeSession(ctx context.Context, id, prompt, queueID string) (session.SessionInfo, error) {
	g.chatLifecycle.Lock()
	defer g.chatLifecycle.Unlock()
	// A worker that died without ending its row is settled first, so the claim below sees it stopped.
	// The person's own message resumes this chat, so the reaper doesn't resume it too.
	g.reapStoppedChatsExcept(ctx, id)
	return g.claimResume(ctx, id, prompt, queueID, false)
}

// claimResume restarts a stopped chat; the caller holds chatLifecycle.
func (g *Gateway) claimResume(ctx context.Context, id, prompt, queueID string, automatic bool) (session.SessionInfo, error) {
	// Whoever claims the chat ends its wait. Deferred, so the wait shows until the row says starting.
	defer g.dropAutoResume(id)
	info, err := session.StoredSession(ctx, g.store.Reader, id)
	if err != nil {
		return session.SessionInfo{}, err
	}
	local, err := g.nodeID(ctx)
	if err != nil {
		return session.SessionInfo{}, err
	}
	// A chat whose agent never started (it wasn't signed in, say) has no agent session; it starts fresh.
	if info.NodeID != local || info.Transport != "acp" || !info.ArchivedAt.IsZero() {
		return session.SessionInfo{}, errNotResumable
	}
	if queueID != "" && prompt != "" {
		seen, err := network.StoredPromptID(ctx, g.store, id, queueID)
		if err != nil || seen {
			return info, err
		}
	}
	if info.EndedAt.IsZero() {
		return session.SessionInfo{}, errResumeConflict
	}
	if err := g.restoreSessionWorktree(ctx, info); err != nil {
		return session.SessionInfo{}, err
	}
	if !g.knownDirectory(ctx, info.Directory) && !g.knownWorktree(ctx, info.Directory) {
		return session.SessionInfo{}, errUnknownFolder
	}
	var fork string
	if info.AgentSessionID == "" {
		var claim []byte
		err := g.store.Reader.QueryRowContext(ctx, "SELECT fingerprint FROM session_start_requests WHERE session_id=?", id).Scan(&claim)
		if err != nil && !errors.Is(err, sql.ErrNoRows) {
			return session.SessionInfo{}, err
		}
		if len(claim) > sha256.Size {
			var plan startPlan
			if err := json.Unmarshal(claim[sha256.Size:], &plan); err != nil {
				return session.SessionInfo{}, fmt.Errorf("read start plan: %w", err)
			}
			fork = plan.Fork
			if fork != "" {
				if info.StartedBy == nil {
					return session.SessionInfo{}, errNotResumable
				}
				source := info
				source.AgentSessionID = fork
				if err := network.AuthorizeACPResume(ctx, g.store, *info.StartedBy, source); err != nil {
					return session.SessionInfo{}, err
				}
			}
		}
	}
	// The claim is atomic, so two resumes cannot start two workers for one chat.
	now := time.Now().UTC()
	err = state.Transaction(ctx, g.store.DB, func(tx *sql.Tx) error {
		result, err := tx.ExecContext(ctx, "UPDATE sessions SET conversation_state='starting',ended_at=0,closed_at=0,last_used=? WHERE id=? AND ended_at>0 AND archived_at=0 AND (closed_at=0 OR NOT ?) AND node_id="+state.LocalNodeSQL, session.SessionTimestamp(now), id, automatic)
		if err != nil {
			return err
		}
		if claimed, err := result.RowsAffected(); err != nil || claimed != 1 {
			return errors.Join(errResumeConflict, err)
		}
		if prompt != "" {
			if queueID == "" {
				queueID = rand.Text()
			}
			return appendStartingPrompt(ctx, tx, id, network.QueuedPrompt{ID: queueID, Input: acp.PromptInput{Text: prompt, QueueID: queueID}})
		}
		return nil
	})
	if err != nil {
		return session.SessionInfo{}, err
	}
	info.ConversationState = "starting"
	info.EndedAt = time.Time{}
	info.ClosedAt = time.Time{}
	info.Reachable = true
	info.LastUsed = now
	g.startInBackground(ctx, info, fork, nil)
	return info, nil
}

// switchHarness hands a chat to another agent. The old agent stops; a fresh session of the new one
// continues the same transcript, and its first prompt carries what came before (handoffContext).
func (g *Gateway) switchHarness(ctx context.Context, id, harness string) (session.SessionInfo, error) {
	g.chatLifecycle.Lock()
	defer g.chatLifecycle.Unlock()
	info, err := session.StoredSession(ctx, g.store.Reader, id)
	if err != nil {
		return session.SessionInfo{}, err
	}
	if info.Transport != "acp" || !info.ArchivedAt.IsZero() {
		return session.SessionInfo{}, errNotResumable
	}
	if info, err = g.stopAndWait(ctx, info); err != nil {
		return session.SessionInfo{}, err
	}
	result, err := g.store.DB.ExecContext(ctx, "UPDATE sessions SET harness=?,agent_session_id='',agent_capabilities='' WHERE id=? AND ended_at>0 AND archived_at=0 AND node_id="+state.LocalNodeSQL, harness, id)
	if err != nil {
		return session.SessionInfo{}, err
	}
	if switched, err := result.RowsAffected(); err != nil || switched != 1 {
		return session.SessionInfo{}, errors.Join(errResumeConflict, err)
	}
	return g.claimResume(ctx, id, "", "", false)
}

// stopAndWait stops a running chat's worker and waits for it to end the row, which it does just
// after it answers the stop. It returns the row as last read; a worker that is slow leaves it running.
func (g *Gateway) stopAndWait(ctx context.Context, info session.SessionInfo) (session.SessionInfo, error) {
	if !info.EndedAt.IsZero() {
		return info, nil
	}
	if err := g.stopWorker(ctx, info.ID); err != nil {
		return info, err
	}
	for deadline := time.Now().Add(15 * time.Second); info.EndedAt.IsZero() && time.Now().Before(deadline); {
		select {
		case <-ctx.Done():
			return info, ctx.Err()
		case <-time.After(100 * time.Millisecond):
		}
		var err error
		if info, err = session.StoredSession(ctx, g.store.Reader, info.ID); err != nil {
			return info, err
		}
	}
	return info, nil
}

// failStart leaves the error in the chat's transcript and ends the row. The notice also keeps the
// row listed, which an empty chat otherwise would not be.
func (g *Gateway) failStart(ctx context.Context, info session.SessionInfo, cause error, code string) {
	err := func() error {
		notice := map[string]any{"title": fmt.Sprintf("Could not start %s", info.Harness), "description": obs.Redact(cause.Error())}
		if event := obs.From(ctx); event != nil && event.TraceID != "" {
			notice["trace_id"] = event.TraceID
		}
		if code != "" {
			notice["code"] = code
		}
		// The chat offers a sign-in in place of the error, with the agent's ways to sign in.
		if network.NeedsSignIn(cause) {
			notice["code"], notice["harness"], notice["methods"] = "auth_required", info.Harness, network.LoginMethods(info.Harness)
		}
		if err := recordStop(ctx, g.store, info.ID, notice); err != nil {
			return err
		}
		// A worker that failed early already ended the row, and hid it for having no prompt yet.
		if _, err := g.store.DB.ExecContext(ctx, "UPDATE sessions SET hidden=0 WHERE id=? AND archived_at=0 AND node_id="+state.LocalNodeSQL, info.ID); err != nil {
			return err
		}
		return session.EndSession(ctx, g.store.DB, info.ID, session.TerminalState{ExitCode: 1})
	}()
	if err != nil {
		_, event := obs.Start(ctx, "gateway", "record_start_failure")
		event.Set("session_id", info.ID)
		event.Fail(err)
		event.End()
	}
}

func (g *Gateway) failInterruptedStart(ctx context.Context, info session.SessionInfo, cause error) {
	code := startWorkerFailed
	if info.Directory == "" {
		code = startPreparationFailed
		cause = errors.New("Workspace preparation was interrupted before the agent connected.")
	}
	failedCtx, event := obs.Start(ctx, "gateway", "interrupted_start")
	defer event.End()
	event.Set("session_id", info.ID)
	event.Fail(cause)
	g.failStart(failedCtx, info, cause, code)
}

// recordStop ends a chat's transcript with why it stopped. Only call it while no worker writes the log.
// It appends the two rows directly instead of restoring the replay tail into a log.
func recordStop(ctx context.Context, store *state.Store, id string, notice map[string]any) error {
	return state.Transaction(ctx, store.DB, func(tx *sql.Tx) error { return recordStopTx(ctx, tx, id, notice) })
}

// recordStopTx is recordStop inside a caller's transaction. A notice that names its own severity keeps it;
// a nil notice records only the exit.
func recordStopTx(ctx context.Context, tx *sql.Tx, id string, notice map[string]any) error {
	now := time.Now()
	entries := []acp.LogEntry{{TS: now.UnixMilli(), Kind: "agent_exit", Payload: json.RawMessage(`{}`)}}
	if notice != nil {
		notice["sessionUpdate"] = "notice"
		if _, set := notice["severity"]; !set {
			notice["severity"] = "error"
		}
		entries = append([]acp.LogEntry{{TS: now.UnixMilli(), Kind: "notice", Payload: network.MustRawJSON(notice)}}, entries...)
	}
	for _, entry := range entries {
		if err := tx.QueryRowContext(ctx, `UPDATE sessions SET last_seq=last_seq+1,last_event_at=?
			WHERE id=? AND archived_at=0 AND node_id=`+state.LocalNodeSQL+` RETURNING last_seq`, now.UnixNano(), id).Scan(&entry.Seq); err != nil {
			return err
		}
		if _, err := tx.ExecContext(ctx, "INSERT INTO conversation_events(session_id,seq,body) VALUES (?,?,?)", id, entry.Seq, string(network.MustRawJSON(entry))); err != nil {
			return err
		}
	}
	return nil
}

// reapStoppedChats ends rows whose worker died without ending them, then settles ended chats that
// still claim a turn, a question or subagents, or whose log has a turn with no end (a worker that
// could not save its exit, say while the database was locked): such a worker never recorded its
// exit. The caller holds chatLifecycle, so a resume cannot claim a row this is writing.
func (g *Gateway) reapStoppedChats(ctx context.Context) { g.reapStoppedChatsExcept(ctx, "") }

// reapStoppedChatsExcept never resumes manual, the chat its caller is about to resume.
func (g *Gateway) reapStoppedChatsExcept(ctx context.Context, manual string) {
	g.reapWorkerEndpoints(ctx)
	g.retireDeadAgents(ctx, manual)
	now := time.Now()
	rows, err := session.QuerySessions(ctx, g.store.Reader, "SELECT "+session.SessionColumns+` FROM sessions WHERE archived_at=0 AND node_id=`+state.LocalNodeSQL+`
 AND ((ended_at>0 AND transport='acp' AND (conversation_state<>'idle' OR subagents<>'' OR waiting<>'' OR json_extract(state,'$.running') OR ended_at>?2))
 OR (ended_at=0 AND closed_at>0)
 OR (ended_at=0 AND last_used<?1 AND (transport<>'acp' OR conversation_state='starting')))`, session.SessionTimestamp(now.Add(-interruptedStartGrace)), session.SessionTimestamp(now.Add(-mcp.AutoResumeWindow)))
	var resume []string
	for _, info := range rows {
		if info.EndedAt.IsZero() {
			if !info.ClosedAt.IsZero() {
				g.finishClosedSession(ctx, info.ID, session.SessionTimestamp(info.ClosedAt), true)
			}
			if info.Transport != "acp" {
				err = errors.Join(err, g.reapUnpublishedWorker(ctx, info, now))
				continue
			}
			// The previous gateway can exit before its start writes a worker endpoint.
			if _, active := g.startingChats.Load(info.ID); !active {
				_, endpointErr := network.ReadWorkerRecord(g.options.Home, info.ID)
				if errors.Is(endpointErr, fs.ErrNotExist) {
					g.failInterruptedStart(ctx, info, errors.New("Startup was interrupted before the agent connected. Send a message to try again."))
				}
			}
			continue
		}
		// A turn cut off by sleep, a reboot or a crash carries on by itself, once per stop window.
		auto := false
		if info.ClosedAt.IsZero() && info.AgentSessionID != "" && info.ID != manual {
			var cutErr error
			auto, cutErr = cutOffTurn(ctx, g.store.Reader, info.ID, time.Now())
			err = errors.Join(err, cutErr)
			auto = auto && !sessionFilesDeferred(info) && (info.CrewLink == nil || !info.CrewLink.TurnChat)
		}
		// A recently ended chat that settled cleanly has nothing to reap.
		if !auto && info.ConversationState == "idle" && len(info.Subagents) == 0 && len(info.Waiting) == 0 && !info.State.Running {
			continue
		}
		if auto {
			resume = append(resume, info.ID)
		}
		// No notice: a dead worker is not the person's concern, and their next message resumes the chat.
		err = errors.Join(err, recordStop(ctx, g.store, info.ID, nil))
		info.State.Running, info.State.Restarting = false, false
		body, marshalErr := json.Marshal(info.State)
		if marshalErr == nil {
			_, marshalErr = g.store.DB.ExecContext(ctx, "UPDATE sessions SET state=?,conversation_state='idle',subagents='',waiting='' WHERE id=? AND ended_at>0 AND node_id="+state.LocalNodeSQL, string(body), info.ID)
		}
		err = errors.Join(err, marshalErr)
	}
	for _, id := range resume {
		if !g.CaughtUp() {
			g.resumeWhenCaughtUp(ctx, id)
			continue
		}
		if _, resumeErr := g.claimResume(ctx, id, mcp.AutoResumePrompt, "", true); resumeErr != nil && !errors.Is(resumeErr, errResumeConflict) {
			err = errors.Join(err, resumeErr)
		}
	}
	if err != nil {
		_, event := obs.Start(ctx, "gateway", "reap_stopped_chats")
		event.Fail(err)
		event.End()
	}
}

// deadAgentQuiet leaves a worker that is replacing its agent time to say so.
const deadAgentQuiet = 15 * time.Second

// retireDeadAgents stops workers that outlived their agent (it crashed or was killed). Such a chat
// shows as stopped while its row stays open, which refuses a resume and leaves the chats that asked
// it waiting forever. manual, the chat being resumed, needs no quiet time.
func (g *Gateway) retireDeadAgents(ctx context.Context, manual string) {
	rows, err := session.QuerySessions(ctx, g.store.Reader, "SELECT "+session.SessionColumns+` FROM sessions WHERE transport='acp' AND ended_at=0 AND closed_at=0 AND archived_at=0
 AND conversation_state<>'starting' AND (last_event_at<?1 OR id=?2) AND node_id=`+state.LocalNodeSQL, time.Now().Add(-deadAgentQuiet).UnixNano(), manual)
	states := network.WorkerStates(ctx, g.options.Home, rows)
	for _, info := range rows {
		live, answered := states[info.ID]
		if _, starting := g.startingChats.Load(info.ID); starting || !answered || live.Running || live.Restarting {
			continue
		}
		_, event := obs.Start(ctx, "gateway", "retire_dead_agent")
		event.Set("session_id", info.ID)
		stopped, stopErr := g.stopAndWait(ctx, info)
		if stopErr == nil && !stopped.EndedAt.IsZero() {
			stopErr = recordStop(ctx, g.store, info.ID, map[string]any{"title": "The agent stopped unexpectedly", "description": "Send a message to resume the chat."})
		}
		event.Fail(stopErr)
		event.End()
	}
	if err != nil {
		_, event := obs.Start(ctx, "gateway", "retire_dead_agents")
		event.Fail(err)
		event.End()
	}
}

// resumeCatchUp bounds how long a cut-off chat waits for sign-ins to sync before it resumes anyway.
const resumeCatchUp = 75 * time.Second

// resumeWhenCaughtUp resumes a cut-off chat once this gateway has caught up, so its agent does not
// start on a sign-in the mesh has already replaced.
// shortcut: a second restart during the wait drops the auto-resume; the chat still resumes on the next message.
func (g *Gateway) resumeWhenCaughtUp(ctx context.Context, id string) {
	if _, pending := g.resumePending.LoadOrStore(id, struct{}{}); pending {
		return
	}
	if !g.beginBackground(&g.starting) {
		g.resumePending.Delete(id)
		return
	}
	g.emitEvent(eventMessage{Topic: "sessions"})
	deadline := g.wallNow().Add(resumeCatchUp)
	ctx = context.WithoutCancel(ctx) // the reap may serve a request; only shutdown ends the wait
	obs.Go("gateway.auto_resume", func() {
		defer g.starting.Done()
		defer g.dropAutoResume(id)
		if !g.awaitCaughtUp(ctx, deadline) {
			return
		}
		g.syncAgentCredentials(ctx, "") // install what arrived before the agent reads its sign-in
		g.chatLifecycle.Lock()
		defer g.chatLifecycle.Unlock()
		if _, pending := g.resumePending.Load(id); !pending {
			return // resumed or switched by hand meanwhile
		}
		if _, err := g.claimResume(ctx, id, mcp.AutoResumePrompt, "", true); err != nil && !errors.Is(err, errResumeConflict) {
			_, event := obs.Start(ctx, "gateway", "auto_resume")
			event.Set("session_id", id)
			event.Fail(err)
			event.End()
		}
	})
}

func (g *Gateway) dropAutoResume(id string) {
	if _, pending := g.resumePending.LoadAndDelete(id); pending {
		g.emitEvent(eventMessage{Topic: "sessions"})
	}
}

// ResumePending reports a cut-off chat still waiting to resume by itself.
func (g *Gateway) ResumePending(id string) bool {
	_, pending := g.resumePending.Load(id)
	return pending
}

// cutOffTurn reads from the log whether a stopped chat may resume by itself: its own last prompt has
// no turn end after it, and it has not resumed by itself within mcp.AutoResumeWindow (the reaper logs
// mcp.AutoResumePrompt as the chat's queued prompt when it does).
func cutOffTurn(ctx context.Context, db *sql.DB, id string, now time.Time) (bool, error) {
	var cut bool
	err := db.QueryRowContext(ctx, `SELECT
 coalesce((SELECT max(seq) FROM conversation_events WHERE session_id=?1 AND kind='prompt'
  AND json_extract(body,'$.payload._subagent') IS NULL),0) >
 coalesce((SELECT max(seq) FROM conversation_events WHERE session_id=?1 AND kind IN ('turn_end','agent_exit')
  AND json_extract(body,'$.payload._subagent') IS NULL),0)
 AND NOT EXISTS(SELECT 1 FROM conversation_events WHERE session_id=?1 AND kind='queued_prompt'
  AND json_extract(body,'$.payload.text.text')=?2 AND json_extract(body,'$.ts')>?3)`,
		id, mcp.AutoResumePrompt, now.Add(-mcp.AutoResumeWindow).UnixMilli()).Scan(&cut)
	return cut, err
}

// runReaper notices workers that died while this gateway runs.
func (g *Gateway) runReaper(ctx context.Context, interval time.Duration) {
	ticker := time.NewTicker(interval)
	defer ticker.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
			g.chatLifecycle.Lock()
			g.reapStoppedChats(ctx)
			g.chatLifecycle.Unlock()
			g.reapAppWorkers(ctx)
			g.closeCodeMCP(ctx, "", false)
		}
	}
}

// endLeftoverStarts ends chats a previous gateway was still starting when it stopped. A worker that
// does come up rewrites its row, which clears ended_at again.
func (g *Gateway) endLeftoverStarts(ctx context.Context) {
	rows, err := session.QuerySessions(ctx, g.store.Reader, "SELECT "+session.SessionColumns+" FROM sessions WHERE conversation_state='starting' AND ended_at=0 AND node_id="+state.LocalNodeSQL)
	for _, info := range rows {
		if _, statErr := os.Stat(filepath.Join(g.options.Home, "network", "sessions", info.ID, "worker.json")); statErr == nil {
			continue
		}
		g.failInterruptedStart(ctx, info, fmt.Errorf("the gateway restarted before %s was ready", info.Harness))
	}
	if err != nil {
		_, event := obs.Start(ctx, "gateway", "end_leftover_starts")
		event.Fail(err)
		event.End()
	}
}
