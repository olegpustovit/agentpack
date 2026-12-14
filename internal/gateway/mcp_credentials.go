package gateway

import (
	"bytes"
	"cmp"
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"maps"
	"net"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"sync"
	"syscall"
	"time"
	"unicode"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
	"golang.org/x/oauth2"
)

// MCP credentials are stored once in the replicated mcp_credentials table and
// reach agents through `agentpack mcp-bridge`, so a login works on every
// paired node, harness, project and mode. Mutable state (token set, status,
// generation) lives in one JSON cell so last-writer-wins replication can never
// mix fields from two refreshes. Main (or the creating node without a Main)
// renews each OAuth credential, with the same renewalTurn takeover as agent
// sign-ins; others ask the renewer over the mesh until it is late.

const (
	mcpStatusConnected  = "connected"
	mcpStatusNeedsLogin = "needs_login"
	// mcpRefreshMargin refreshes a token this long before it expires.
	mcpRefreshMargin = time.Minute
)

var (
	errMCPNeedsLogin           = errors.New("MCP credential needs login")
	errMCPCredentialNotFound   = errors.New("MCP credential not found")
	errMCPRefresherUnreachable = errors.New("MCP credential refresher is unreachable")
	headerNamePattern          = regexp.MustCompile(`^[A-Za-z0-9!#$%&'*+.^_|~-]+$`)
	envNamePattern             = regexp.MustCompile(`^[A-Za-z_][A-Za-z0-9_]*$`)
)

type mcpToken struct {
	AccessToken  string    `json:"access_token"`
	TokenType    string    `json:"token_type,omitempty"`
	RefreshToken string    `json:"refresh_token,omitempty"`
	IssuedAt     time.Time `json:"issued_at"`
	Expiry       time.Time `json:"expiry,omitzero"`
}

type mcpCredentialState struct {
	Generation int64             `json:"generation"`
	Status     string            `json:"status"`
	Headers    map[string]string `json:"headers,omitempty"`
	Env        map[string]string `json:"env,omitempty"`
	Token      *mcpToken         `json:"token,omitempty"`
	Renewer    string            `json:"renewer,omitempty"`
	UpdatedAt  time.Time         `json:"updated_at"`
	UpdatedBy  string            `json:"updated_by,omitempty"`
}

type mcpOAuthClient struct {
	ClientID      string   `json:"client_id"`
	ClientSecret  string   `json:"client_secret,omitempty"`
	AuthURL       string   `json:"auth_url"`
	TokenURL      string   `json:"token_url"`
	AuthStyle     int      `json:"auth_style,omitempty"`
	Scopes        []string `json:"scopes,omitempty"`
	RedirectURL   string   `json:"redirect_url,omitempty"`
	Issuer        string   `json:"issuer,omitempty"`
	RevocationURL string   `json:"revocation_url,omitempty"`
}

type mcpCredential struct {
	ID, Match, Kind, Label, Account, CreatedNode string
	CreatedAt                                    time.Time
	Client                                       mcpOAuthClient
	State                                        mcpCredentialState
	Plugins                                      []string
	sealed                                       bool
}

// MCPCredentialInfo is what lists show: names of headers and variables, never values.
type MCPCredentialInfo struct {
	ID          string    `json:"id"`
	Match       string    `json:"match,omitempty"`
	Kind        string    `json:"kind"`
	Label       string    `json:"label"`
	Account     string    `json:"account"`
	Status      string    `json:"status"`
	Names       []string  `json:"names,omitempty"`
	ExpiresAt   time.Time `json:"expires_at,omitzero"`
	Issuer      string    `json:"issuer,omitempty"`
	CreatedNode string    `json:"created_node,omitempty"`
	CreatedAt   time.Time `json:"created_at"`
	Plugins     []string  `json:"plugins"`
}

// mcpBridgeSecret is what a bridge needs to call its server; it only leaves the gateway to a same-user local CLI or the account's own mesh node.
type mcpBridgeSecret struct {
	Kind       string            `json:"kind"`
	Label      string            `json:"label"`
	Status     string            `json:"status"`
	Headers    map[string]string `json:"headers,omitempty"`
	Env        map[string]string `json:"env,omitempty"`
	Generation int64             `json:"generation"`
	ExpiresAt  time.Time         `json:"expires_at,omitzero"`
	ConnectURL string            `json:"connect_url"`
}

type mcpBroker struct {
	mu      sync.Mutex
	indexMu sync.Mutex
	locks   map[string]*sync.Mutex
	fresh   map[string]mcpBridgeSecret // tokens from the refresher that replication has not delivered yet
	logins  map[string]*mcpLogin
	wake    chan struct{}
	indexed []byte
	// target finds a mesh node's address; nil means the tailnet. Tests point it at a local server.
	target func(context.Context, string) (*url.URL, error)
}

func (b *mcpBroker) lock(id string) *sync.Mutex {
	b.mu.Lock()
	defer b.mu.Unlock()
	if b.locks == nil {
		b.locks = map[string]*sync.Mutex{}
	}
	if b.locks[id] == nil {
		b.locks[id] = &sync.Mutex{}
	}
	return b.locks[id]
}

func (b *mcpBroker) wakeChannel() chan struct{} {
	b.mu.Lock()
	defer b.mu.Unlock()
	if b.wake == nil {
		b.wake = make(chan struct{}, 1)
	}
	return b.wake
}

// credentialsChanged asks the background loop to rewrite the staging index.
func (g *Gateway) credentialsChanged() {
	select {
	case g.mcpBroker.wakeChannel() <- struct{}{}:
	default:
	}
}

func (g *Gateway) connectURL() string {
	return g.preferredOrigin() + "/settings/connections"
}

func mcpCredentialFromRow(row state.MCPCredential) mcpCredential {
	return mcpCredential{ID: row.ID, Match: row.Match, Kind: row.Kind, Label: row.Label, Account: row.Account, CreatedNode: row.CreatedNode, CreatedAt: time.UnixMilli(row.CreatedAt).UTC(), Plugins: row.Plugins, sealed: row.Sealed}
}

func (g *Gateway) decodeMCPCredential(row state.MCPCredential) (mcpCredential, error) {
	credential := mcpCredentialFromRow(row)
	if row.Sealed {
		err := g.withVaultReader(func(codec vaultCodec) error {
			_, payload, err := openSealedMCP(codec, row)
			credential.Client, credential.State = payload.Client, payload.State
			return err
		})
		return credential, err
	}
	if row.Client != "" {
		if err := json.Unmarshal([]byte(row.Client), &credential.Client); err != nil {
			return credential, fmt.Errorf("MCP credential %s has an unreadable client", credential.ID)
		}
	}
	if err := json.Unmarshal([]byte(row.State), &credential.State); err != nil {
		return credential, fmt.Errorf("MCP credential %s has an unreadable state", credential.ID)
	}
	return credential, nil
}

func (g *Gateway) loadMCPRow(ctx context.Context, id string) (state.MCPCredential, error) {
	row, err := g.store.Credentials().MCP(ctx, id)
	if errors.Is(err, sql.ErrNoRows) {
		return row, errMCPCredentialNotFound
	}
	return row, err
}

