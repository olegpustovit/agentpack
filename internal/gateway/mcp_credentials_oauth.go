package gateway

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/url"
	"strings"
	"time"

	"github.com/modelcontextprotocol/go-sdk/auth"
	"github.com/modelcontextprotocol/go-sdk/oauthex"
	"golang.org/x/oauth2"

	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/state"
)

// An OAuth login runs on the gateway the browser talks to: the SDK discovers
// the authorization server, registers a client (pre-registered or dynamic),
// and the browser returns to /mcp-oauth/callback with the code. The stored row
// then replicates to every node.

const mcpLoginLifetime = 10 * time.Minute

type mcpLogin struct {
	id, account, state string
	returnTo           string
	authorize          chan string
	result             chan *auth.AuthorizationResult
	done               chan struct{}
	expires            time.Time
	// Set before done closes.
	credentialID string
	err          error
}

type mcpLoginInput struct {
	URL          string   `json:"url"`
	Label        string   `json:"label"`
	ClientID     string   `json:"client_id"`
	ClientSecret string   `json:"client_secret"`
	Scopes       []string `json:"scopes"`
	// ReturnTo is the gateway page the browser comes back to; Settings → Vault by default.
	ReturnTo string `json:"return_to"`
	// Modules are the plugins that install this server: signing in from their row approves them to use the login.
	Modules []string `json:"modules"`
}

func (g *Gateway) mcpCallbackURL() string {
	return g.preferredOrigin() + "/mcp-oauth/callback"
}

func (b *mcpBroker) addLogin(login *mcpLogin) {
	b.mu.Lock()
	defer b.mu.Unlock()
	if b.logins == nil {
		b.logins = map[string]*mcpLogin{}
	}
	now := time.Now()
	for id, existing := range b.logins {
		if now.After(existing.expires) {
			delete(b.logins, id)
		}
	}
	b.logins[login.id] = login
}

func (b *mcpBroker) login(id string) *mcpLogin {
	b.mu.Lock()
	defer b.mu.Unlock()
	if login := b.logins[id]; login != nil && time.Now().Before(login.expires) {
		return login
	}
	return nil
}

// takeLoginByState hands out a pending login once, for its OAuth state.
func (b *mcpBroker) takeLoginByState(state string) *mcpLogin {
	b.mu.Lock()
	defer b.mu.Unlock()
	for _, login := range b.logins {
		if state != "" && login.state == state && time.Now().Before(login.expires) {
			login.state = ""
			return login
		}
	}
	return nil
}

func (g *Gateway) startMCPLogin(account string, input mcpLoginInput) (*mcpLogin, string, error) {
	authority, err := g.vaultAuthority(context.Background())
	if err != nil {
		return nil, "", err
	}
	match, err := mcp.CanonicalURL(input.URL)
	if err != nil {
		return nil, "", err
	}
	label := strings.TrimSpace(input.Label)
	if label == "" {
		parsed, _ := url.Parse(match)
		label = parsed.Host
	}
	if obs.CredentialShaped(label) {
		return nil, "", errors.New("the label looks like a secret; choose a plain name")
	}
	client := mcpOutboundClient()
	returnTo := "/settings/connections"
	// Only a path on this gateway: "//host" and "/\host" would leave it.
	if strings.HasPrefix(input.ReturnTo, "/") && !strings.HasPrefix(input.ReturnTo, "//") && !strings.HasPrefix(input.ReturnTo, "/\\") {
		returnTo = input.ReturnTo
	}
	for _, module := range input.Modules {
		if module == "" || module == mcp.AgentsModule || strings.ContainsAny(module, " \t\r\n") || obs.CredentialShaped(module) {
			return nil, "", errors.New("a package module ID is required")
		}
	}
	login := &mcpLogin{id: network.RandomToken()[:24], account: account, returnTo: returnTo, authorize: make(chan string, 1), result: make(chan *auth.AuthorizationResult, 1), done: make(chan struct{}), expires: time.Now().Add(mcpLoginLifetime)}
	config := &auth.AuthorizationCodeHandlerConfig{
		RedirectURL:         g.mcpCallbackURL(),
		RequestRefreshToken: true,
		Client:              client,
		AuthorizationCodeFetcher: func(ctx context.Context, args *auth.AuthorizationArgs) (*auth.AuthorizationResult, error) {
			parsed, err := url.Parse(args.URL)
			if err != nil || parsed.Scheme != "https" && parsed.Scheme != "http" {
				return nil, errors.New("the authorization server returned an unusable authorization URL")
			}
			g.mcpBroker.mu.Lock()
			login.state = parsed.Query().Get("state")
			g.mcpBroker.mu.Unlock()
			login.authorize <- args.URL
			select {
			case result := <-login.result:
				if result == nil {
					return nil, errors.New("the authorization was declined")
				}
				return result, nil
			case <-ctx.Done():
				return nil, errors.New("the sign-in was not completed in time")
			}
		},
	}
	if input.ClientID != "" {
		config.PreregisteredClient = &oauthex.ClientCredentials{ClientID: input.ClientID}
		if input.ClientSecret != "" {
			config.PreregisteredClient.ClientSecretAuth = &oauthex.ClientSecretAuth{ClientSecret: input.ClientSecret}
		}
	} else {
		config.DynamicClientRegistrationConfig = &auth.DynamicClientRegistrationConfig{Metadata: &oauthex.ClientRegistrationMetadata{
			RedirectURIs: []string{g.mcpCallbackURL()}, ClientName: "agentpack", TokenEndpointAuthMethod: "none",
			GrantTypes: []string{"authorization_code", "refresh_token"}, ResponseTypes: []string{"code"},
		}}
	}
	if len(input.Scopes) != 0 {
		scopes := input.Scopes
		config.ScopeFilter = func([]string) []string { return scopes }
	}
	if authority != nil {
		return g.startStagedMCPLogin(authority, login, input, match, label, *config)
	}
	g.mcpBroker.addLogin(login)
	ctx, cancel := context.WithTimeout(context.Background(), mcpLoginLifetime)
	obs.Go("gateway.mcp_login", func() {
		defer cancel()
		defer close(login.done)
		ctx, event := obs.Start(ctx, "mcp.credentials", "oauth login")
		defer event.End()
		result, err := native.RunLegacyOAuthLogin(ctx, *config, func(ctx context.Context, handler *auth.AuthorizationCodeHandler, client *http.Client) error {
			return authorizeMCP(ctx, handler, input.URL, client)
		})
		login.err = err
		if login.err == nil {
			login.credentialID, login.err = g.commitLegacyMCPLogin(ctx, account, match, label, result)
			for _, module := range input.Modules {
				if login.err == nil {
					login.err = g.store.Credentials().SetMCPApproval(ctx, account, login.credentialID, module, true)
				}
			}
			if login.err == nil && len(input.Modules) > 0 {
				g.credentialsChanged()
			}
		}
		if login.err != nil {
			event.Fail(login.err)
		}
	})
	select {
	case authorizeURL := <-login.authorize:
		return login, authorizeURL, nil
	case <-login.done:
		return nil, "", login.err
	case <-time.After(45 * time.Second):
		return nil, "", errors.New("the MCP server's authorization server did not respond")
	}
}

func (g *Gateway) commitLegacyMCPLogin(ctx context.Context, account, match, label string, result native.LegacyOAuthLogin) (string, error) {
	node, err := g.store.NodeID(ctx)
	if err != nil {
		return "", err
	}
	row := state.MCPCredential{Kind: mcp.CredentialOAuth, Match: match, Label: label, Account: account, CreatedNode: node}
	var id string
	if err := g.withMCPSeal(ctx, func(seal state.MCPSeal) error {
		var err error
		id, err = g.store.Credentials().SaveLegacyMCPLogin(ctx, row, "mcpc-"+network.RandomToken()[:24], seal, result)
		return err
	}); err != nil {
		return "", err
	}
	g.credentialsChanged()
	return id, nil
}