func (g *Gateway) loadMCPCredential(ctx context.Context, id string) (mcpCredential, error) {
	row, err := g.loadMCPRow(ctx, id)
	if err != nil {
		return mcpCredential{}, err
	}
	return g.decodeMCPCredential(row)
}

func (g *Gateway) listMCPCredentials(ctx context.Context, account string) ([]mcpCredential, error) {
	rows, err := g.store.Credentials().MCPForAccount(ctx, account)
	if err != nil {
		return nil, err
	}
	var credentials []mcpCredential
	for _, row := range rows {
		credential, err := g.decodeMCPCredential(row)
		if err != nil {
			return nil, err
		}
		credentials = append(credentials, credential)
	}
	return credentials, nil
}

func (g *Gateway) writeMCPState(ctx context.Context, id string, next mcpCredentialState) error {
	return g.withMCPSeal(ctx, func(seal state.MCPSeal) error {
		return g.persistMCPState(ctx, id, next, seal)
	})
}

func (g *Gateway) persistMCPState(ctx context.Context, id string, next mcpCredentialState, seal state.MCPSeal) error {
	nodeID, err := g.store.NodeID(ctx)
	if err != nil {
		return err
	}
	next.UpdatedAt, next.UpdatedBy = time.Now().UTC(), nodeID
	data, err := json.Marshal(next)
	if err != nil {
		return err
	}
	// A state written by a newer login wins: a needs-login mark keeps its generation, every other write raised it.
	generation := next.Generation
	if next.Status != mcpStatusNeedsLogin {
		generation--
	}
	changed, err := g.store.Credentials().SetMCPState(ctx, id, string(data), &generation, seal)
	if err != nil {
		return err
	}
	if !changed {
		_, err := g.loadMCPCredential(ctx, id)
		return err
	}
	g.credentialsChanged()
	return nil
}

// saveMCPCredential inserts a credential, or replaces the one of the same
// account, kind, URL and label in place so its ID (and staging) stays put.
func (g *Gateway) saveMCPCredential(ctx context.Context, credential mcpCredential) (string, error) {
	nodeID, err := g.store.NodeID(ctx)
	if err != nil {
		return "", err
	}
	client, err := json.Marshal(credential.Client)
	if err != nil {
		return "", err
	}
	credential.State.UpdatedAt, credential.State.UpdatedBy = time.Now().UTC(), nodeID
	stateData, err := json.Marshal(credential.State)
	if err != nil {
		return "", err
	}
	var id string
	err = g.withMCPSeal(ctx, func(seal state.MCPSeal) error {
		var err error
		id, err = g.store.Credentials().SaveMCP(ctx, state.MCPCredential{Match: credential.Match, Kind: credential.Kind, Label: credential.Label, Account: credential.Account,
			Client: string(client), State: string(stateData), CreatedNode: nodeID}, "mcpc-"+network.RandomToken()[:24], seal)
		return err
	})
	if err != nil {
		return "", err
	}
	g.credentialsChanged()
	return id, nil
}

func (g *Gateway) deleteMCPCredential(ctx context.Context, account, id string) error {
	var revoke native.OAuthRevocation
	err := g.store.Credentials().DeleteMCP(ctx, account, id, func(row state.MCPCredential) error {
		var err error
		revoke, err = g.prepareMCPRemoval(ctx, row)
		return err
	})
	if err != nil {
		return err
	}
	g.credentialsChanged()
	dispatchMCPRevocation(ctx, revoke)
	return nil
}

func (credential mcpCredential) info() MCPCredentialInfo {
	info := MCPCredentialInfo{ID: credential.ID, Match: credential.Match, Kind: credential.Kind, Label: credential.Label, Account: credential.Account,
		Status: credential.State.Status, Issuer: credential.Client.Issuer, CreatedNode: credential.CreatedNode, CreatedAt: credential.CreatedAt, Plugins: credential.Plugins}
	if info.Plugins == nil {
		info.Plugins = []string{}
	}
	for name := range credential.State.Headers {
		info.Names = append(info.Names, name)
	}
	for name := range credential.State.Env {
		info.Names = append(info.Names, name)
	}
	slices.Sort(info.Names)
	if token := credential.State.Token; token != nil {
		info.ExpiresAt = token.Expiry
	}
	return info
}

func (g *Gateway) bridgeSecret(credential mcpCredential) mcpBridgeSecret {
	secret := mcpBridgeSecret{Kind: credential.Kind, Label: credential.Label, Status: credential.State.Status, Generation: credential.State.Generation, ConnectURL: g.connectURL(),
		Headers: credential.State.Headers, Env: credential.State.Env}
	if token := credential.State.Token; token != nil && credential.Kind == mcp.CredentialOAuth {
		kind := token.TokenType
		if kind == "" || strings.EqualFold(kind, "bearer") {
			kind = "Bearer"
		}
		secret.Headers = map[string]string{"Authorization": kind + " " + token.AccessToken}
		secret.ExpiresAt = token.Expiry
	}
	g.mcpBroker.mu.Lock()
	if fresh, ok := g.mcpBroker.fresh[credential.ID]; ok && fresh.Generation > secret.Generation {
		secret = fresh
	}
	g.mcpBroker.mu.Unlock()
	return secret
}

func usable(secret mcpBridgeSecret, now time.Time) bool {
	return secret.Status != mcpStatusNeedsLogin && (secret.ExpiresAt.IsZero() || secret.ExpiresAt.Sub(now) > mcpRefreshMargin)
}

func (credential mcpCredential) mcpPublisher() string {
	return cmp.Or(credential.State.Renewer, credential.CreatedNode)
}

// mcpDue is when a token is renewed ahead of its expiry; zero for a token that never expires.
func mcpDue(token *mcpToken) time.Time {
	if token == nil || token.Expiry.IsZero() {
		return time.Time{}
	}
	return token.IssuedAt.Add(token.Expiry.Sub(token.IssuedAt) * 4 / 5)
}

// mcpRenewal names the renewer (Main, or the machine that last renewed it) and whether this machine
// may renew now: the renewer at once, every other holder once the token is its renewalTurn past due.
func (g *Gateway) mcpRenewal(ctx context.Context, credential mcpCredential, now time.Time) (renewer string, may bool, err error) {
	self, err := g.store.NodeID(ctx)
	if err != nil {
		return "", false, err
	}
	roles, err := g.store.Main(ctx)
	if err != nil {
		return "", false, err
	}
	renewer = cmp.Or(roles.MainNode, credential.mcpPublisher())
	// A Main that released its epoch stops before its successor's row arrives.
	if roles.MainNode == self && !roles.ActsAsMain(self) {
		return renewer, false, nil
	}
	late, err := g.renewalTurn(ctx, roles, credential.mcpPublisher(), self)
	if err != nil {
		return "", false, err
	}
	// shortcut: a token without an expiry is renewed only by its renewer; give it a due time if such servers appear.
	due := mcpDue(credential.State.Token)
	return renewer, renewer == "" || late == 0 || !due.IsZero() && now.Sub(due) >= late, nil
}

// onDemandCatchUp plus the 30 s token call stays inside the bridge's one-minute request.
const onDemandCatchUp = 20 * time.Second

// freshMCPSecret returns a credential ready to send, refreshing an OAuth token that expired or that failedGeneration was rejected with.
func (g *Gateway) freshMCPSecret(ctx context.Context, id string, failedGeneration int64) (mcpBridgeSecret, error) {
	credential, err := g.loadMCPForBridge(ctx, id)
	if err != nil {
		return mcpBridgeSecret{}, err
	}
	secret := g.bridgeSecret(credential)
	if credential.Kind != mcp.CredentialOAuth || secret.Generation > failedGeneration && usable(secret, time.Now()) {
		return secret, nil
	}
	if secret.Status == mcpStatusNeedsLogin {
		return secret, errMCPNeedsLogin
	}
	refresher, may, err := g.mcpRenewal(ctx, credential, g.wallNow())
	if err != nil {
		return secret, err
	}
	if !may {
		remote, err := g.remoteMCPRefresh(ctx, refresher, credential, max(failedGeneration, secret.Generation))
		if err == nil {
			g.mcpBroker.mu.Lock()
			if g.mcpBroker.fresh == nil {
				g.mcpBroker.fresh = map[string]mcpBridgeSecret{}
			}
			g.mcpBroker.fresh[id] = remote
			g.mcpBroker.mu.Unlock()
			return remote, nil
		}
		return secret, err
	}
	// A newer token may still be on its way after a start or wake; an agent is waiting, so not for long.
	g.awaitCaughtUp(ctx, g.wallNow().Add(onDemandCatchUp))
	refreshErr := g.refreshMCPToken(ctx, id, max(failedGeneration, secret.Generation))
	if refreshErr != nil && !errors.Is(refreshErr, errMCPNeedsLogin) {
		return secret, refreshErr
	}
	credential, err = g.loadMCPForBridge(ctx, id)
	if err != nil {
		return secret, err
	}
	return g.bridgeSecret(credential), refreshErr
}

// refreshMCPToken refreshes on this node under the credential's lock, unless
// another refresh already moved past the failed generation.
func (g *Gateway) refreshMCPToken(ctx context.Context, id string, failedGeneration int64) error {
	// Shutdown waits for a refresh asked over HTTP too: its rotated token must reach the table.
	if g.beginBackground(&g.operations) {
		defer g.operations.Done()
	}
	lock := g.mcpBroker.lock(id)
	lock.Lock()
	defer lock.Unlock()
	row, err := g.loadMCPRow(ctx, id)
	if err != nil {
		return err
	}
	authority, authorityErr := g.vaultAuthority(ctx)
	if row.Sealed && (authority != nil || authorityErr != nil) {
		return g.rotateMCPWithAuthority(ctx, authority, authorityErr, row, failedGeneration)
	}
	credential, err := g.decodeMCPCredential(row)
	if err != nil {
		return err
	}
	if proceed, err := g.shouldRefreshMCP(ctx, credential, failedGeneration); !proceed {
		return err
	}
	// Rotation can invalidate the saved refresh token before the DB writes.
	// Hold the same fence from before the provider call through the commit.
	ctx = context.WithoutCancel(ctx)
	if authorityErr != nil {
		return authorityErr
	}
	if authority != nil {
		return errors.New("staged MCP rotation requires a sealed renewable credential")
	}
	if !credential.sealed {
		_, err = g.rotateMCPToken(ctx, credential, nil)
		return err
	}
	return g.withMCPSeal(ctx, func(seal state.MCPSeal) error {
		if seal == nil {
			return errors.New("sealed MCP renewal requires a mesh write fence")
		}
		_, err := g.rotateMCPToken(ctx, credential, seal)
		return err
	})
}

func (g *Gateway) shouldRefreshMCP(ctx context.Context, credential mcpCredential, failedGeneration int64) (bool, error) {
	if credential.State.Generation > failedGeneration && usable(g.bridgeSecret(credential), g.wallNow()) {
		return false, nil
	}
	_, may, err := g.mcpRenewal(ctx, credential, g.wallNow())
	if err != nil {
		return false, err
	}
	if !may {
		return false, errMCPRefresherUnreachable
	}
	return true, nil
}

func (g *Gateway) rotateMCPToken(ctx context.Context, credential mcpCredential, seal state.MCPSeal) (mcpCredential, error) {
	id := credential.ID
	// This node now writes its own state: count past a token the refresher handed out, and stop serving that copy.
	g.mcpBroker.mu.Lock()
	if fresh, ok := g.mcpBroker.fresh[id]; ok {
		credential.State.Generation = max(credential.State.Generation, fresh.Generation)
		delete(g.mcpBroker.fresh, id)
	}
	g.mcpBroker.mu.Unlock()
	token := credential.State.Token
	if token == nil || token.RefreshToken == "" {
		return g.markNeedsLogin(ctx, credential, seal)
	}
	refreshed, err := requestMCPRotation(ctx, credential)
	if err != nil {
		var retrieve *oauth2.RetrieveError
		if !errors.As(err, &retrieve) || retrieve.Response == nil || retrieve.Response.StatusCode >= 500 {
			// Never pass the token endpoint's body on: it may echo credentials.
			return credential, errors.New("MCP token refresh failed: token endpoint unreachable")
		}
		return g.markNeedsLogin(ctx, credential, seal)
	}
	nextState, err := g.mcpRotatedState(ctx, credential, refreshed)
	if err != nil {
		return credential, err
	}
	if err := g.persistMCPState(ctx, id, nextState, seal); err != nil {
		return credential, err
	}
	// A login saved during the refresh outranks it.
	return g.loadMCPCredential(ctx, id)
}

func requestMCPRotation(ctx context.Context, credential mcpCredential) (*oauth2.Token, error) {
	config := oauth2.Config{ClientID: credential.Client.ClientID, ClientSecret: credential.Client.ClientSecret, Scopes: credential.Client.Scopes, RedirectURL: credential.Client.RedirectURL,
		Endpoint: oauth2.Endpoint{AuthURL: credential.Client.AuthURL, TokenURL: credential.Client.TokenURL, AuthStyle: oauth2.AuthStyle(credential.Client.AuthStyle)}}
	client := mcpOutboundClient()
	defer client.CloseIdleConnections()
	return native.RequestOAuthRefresh(ctx, client, &config, credential.State.Token.RefreshToken)
}

func (g *Gateway) mcpRotatedState(ctx context.Context, credential mcpCredential, refreshed *oauth2.Token) (mcpCredentialState, error) {
	nextState := credential.State
	nextState.Generation++
	nextState.Status = mcpStatusConnected
	next := mcpToken{AccessToken: refreshed.AccessToken, TokenType: refreshed.TokenType, RefreshToken: refreshed.RefreshToken, IssuedAt: time.Now().UTC(), Expiry: refreshed.Expiry.UTC()}
	if next.RefreshToken == "" {
		next.RefreshToken = credential.State.Token.RefreshToken
	}
	nextState.Token = &next
	// The machine that renews becomes the renewer, as with agent sign-ins.
	renewer, err := g.store.NodeID(ctx)
	nextState.Renewer = renewer
	return nextState, err
}