// authorizeMCP makes the unauthenticated request the SDK needs a challenge from, then runs the whole flow.
func authorizeMCP(ctx context.Context, handler *auth.AuthorizationCodeHandler, endpoint string, client *http.Client) error {
	body := []byte(`{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"agentpack","version":"1"}}}`)
	request, err := http.NewRequestWithContext(ctx, http.MethodPost, endpoint, bytes.NewReader(body))
	if err != nil {
		return err
	}
	request.Header.Set("Content-Type", "application/json")
	request.Header.Set("Accept", "application/json, text/event-stream")
	response, err := client.Do(request)
	if err != nil {
		return fmt.Errorf("the MCP server is unreachable")
	}
	if response.StatusCode != http.StatusUnauthorized && response.StatusCode != http.StatusForbidden {
		response.Body.Close()
		return fmt.Errorf("the MCP server did not ask for a login (HTTP %d); if it needs a token, add it as a header credential", response.StatusCode)
	}
	if err := handler.Authorize(ctx, request, response); err != nil {
		var retrieve *oauth2.RetrieveError
		if errors.As(err, &retrieve) {
			return fmt.Errorf("the authorization server refused the login (%s)", retrieve.ErrorCode)
		}
		if strings.Contains(err.Error(), "no configured client registration methods") {
			return errors.New("this server does not register clients automatically: enter the client ID of an OAuth app registered with the redirect URL shown in Settings → Vault, or add a token header")
		}
		return fmt.Errorf("OAuth login failed: %s", obs.Redact(err.Error()))
	}
	return nil
}

// prepareMCPRemoval keeps the exact deleted row's token inside the Secrets operation.
func (g *Gateway) prepareMCPRemoval(ctx context.Context, row state.MCPCredential) (native.OAuthRevocation, error) {
	if err := g.requireUnstagedVaultProvider(ctx); err != nil {
		return nil, err
	}
	if !row.Sealed {
		return native.PrepareLegacyOAuthRevocation(row.Client, row.State)
	}
	cell, err := readMCPSealedCell(row)
	if err != nil {
		return nil, err
	}
	record := mcpSealRecord(row)
	record.Revision = cell.Revision
	var revoke native.OAuthRevocation
	err = g.withVaultReader(func(codec vaultCodec) error {
		var err error
		revoke, err = codec.codec.PrepareSealedOAuthRevocation(record, codec.key, cell.Payload, cell.Generation)
		return err
	})
	return revoke, err
}

func (g *Gateway) revokeAllMCPOAuth(ctx context.Context, account string) (int, error) {
	if err := g.requireUnstagedVaultProvider(ctx); err != nil {
		return 0, err
	}
	node, err := g.store.NodeID(ctx)
	if err != nil {
		return 0, err
	}
	var count int
	var revocations []native.OAuthRevocation
	err = g.withVaultWriter(ctx, func(codec *vaultCodec) error {
		var err error
		count, revocations, err = g.store.Credentials().SignOutMCPOAuth(ctx, account, node, func(row state.MCPCredential) (native.OAuthSignOut, error) {
			return g.prepareSealedMCPSignOut(row, node, codec)
		})
		return err
	})
	if err != nil {
		return 0, err
	}
	if count != 0 {
		g.credentialsChanged()
	}
	for _, revoke := range revocations {
		dispatchMCPRevocation(ctx, revoke)
	}
	return count, nil
}

func (g *Gateway) prepareSealedMCPSignOut(row state.MCPCredential, node string, writer *vaultCodec) (native.OAuthSignOut, error) {
	cell, err := readMCPSealedCell(row)
	if err != nil {
		return native.OAuthSignOut{}, err
	}
	record := mcpSealRecord(row)
	record.Revision = cell.Revision
	var next native.OAuthSignOut
	prepare := func(codec vaultCodec) error {
		var err error
		next, err = codec.codec.PrepareSealedOAuthSignOut(record, codec.key, cell.Payload, cell.Generation, node)
		return err
	}
	if writer != nil {
		err = prepare(*writer)
	} else {
		err = g.withVaultReader(prepare)
		if err == nil && len(next.State) != 0 {
			return native.OAuthSignOut{}, errVaultWriteFence
		}
	}
	if err != nil || len(next.State) == 0 {
		return next, err
	}
	cell.Revision++
	cell.Generation, cell.Status, cell.Payload, cell.ExpiresAt = next.Generation, mcpStatusNeedsLogin, next.State, time.Time{}
	next.State, err = json.Marshal(cell)
	return next, err
}

// dispatchMCPRevocation tells the provider a removed login is gone, best effort.
func dispatchMCPRevocation(ctx context.Context, revoke native.OAuthRevocation) {
	if revoke == nil {
		return
	}
	parent := context.WithoutCancel(ctx)
	obs.Go("gateway.mcp_revoke", func() {
		ctx, cancel := context.WithTimeout(parent, 15*time.Second)
		defer cancel()
		ctx, event := obs.Start(ctx, "mcp.credentials", "revoke token")
		defer event.End()
		client := mcpOutboundClient()
		defer client.CloseIdleConnections()
		if err := revoke(ctx, client); err != nil {
			event.Fail(err)
		}
	})
}

func (g *Gateway) registerMCPOAuth(mux routeRegistrar) {
	mux.HandleFunc("POST /api/mcp/logins", func(w http.ResponseWriter, r *http.Request) {
		_, account, ok := credentialAccount(r)
		if !ok {
			http.Error(w, "an enabled account is required for MCP credentials", http.StatusForbidden)
			return
		}
		var input mcpLoginInput
		if !network.ReadJSON(w, r, &input) {
			return
		}
		login, authorizeURL, err := g.startMCPLogin(account, input)
		if err != nil {
			if event := obs.From(r.Context()); event != nil {
				event.Fail(err)
			}
			http.Error(w, err.Error(), http.StatusBadGateway)
			return
		}
		network.WriteJSON(w, map[string]string{"login": login.id, "authorize_url": authorizeURL})
	})
	mux.HandleFunc("GET /api/mcp/logins/{login}", func(w http.ResponseWriter, r *http.Request) {
		_, account, ok := credentialAccount(r)
		login := g.mcpBroker.login(r.PathValue("login"))
		if !ok || login == nil || login.account != account {
			http.Error(w, "sign-in not found or expired", http.StatusNotFound)
			return
		}
		status := map[string]string{"status": "pending"}
		select {
		case <-login.done:
			if login.err != nil {
				status = map[string]string{"status": "failed", "error": login.err.Error()}
			} else {
				status = map[string]string{"status": "connected", "credential_id": login.credentialID}
			}
		default:
		}
		network.WriteJSON(w, status)
	})
	// The authorization server redirects the browser here. The state proves which login it is; no cookie is sent on this cross-site navigation.
	mux.HandleFunc("GET /mcp-oauth/callback", func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Cache-Control", "no-store")
		w.Header().Set("Referrer-Policy", "no-referrer")
		query := r.URL.Query()
		login := g.mcpBroker.takeLoginByState(query.Get("state"))
		if login == nil {
			if event := obs.From(r.Context()); event != nil {
				event.Fail(errors.New("MCP sign-in callback expired or already used"))
			}
			http.Redirect(w, r, "/settings/connections?callback=expired", http.StatusSeeOther)
			return
		}
		providerError := query.Get("error")
		callback := ""
		switch providerError {
		case "access_denied":
			callback = "denied"
		case "canceled", "cancelled", "user_canceled", "user_cancelled":
			callback = "canceled"
		case "":
			if query.Get("code") == "" {
				callback = "canceled"
			}
		}
		if providerError != "" || callback == "canceled" {
			login.result <- nil
		} else {
			login.result <- &auth.AuthorizationResult{Code: query.Get("code"), State: query.Get("state"), Iss: query.Get("iss")}
		}
		select {
		case <-login.done:
		case <-time.After(30 * time.Second):
		}
		returnTo := login.returnTo
		if target, err := url.Parse(returnTo); err == nil && (target.Path == "/settings/connections" || strings.HasPrefix(target.Path, "/agents/crew/")) {
			params := target.Query()
			params.Set("oauth_login", login.id)
			params.Del("callback")
			if callback != "" {
				params.Set("callback", callback)
			}
			target.RawQuery = params.Encode()
			returnTo = target.String()
		}
		http.Redirect(w, r, returnTo, http.StatusSeeOther)
	})
}