func (g *Gateway) markNeedsLogin(ctx context.Context, credential mcpCredential, seal state.MCPSeal) (mcpCredential, error) {
	credential.State.Status = mcpStatusNeedsLogin
	if err := g.persistMCPState(ctx, credential.ID, credential.State, seal); err != nil {
		return credential, err
	}
	current, err := g.loadMCPCredential(ctx, credential.ID)
	if err != nil {
		return credential, err
	}
	if current.State.Status != mcpStatusNeedsLogin {
		return current, nil
	}
	return current, errMCPNeedsLogin
}

func (g *Gateway) remoteMCPRefresh(ctx context.Context, node string, credential mcpCredential, failedGeneration int64) (mcpBridgeSecret, error) {
	if !g.MeshPeer(node) {
		return mcpBridgeSecret{}, errMCPRefresherUnreachable
	}
	ctx, cancel := context.WithTimeout(ctx, 40*time.Second)
	defer cancel()
	targetFor := g.tailnetTarget
	if g.mcpBroker.target != nil {
		targetFor = g.mcpBroker.target
	}
	target, err := targetFor(ctx, node)
	if err != nil {
		return mcpBridgeSecret{}, errMCPRefresherUnreachable
	}
	body, _ := json.Marshal(map[string]int64{"generation": failedGeneration})
	request, err := http.NewRequestWithContext(ctx, http.MethodPost, target.JoinPath("/api/mcp/credentials/"+credential.ID+"/refresh").String(), bytes.NewReader(body))
	if err != nil {
		return mcpBridgeSecret{}, err
	}
	request.Header.Set("Content-Type", "application/json")
	request.Header.Set("X-Agentpack-User", credential.Account)
	request.Header.Set("traceparent", obs.TraceParent(ctx))
	client := &http.Client{Transport: mesh.MutationTransport, CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
	response, err := client.Do(request)
	if err != nil {
		return mcpBridgeSecret{}, errMCPRefresherUnreachable
	}
	defer response.Body.Close()
	switch {
	case response.StatusCode == http.StatusOK:
		var secret mcpBridgeSecret
		if err := json.NewDecoder(io.LimitReader(response.Body, 1<<20)).Decode(&secret); err != nil {
			return mcpBridgeSecret{}, errMCPRefresherUnreachable
		}
		secret.ConnectURL = g.connectURL()
		return secret, nil
	case response.StatusCode == http.StatusConflict:
		return mcpBridgeSecret{}, errMCPNeedsLogin
	case response.StatusCode == http.StatusNotFound && response.Header.Get("Content-Type") == "application/json":
		return mcpBridgeSecret{}, errMCPRefresherUnreachable // an older Main without this route
	default:
		return mcpBridgeSecret{}, errMCPRefresherUnreachable
	}
}

// credentialAccount is the account an actor's credentials belong to.
func credentialAccount(r *http.Request) (session.Actor, string, bool) {
	actor, ok := session.ActorFrom(r.Context())
	if !ok || actor.User == "" {
		return actor, "", false
	}
	switch actor.Kind {
	case "browser":
		return actor, actor.User, true
	case "local", "peer":
		return actor, actor.User, actor.Account
	}
	return actor, "", false
}

func (g *Gateway) ownedMCPRow(w http.ResponseWriter, r *http.Request) (state.MCPCredential, session.Actor, bool) {
	actor, account, ok := credentialAccount(r)
	if !ok {
		http.Error(w, "an enabled account is required for MCP credentials", http.StatusForbidden)
		return state.MCPCredential{}, actor, false
	}
	row, err := g.store.Credentials().MCP(r.Context(), r.PathValue("id"))
	if errors.Is(err, sql.ErrNoRows) || err == nil && row.Account != account {
		http.Error(w, "MCP credential not found", http.StatusNotFound)
		return state.MCPCredential{}, actor, false
	}
	if err != nil {
		credentialFailure(w, r, err)
		return state.MCPCredential{}, actor, false
	}
	return row, actor, true
}

func (g *Gateway) ownedMCPCredential(w http.ResponseWriter, r *http.Request) (mcpCredential, session.Actor, bool) {
	row, actor, ok := g.ownedMCPRow(w, r)
	if !ok {
		return mcpCredential{}, actor, false
	}
	credential, err := g.decodeMCPCredential(row)
	if err != nil {
		credentialFailure(w, r, err)
		return mcpCredential{}, actor, false
	}
	return credential, actor, true
}

// agentEnvName reports whether a variable may reach an agent from a shared secret: nothing that
// changes which programs or libraries run, or agentpack itself. Windows ignores case, so this does too.
func agentEnvName(name string) bool {
	upper := strings.ToUpper(name)
	return envNamePattern.MatchString(name) && upper != "PATH" && upper != "HOME" && upper != "SHELL" &&
		!strings.HasPrefix(upper, "LD_") && !strings.HasPrefix(upper, "DYLD_") && !strings.HasPrefix(upper, "AGENTPACK_") &&
		!strings.HasPrefix(upper, "GIT_")
}

// reservedForAgents refuses an env credential that is given to agents, or is about to be, while it
// holds a name agents never get. Other env credentials, which only local MCP servers read, may.
func reservedForAgents(values map[string]string) error {
	for name := range values {
		if !agentEnvName(name) {
			return fmt.Errorf("the variable %s is reserved and cannot be given to agents", name)
		}
	}
	return nil
}

var secretUseRequest = regexp.MustCompile(`(?i)^(?:(?:can|could|would|will)\s+you\s+)?(?:please[,\s]+)?use\s+(?:(?:my|the)\s+)?`)
var secretUseRefusal = regexp.MustCompile(`(?i)\b(?:do\s+not|don['’]t|never)\s+(?:actually\s+)?use\b`)

// noteNamedSecrets gives a chat the env secret its owner explicitly asks it to use.
// Messages from agents never count: they arrive with a sender, or through an MCP or chat actor.
func (g *Gateway) noteNamedSecrets(ctx context.Context, actor session.Actor, info session.SessionInfo, text string) {
	owner := info.StartedBy
	if !actor.CanStartNewFolder() || network.PromptFromContext(ctx) != nil || owner == nil || !owner.HasAccount() || !actor.SameAccount(*owner) || info.Transport == "shell" {
		return
	}
	text = strings.TrimSpace(text)
	request := secretUseRequest.FindStringIndex(text)
	if request == nil || secretUseRefusal.MatchString(text) {
		return
	}
	line, _, _ := strings.Cut(text[request[1]:], "\n")
	words := secretWords(line)
	if len(words) == 0 {
		return
	}
	credentials, err := g.listMCPCredentials(ctx, owner.User)
	if err != nil {
		obs.From(ctx).Fail(err)
		return
	}
	selected, longest := "", 0
	for _, credential := range credentials {
		if credential.Kind != mcp.CredentialEnv {
			continue
		}
		length := requestedSecretMatch(words, credential)
		if length > longest {
			selected, longest = credential.ID, length
		} else if length != 0 && length == longest {
			selected = ""
		}
	}
	if selected == "" {
		return
	}
	g.chatSecretsMu.Lock()
	defer g.chatSecretsMu.Unlock()
	if !slices.Contains(g.chatSecrets[info.ID], selected) {
		if g.chatSecrets == nil {
			g.chatSecrets = map[string][]string{}
		}
		g.chatSecrets[info.ID] = append(g.chatSecrets[info.ID], selected)
	}
}

func secretWords(text string) []string {
	return strings.FieldsFunc(strings.ToLower(text), func(r rune) bool { return !unicode.IsLetter(r) && !unicode.IsDigit(r) && r != '_' })
}

// A direct object can end at the end of the line or before a purpose, source, or usage constraint.
// Comparing whole words lets "personal OpenAI key" name "OpenAI Key (personal" without selecting OpenAI Key too.
func requestedSecretMatch(words []string, credential mcpCredential) int {
	boundary := func(length int) bool {
		return length == len(words) || slices.Contains([]string{"for", "to", "from", "without", "please"}, words[length])
	}
	label := secretWords(credential.Label)
	if length := len(label); length > 0 && length <= len(words) && boundary(length) {
		target := slices.Clone(words[:length])
		slices.Sort(label)
		slices.Sort(target)
		if slices.Equal(target, label) {
			return length
		}
	}
	for name := range credential.State.Env {
		if words[0] == strings.ToLower(name) && boundary(1) {
			return 1
		}
	}
	return 0
}

// agentSecrets is what the agent of session id gets as environment variables: the env credentials
// that the account which started the session gives to agents, and those the person named in this
// chat. gitOnly is the per-command read of a code mode shell: the Git identity, the named secrets and,
// for a masking worker, the project's secrets.
// Named secrets go only to a worker that redacts (masks): an older one would put their values in
// command output and the chat's history. The machine's local account binding plays no part, and
// names are checked again because rows replicate.
// addProjectSecrets gives an agent the Vault variables its project declares and resolves (bound, or
// matched to the owner's one connection providing the name), so a secret the owner added reaches
// agents in the projects that ask for it. A folder that is no project simply has none.
func (g *Gateway) addProjectSecrets(ctx context.Context, info session.SessionInfo, secrets *network.AgentSecrets) {
	values, err := g.projectsService().AgentEnvironment(ctx, info)
	if err != nil {
		_, event := obs.Start(ctx, "gateway", "project_agent_env")
		event.Set("session_id", info.ID)
		event.Fail(err)
		event.End()
		return
	}
	for name, value := range values {
		if _, set := secrets.Env[name]; set || !agentEnvName(name) {
			continue
		}
		if secrets.Env == nil {
			secrets.Env = map[string]string{}
		}
		secrets.Env[name] = value
		secrets.Masked = append(secrets.Masked, name)
	}
}

func (g *Gateway) agentSecrets(ctx context.Context, id string, gitOnly, masks bool) (network.AgentSecrets, error) {
	var secrets network.AgentSecrets
	var named []string
	if masks {
		g.chatSecretsMu.Lock()
		named = slices.Clone(g.chatSecrets[id])
		g.chatSecretsMu.Unlock()
	}
	info, err := session.StoredSession(ctx, g.store.Reader, id)
	if err != nil {
		return secrets, err
	}
	owner := info.StartedBy
	if info.Transport == "shell" || owner == nil || !owner.HasAccount() || !g.accountEnabled(ctx, owner.User) {
		return secrets, nil
	}
	if gitOnly && len(named) == 0 && !masks {
		return g.agentGitSecrets(ctx, info)
	}
	credentials, err := g.listMCPCredentials(ctx, owner.User)
	if err != nil {
		return secrets, err
	}
	for _, credential := range credentials {
		given := !gitOnly && slices.Contains(credential.Plugins, mcp.AgentsModule)
		if credential.Kind != mcp.CredentialEnv || !given && !slices.Contains(named, credential.ID) {
			continue
		}
		used := false
		for name, value := range credential.State.Env {
			// A NUL byte would stop the agent from starting at all.
			if !agentEnvName(name) || strings.ContainsRune(value, 0) {
				continue
			}
			if secrets.Env == nil {
				secrets.Env = map[string]string{}
			}
			secrets.Env[name], used = value, true
			secrets.Masked = append(secrets.Masked, name)
		}
		if used {
			secrets.Credentials = append(secrets.Credentials, credential.ID)
		}
	}
	// A code mode command reads them again, so a secret added after the chat started reaches it.
	if !gitOnly || masks {
		g.addProjectSecrets(ctx, info, &secrets)
	}
	git, err := g.agentGitSecrets(ctx, info)
	if err != nil {
		_, event := obs.Start(ctx, "git_identity", "agent_env")
		event.Set("session_id", id)
		event.Fail(err)
		event.End()
	}
	if len(git.Env) != 0 {
		if secrets.Env == nil {
			secrets.Env = make(map[string]string, len(git.Env))
		}
		for name := range secrets.Env {
			if _, overridden := git.Env[strings.ToUpper(name)]; overridden {
				delete(secrets.Env, name)
			}
		}
		maps.Copy(secrets.Env, git.Env)
		secrets.Credentials = append(secrets.Credentials, git.Credentials...)
	}
	return secrets, nil
}

func (g *Gateway) agentGitSecrets(ctx context.Context, info session.SessionInfo) (network.AgentSecrets, error) {
	resolved, identity, err := g.resolveGitIdentity(ctx, info.StartedBy.User, info, false)
	if err != nil || identity.ID == "" {
		return network.AgentSecrets{}, err
	}
	env, err := gitIdentityEnv(ctx, g.options.Home, info.Directory, resolved.Remote, identity)
	if err != nil {
		return network.AgentSecrets{}, err
	}
	return network.AgentSecrets{Env: env, Credentials: []string{identity.ID}}, nil
}

func credentialFailure(w http.ResponseWriter, r *http.Request, err error) {
	if event := obs.From(r.Context()); event != nil {
		event.Fail(err)
	}
	switch {
	case errors.Is(err, errMCPNeedsLogin):
		http.Error(w, "MCP credential needs login", http.StatusConflict)
	case errors.Is(err, errMCPConversionPeer):
		http.Error(w, errMCPConversionPeer.Error(), http.StatusConflict)
	case errors.Is(err, errMCPConversionUnsupported):
		http.Error(w, errMCPConversionUnsupported.Error(), http.StatusConflict)
	case errors.Is(err, state.ErrMCPConversionChanged):
		http.Error(w, state.ErrMCPConversionChanged.Error(), http.StatusConflict)
	case errors.Is(err, errMCPCredentialNotFound):
		http.Error(w, "MCP credential not found", http.StatusNotFound)
	default:
		http.Error(w, "MCP credential unavailable", http.StatusServiceUnavailable)
	}
}

func (g *Gateway) accountEnabled(ctx context.Context, email string) bool {
	var enabled bool
	return g.store.Reader.QueryRowContext(ctx, "SELECT EXISTS(SELECT 1 FROM users WHERE email=? AND disabled=0)", email).Scan(&enabled) == nil && enabled
}

func (g *Gateway) validateProjectLogin(w http.ResponseWriter, r *http.Request, account, rawURL, id string) (string, bool) {
	canonical, err := mcp.CanonicalURL(rawURL)
	if err != nil {
		http.Error(w, "an http(s) MCP URL is required", http.StatusBadRequest)
		return "", false
	}
	if id != "" {
		credential, err := g.loadMCPCredential(r.Context(), id)
		if errors.Is(err, errMCPCredentialNotFound) || err == nil && (credential.Account != account || credential.Match != canonical || credential.Kind == mcp.CredentialEnv) {
			http.Error(w, "MCP credential not found", http.StatusNotFound)
			return "", false
		}
		if err != nil {
			credentialFailure(w, r, err)
			return "", false
		}
	}
	return canonical, true
}

func (g *Gateway) registerMCPCredentials(mux routeRegistrar) {
	mux.HandleFunc(mcpFinishRotationRoute, g.finishCommittedMCP)
	mux.HandleFunc(mcpConvertRoute, g.serveConvertLegacyMCP)
	mux.HandleFunc(mcpProofRoute, g.serveMCPConversionProof)
	// shortcut: the pick is checked against the caller's account, not the account bound to the project's machine; when they differ the resolver falls back to the first login. Check the bound account if mixed-account meshes need it.
	mux.HandleFunc("PUT /api/projects/mcp-login", func(w http.ResponseWriter, r *http.Request) {
		_, account, ok := credentialAccount(r)
		if !ok {
			http.Error(w, "an enabled account is required for MCP credentials", http.StatusForbidden)
			return
		}
		var input struct {
			Directory  string `json:"directory"`
			URL        string `json:"url"`
			Credential string `json:"credential"`
		}
		if !network.ReadJSON(w, r, &input) {
			return
		}
		if !filepath.IsAbs(input.Directory) {
			http.Error(w, "an absolute directory is required", http.StatusBadRequest)
			return
		}
		canonical, ok := g.validateProjectLogin(w, r, account, input.URL, input.Credential)
		if !ok {
			return
		}
		if g.options.ProjectMCPLogin == nil {
			http.Error(w, "project logins are unavailable on this machine", http.StatusServiceUnavailable)
			return
		}
		if err := g.options.ProjectMCPLogin(r.Context(), input.Directory, canonical, input.Credential); err != nil {
			if event := obs.From(r.Context()); event != nil {
				event.Fail(err)
			}
			http.Error(w, "could not save the project login", http.StatusInternalServerError)
			return
		}
		w.WriteHeader(http.StatusNoContent)
	})
	mux.HandleFunc("GET /api/mcp/credentials", func(w http.ResponseWriter, r *http.Request) {
		actor, account, ok := credentialAccount(r)
		// Names only, so list_secrets may read it too; every other credential route stays closed to MCP.
		if !ok && actor.Kind == "mcp" && actor.User != "" {
			account, ok = actor.User, true
		}
		if !ok {
			http.Error(w, "an enabled account is required for MCP credentials", http.StatusForbidden)
			return
		}
		infos, err := g.listMCPInfos(r.Context(), account)
		if err != nil {
			credentialFailure(w, r, err)
			return
		}
		network.WriteJSON(w, map[string]any{"credentials": infos, "callback_url": g.mcpCallbackURL()})
	})
	mux.HandleFunc("POST /api/mcp/credentials", func(w http.ResponseWriter, r *http.Request) {
		_, account, ok := credentialAccount(r)
		if !ok {
			http.Error(w, "an enabled account is required for MCP credentials", http.StatusForbidden)
			return
		}
		var input struct {
			URL    string            `json:"url"`
			Label  string            `json:"label"`
			Kind   string            `json:"kind"`
			Values map[string]string `json:"values"`
		}
		if !network.ReadJSON(w, r, &input) {
			return
		}
		credential, err := newStaticMCPCredential(account, input.Kind, input.URL, input.Label, input.Values)
		if err != nil {
			http.Error(w, err.Error(), http.StatusBadRequest)
			return
		}
		// Saving the same label replaces the values and keeps the approvals.
		if err := reservedForAgents(credential.State.Env); err != nil {
			existing, listErr := g.listMCPInfos(r.Context(), account)
			if listErr != nil {
				credentialFailure(w, r, listErr)
				return
			}
			if slices.ContainsFunc(existing, func(old MCPCredentialInfo) bool {
				return old.Kind == mcp.CredentialEnv && old.Label == credential.Label && slices.Contains(old.Plugins, mcp.AgentsModule)
			}) {
				http.Error(w, err.Error(), http.StatusBadRequest)
				return
			}
		}
		id, err := g.saveMCPCredential(r.Context(), credential)
		if err != nil {
			credentialFailure(w, r, err)
			return
		}
		network.WriteJSON(w, map[string]string{"id": id})
	})
	// After a machine leaves the mesh: revoke every OAuth login it may hold a copy of, so each needs a fresh sign-in.
	mux.HandleFunc("POST /api/mcp/credentials/revoke-all", func(w http.ResponseWriter, r *http.Request) {
		if err := g.requireUnstagedVaultProvider(r.Context()); err != nil {
			credentialFailure(w, r, err)
			return
		}
		_, account, ok := credentialAccount(r)
		if !ok {
			http.Error(w, "an enabled account is required for MCP credentials", http.StatusForbidden)
			return
		}
		credentials, err := g.listMCPCredentials(r.Context(), account)
		if err != nil {
			credentialFailure(w, r, err)
			return
		}
		revoked := 0
		for _, credential := range credentials {
			if credential.Kind != mcp.CredentialOAuth || credential.State.Token == nil {
				continue
			}
			state := credential.State
			state.Generation++
			state.Status, state.Token = mcpStatusNeedsLogin, nil
			if err := g.writeMCPState(r.Context(), credential.ID, state); err != nil {
				credentialFailure(w, r, err)
				return
			}
			token, client := credential.State.Token, credential.Client
			dispatchMCPRevocation(r.Context(), native.PrepareOAuthRevocation(client.RevocationURL, client.ClientID, client.ClientSecret, token.AccessToken, token.RefreshToken))
			revoked++
		}
		network.WriteJSON(w, map[string]int{"revoked": revoked})
	})
	mux.HandleFunc("DELETE /api/mcp/credentials/{id}", func(w http.ResponseWriter, r *http.Request) {
		_, account, ok := credentialAccount(r)
		if !ok {
			http.Error(w, "an enabled account is required for MCP credentials", http.StatusForbidden)
			return
		}
		err := g.deleteMCPCredential(r.Context(), account, r.PathValue("id"))
		if errors.Is(err, sql.ErrNoRows) {
			err = errMCPCredentialNotFound
		}
		if err != nil {
			credentialFailure(w, r, err)
			return
		}
		network.WriteJSON(w, map[string]bool{"removed": true})
	})
	mux.HandleFunc("POST /api/mcp/credentials/{id}/approvals", g.serveMCPApproval)
	mux.HandleFunc("DELETE /api/mcp/credentials/{id}/approvals", g.serveMCPApproval)
	// The secret itself goes only to this machine's CLI (the bridge) acting for the owning account.
	mux.HandleFunc("GET /api/mcp/credentials/{id}/secret", func(w http.ResponseWriter, r *http.Request) {
		row, actor, ok := g.ownedMCPRow(w, r)
		if !ok {
			return
		}
		// callerCLI, not localRequest: a chat's agentpack tools act as its owner, who may be a local actor.
		if actor.Kind != "local" || callerOf(r.Context()) != callerCLI || !g.accountEnabled(r.Context(), row.Account) {
			http.Error(w, "local access only", http.StatusForbidden)
			return
		}
		secret, err := g.freshMCPSecret(r.Context(), row.ID, 0)
		if err != nil && !errors.Is(err, errMCPNeedsLogin) {
			credentialFailure(w, r, err)
			return
		}
		network.WriteJSON(w, secret)
	})
	// A session worker asks what to put in its agent's environment. The route is cli-only: values
	// never go to a peer, a browser or an MCP client.
	mux.HandleFunc("GET /api/sessions/{id}/agent-env", func(w http.ResponseWriter, r *http.Request) {
		gitOnly := r.URL.Query().Get("git") == "1"
		if gitOnly {
			w.Header().Set("X-Agentpack-Agent-Env", "git")
		}
		secrets, err := g.agentSecrets(r.Context(), r.PathValue("id"), gitOnly, r.URL.Query().Get("masked") == "1")
		if errors.Is(err, session.ErrSessionNotFound) {
			http.Error(w, "session not found", http.StatusNotFound)
			return
		}
		if err != nil {
			credentialFailure(w, r, err)
			return
		}
		network.WriteJSON(w, secrets)
	})
	// A bridge whose token was rejected, or a peer asking the refresher (Main), asks for a newer one.
	mux.HandleFunc("POST /api/mcp/credentials/{id}/refresh", func(w http.ResponseWriter, r *http.Request) {
		row, actor, ok := g.ownedMCPRow(w, r)
		if !ok {
			return
		}
		peer, _ := r.Context().Value(replicaPeerKey{}).(string)
		allowed := actor.Kind == "local" && g.localRequest(r) || actor.Kind == "peer" && actor.Account && g.MeshPeer(peer)
		if !allowed || !g.accountEnabled(r.Context(), row.Account) {
			http.Error(w, "local or mesh access only", http.StatusForbidden)
			return
		}
		var input struct {
			Generation int64 `json:"generation"`
		}
		if !network.ReadJSON(w, r, &input) {
			return
		}
		var secret mcpBridgeSecret
		var err error
		if actor.Kind == "peer" {
			// This node was asked because it is the refresher: never forward again.
			if err = g.refreshMCPToken(r.Context(), row.ID, input.Generation); err == nil {
				var refreshed mcpCredential
				refreshed, err = g.loadMCPForBridge(r.Context(), row.ID)
				if err == nil {
					secret = g.bridgeSecret(refreshed)
				}
			}
		} else {
			secret, err = g.freshMCPSecret(r.Context(), row.ID, input.Generation)
		}
		if err != nil {
			credentialFailure(w, r, err)
			return
		}
		network.WriteJSON(w, secret)
	})
	g.registerMCPOAuth(mux)
}

func (g *Gateway) serveMCPApproval(w http.ResponseWriter, r *http.Request) {
	_, account, ok := credentialAccount(r)
	if !ok {
		http.Error(w, "an enabled account is required for MCP credentials", http.StatusForbidden)
		return
	}
	var input struct {
		Module string `json:"module"`
	}
	if !network.ReadJSON(w, r, &input) {
		return
	}
	approved := r.Method == http.MethodPost
	if approved {
		input.Module = strings.TrimSpace(input.Module)
		if input.Module == "" || strings.ContainsAny(input.Module, " \t\r\n") || obs.CredentialShaped(input.Module) {
			http.Error(w, "a package module ID is required", http.StatusBadRequest)
			return
		}
		if input.Module == mcp.AgentsModule {
			credential, _, ok := g.ownedMCPCredential(w, r)
			if !ok {
				return
			}
			if credential.Kind != mcp.CredentialEnv {
				http.Error(w, "only an env credential can be given to agents", http.StatusBadRequest)
				return
			}
			if err := reservedForAgents(credential.State.Env); err != nil {
				http.Error(w, err.Error(), http.StatusBadRequest)
				return
			}
		}
	}
	err := g.store.Credentials().SetMCPApproval(r.Context(), account, r.PathValue("id"), input.Module, approved)
	if errors.Is(err, sql.ErrNoRows) {
		err = errMCPCredentialNotFound
	}
	if err != nil {
		credentialFailure(w, r, err)
		return
	}
	g.credentialsChanged()
	if approved {
		network.WriteJSON(w, map[string]bool{"approved": true})
		return
	}
	network.WriteJSON(w, map[string]bool{"removed": true})
}

func newStaticMCPCredential(account, kind, rawURL, label string, values map[string]string) (mcpCredential, error) {
	credential := mcpCredential{Kind: kind, Account: account, Label: strings.TrimSpace(label), State: mcpCredentialState{Generation: 1, Status: mcpStatusConnected}}
	if len(values) == 0 {
		return credential, errors.New("at least one value is required")
	}
	for name, value := range values {
		if value == "" || strings.ContainsAny(value, "\r\n") {
			return credential, fmt.Errorf("value for %s is empty or spans lines", name)
		}
	}
	switch kind {
	case mcp.CredentialHeader:
		match, err := mcp.CanonicalURL(rawURL)
		if err != nil {
			return credential, err
		}
		for name := range values {
			if !headerNamePattern.MatchString(name) {
				return credential, fmt.Errorf("invalid header name %q", name)
			}
		}
		credential.Match, credential.State.Headers = match, values
		if credential.Label == "" {
			parsed, _ := url.Parse(match)
			credential.Label = parsed.Host
		}
	case mcp.CredentialEnv:
		if rawURL != "" {
			return credential, errors.New("an env credential applies to local servers and takes no URL")
		}
		for name := range values {
			if !envNamePattern.MatchString(name) {
				return credential, fmt.Errorf("invalid environment variable name %q", name)
			}
		}
		if credential.Label == "" {
			return credential, errors.New("an env credential needs a label that servers name with credential = \"<label>\"")
		}
		credential.State.Env = values
	default:
		return credential, fmt.Errorf("unsupported credential kind %q; use header or env, or connect with OAuth", kind)
	}
	if obs.CredentialShaped(credential.Label) {
		return credential, errors.New("the label looks like a secret; choose a plain name")
	}
	return credential, nil
}

// writeMCPIndex lists the credentials of the account bound to this machine for staging. No secret values.
func (g *Gateway) writeMCPIndex(ctx context.Context) error {
	g.mcpBroker.indexMu.Lock()
	defer g.mcpBroker.indexMu.Unlock()
	actor, err := g.localActor(ctx)
	if err != nil {
		if errors.Is(err, errLocalAccountUnavailable) {
			actor = session.Actor{}
		} else {
			return err
		}
	}
	index := mcp.CredentialIndex{Credentials: []mcp.CredentialRef{}}
	if actor.Account {
		credentials, err := g.listMCPInfos(ctx, actor.User)
		if err != nil {
			return err
		}
		for _, credential := range credentials {
			index.Credentials = append(index.Credentials, mcp.CredentialRef{ID: credential.ID, Match: credential.Match, Label: credential.Label, Kind: credential.Kind, Plugins: credential.Plugins})
		}
	}
	data, err := json.MarshalIndent(index, "", "  ")
	if err != nil {
		return err
	}
	same := bytes.Equal(data, g.mcpBroker.indexed)
	path := filepath.Join(g.options.Home, paths.MCPCredentialIndexName)
	if same {
		if _, err := os.Stat(path); err == nil {
			return nil
		}
	}
	if previous, err := os.ReadFile(path); err != nil || !bytes.Equal(previous, data) {
		temporary := path + ".tmp"
		if err := os.WriteFile(temporary, data, 0o600); err != nil {
			return err
		}
		if err := os.Rename(temporary, path); err != nil {
			return err
		}
		// Staging routes matching servers through the bridge by this index: reload the sessions it reroutes.
		obs.Go("gateway.reload_sessions", func() { g.reloadStaleSessions(context.WithoutCancel(ctx)) })
	}
	g.mcpBroker.indexed = data
	return nil
}

// reloadStaleSessions reloads this node's running sessions whose environment moved, each when idle.
func (g *Gateway) reloadStaleSessions(ctx context.Context) {
	ctx, event := obs.Start(ctx, "gateway", "reload_sessions")
	defer event.End()
	sessions, err := network.SessionsIn(ctx, g.store.Reader, g.options.Home)
	if err == nil {
		var reloads []network.Reload
		reloads, err = network.RestartStaleSessions(ctx, g.options.Home, nil, "", sessions)
		event.Set("reloads", len(reloads))
	}
	event.Fail(err)
}

// runMCPCredentials keeps the staging index current and, on the refresher,
// renews OAuth tokens at about 80 % of their lifetime so bridges rarely wait.
func (g *Gateway) runMCPCredentials(ctx context.Context, interval time.Duration) {
	ticker := time.NewTicker(interval)
	defer ticker.Stop()
	wake := g.mcpBroker.wakeChannel()
	for {
		if err := g.writeMCPIndex(ctx); err != nil && ctx.Err() == nil {
			_, event := obs.Start(ctx, "mcp.credentials", "write index")
			event.Fail(err)
			event.End()
		}
		g.renewMCPTokens(ctx)
		select {
		case <-ctx.Done():
			return
		case <-wake:
		case <-ticker.C:
		}
	}
}

func (g *Gateway) renewMCPTokens(ctx context.Context) {
	if !g.CaughtUp() {
		return
	}
	rows, err := g.store.Credentials().MCPOfKind(ctx, mcp.CredentialOAuth)
	if err != nil {
		return
	}
	var due []mcpCredential
	now := g.wallNow()
	for _, row := range rows {
		credential, renewable, err := g.mcpRenewalSnapshot(row)
		if err != nil {
			_, event := obs.Start(ctx, "mcp.credentials", "read credential for renewal")
			event.Set("credential", row.ID)
			event.Fail(err)
			event.End()
			continue
		}
		token := credential.State.Token
		if !renewable || token.Expiry.IsZero() || credential.State.Status == mcpStatusNeedsLogin {
			continue
		}
		if now.After(mcpDue(token)) {
			due = append(due, credential)
		}
	}
	for _, credential := range due {
		if _, may, err := g.mcpRenewal(ctx, credential, now); err != nil || !may || !g.accountEnabled(ctx, credential.Account) {
			continue
		}
		if err := g.refreshMCPToken(ctx, credential.ID, credential.State.Generation); err != nil && ctx.Err() == nil {
			_, event := obs.Start(ctx, "mcp.credentials", "renew token")
			event.Set("credential", credential.ID)
			event.Fail(err)
			event.End()
		}
	}
}

// mcpOutboundClient reaches MCP and OAuth servers; it refuses link-local and
// cloud metadata addresses so a hostile server cannot steer discovery there.
func mcpOutboundClient() *http.Client {
	dialer := &net.Dialer{Timeout: 10 * time.Second, Control: func(_, address string, _ syscall.RawConn) error {
		host, _, err := net.SplitHostPort(address)
		if err != nil {
			return err
		}
		ip := net.ParseIP(host)
		if ip == nil || ip.IsLinkLocalUnicast() || ip.IsLinkLocalMulticast() || ip.IsMulticast() || ip.IsUnspecified() || ip.Equal(net.ParseIP("fd00:ec2::254")) {
			return fmt.Errorf("refusing to connect to %s", host)
		}
		return nil
	}}
	transport := http.DefaultTransport.(*http.Transport).Clone()
	transport.DialContext = dialer.DialContext
	return &http.Client{Transport: transport, Timeout: 30 * time.Second}
}

// startPluginLogins lets each plugin MCP server a start's packages added use the person's saved login for
// its URL, as choosing that login in Project Settings does: picking the package at start is that choice.
func (g *Gateway) startPluginLogins(ctx context.Context, actor session.Actor, directory string, before network.ProjectContents) error {
	// Staging reads the logins of the account bound to this machine; another account's pick would disable the server.
	if bound, err := g.localActor(ctx); err != nil || !actor.HasAccount() || bound.User != actor.User {
		return nil
	}
	after, err := g.options.Packages(ctx, directory)
	if err != nil {
		return err
	}
	credentials, err := g.listMCPInfos(ctx, actor.User)
	if err != nil {
		return err
	}
	logins := map[string]mcp.PluginLogin{}
	for _, server := range after.MCP {
		if server.Source != string(mcp.Plugin) || server.URL == "" || server.ProjectLogin ||
			slices.ContainsFunc(before.MCP, func(old network.ProjectMCP) bool { return old.Name == server.Name && old.Module == server.Module }) {
			continue
		}
		// The first login for a URL is its default, as in staging.
		if i := slices.IndexFunc(credentials, func(c MCPCredentialInfo) bool { return c.Kind != mcp.CredentialEnv && c.Match == server.URL }); i >= 0 && !slices.Contains(credentials[i].Plugins, server.Module) {
			logins[server.Name] = mcp.PluginLogin{Module: server.Module, URL: server.URL, Credential: credentials[i].ID}
		}
	}
	if len(logins) == 0 {
		return nil
	}
	return g.options.SaveProject(ctx, ProjectSettingsInput{Directory: directory, PluginLogins: logins})
}
