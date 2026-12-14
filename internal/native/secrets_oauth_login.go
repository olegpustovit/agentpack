package native

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/url"
	"strings"
	"sync/atomic"
	"time"

	"github.com/modelcontextprotocol/go-sdk/auth"
	"golang.org/x/oauth2"
)

// SealedOAuthLogin contains the provider result in the existing Vault envelope.
type SealedOAuthLogin struct {
	Payload []byte
	Issuer  string
	Expiry  time.Time
}

// OAuthLoginExchange is released only after the authority has durably started
// the attempt. The caller supplies the identity of the next sealed revision.
type OAuthLoginExchange func(SecretCodec, *[32]byte, SecretRecord, int64, string) (SealedOAuthLogin, error)

// LegacyOAuthLogin writes the old client and state cells directly to the repository.
type LegacyOAuthLogin func(node string, write func(clientJSON, stateJSON string) (string, error)) (string, error)

type oauthLoginGrant struct {
	config *oauth2.Config
	token  *oauth2.Token
}

func (g *oauthLoginGrant) tokenSource(_ context.Context, config *oauth2.Config, token *oauth2.Token) (oauth2.TokenSource, error) {
	g.config, g.token = config, token
	return oauth2.StaticTokenSource(token), nil
}

// RunLegacyOAuthLogin keeps the SDK's unstaged exchange and stores its result
// through the existing legacy format. The gateway gets only the write operation.
func RunLegacyOAuthLogin(ctx context.Context, config auth.AuthorizationCodeHandlerConfig, authorize func(context.Context, *auth.AuthorizationCodeHandler, *http.Client) error) (LegacyOAuthLogin, error) {
	var grant oauthLoginGrant
	config.NewTokenSource = grant.tokenSource
	if config.Client == nil {
		config.Client = http.DefaultClient
	}
	handler, err := auth.NewAuthorizationCodeHandler(&config)
	if err != nil {
		return nil, err
	}
	if err := authorize(ctx, handler, config.Client); err != nil {
		return nil, err
	}
	if grant.config == nil || grant.token == nil {
		return nil, errors.New("the authorization server returned no token")
	}
	issued := time.Now().UTC()
	issuer, revocation := oauthRevocationEndpoint(ctx, config.Client, grant.config.Endpoint.TokenURL, grant.config.Endpoint.AuthURL)
	client := newOAuthLoginClient(grant.config, grant.config.Endpoint.AuthStyle, issuer, revocation)
	token := &rotatedToken{grant.token.AccessToken, grant.token.TokenType, grant.token.RefreshToken, issued, grant.token.Expiry.UTC()}
	return func(node string, write func(string, string) (string, error)) (string, error) {
		clientJSON, err := json.Marshal(client)
		if err != nil {
			return "", err
		}
		defer clear(clientJSON)
		stateJSON, err := json.Marshal(oauthRefreshUpdate{Generation: 1, Status: "connected", Token: token, UpdatedAt: time.Now().UTC(), UpdatedBy: node})
		if err != nil {
			return "", err
		}
		defer clear(stateJSON)
		return write(string(clientJSON), string(stateJSON))
	}, nil
}

type oauthLoginTransport struct {
	base      http.RoundTripper
	ready     chan struct{}
	permit    chan struct{}
	callback  atomic.Bool
	attempted atomic.Bool
	style     oauth2.AuthStyle
	tokenURL  string
	authURL   string
}

func (t *oauthLoginTransport) RoundTrip(req *http.Request) (*http.Response, error) {
	if !t.callback.Load() {
		return t.base.RoundTrip(req)
	}
	handedOff := false
	defer func() {
		if !handedOff && req.Body != nil {
			req.Body.Close()
		}
	}()
	if t.attempted.Swap(true) {
		return nil, errors.New("staged OAuth code exchange cannot be retried")
	}
	// The SDK has validated the state and issuer and supplied its PKCE verifier.
	// Confirm this is the code exchange before asking the authority to start it.
	if req.Method != http.MethodPost || req.GetBody == nil {
		return nil, errors.New("expected a staged OAuth code exchange request")
	}
	body, err := req.GetBody()
	if err != nil {
		return nil, errors.New("cannot read staged OAuth code exchange request")
	}
	data, err := io.ReadAll(io.LimitReader(body, 65537))
	body.Close()
	defer clear(data)
	form, parseErr := url.ParseQuery(string(data))
	if err != nil || len(data) > 65536 || parseErr != nil || form.Get("grant_type") != "authorization_code" || form.Get("code") == "" || form.Get("code_verifier") == "" {
		return nil, errors.New("invalid staged OAuth code exchange request")
	}
	t.tokenURL = req.URL.String()
	t.style = oauth2.AuthStyleInParams
	if _, _, ok := req.BasicAuth(); ok {
		t.style = oauth2.AuthStyleInHeader
	}
	close(t.ready)
	select {
	case <-req.Context().Done():
		return nil, req.Context().Err()
	case <-t.permit:
	}
	providerRequest := req.Clone(req.Context())
	providerRequest.GetBody = nil
	providerRequest.Close = true
	handedOff = true
	return t.base.RoundTrip(providerRequest)
}

// RunFencedOAuthLogin keeps discovery, client registration, state and issuer
// checks, and PKCE in the MCP SDK. It pauses the SDK at the validated token
// request and exposes an operation that performs one dispatch and seals the
// result. The SDK's auth-style fallback cannot issue a second request.
func RunFencedOAuthLogin(ctx context.Context, config auth.AuthorizationCodeHandlerConfig, authorize func(context.Context, *auth.AuthorizationCodeHandler, *http.Client) error, fenced func(OAuthLoginExchange) error) error {
	if authorize == nil || fenced == nil || config.AuthorizationCodeFetcher == nil {
		return errors.New("incomplete staged OAuth login setup")
	}
	ctx, cancel := context.WithCancel(ctx)
	original := config.Client
	if original == nil {
		original = http.DefaultClient
	}
	client := *original
	transport := &oauthLoginTransport{base: client.Transport, ready: make(chan struct{}), permit: make(chan struct{})}
	if transport.base == nil {
		transport.base = http.DefaultTransport
	}
	client.Transport = transport
	redirect := client.CheckRedirect
	client.CheckRedirect = func(req *http.Request, via []*http.Request) error {
		if transport.callback.Load() {
			return http.ErrUseLastResponse
		}
		if redirect != nil {
			return redirect(req, via)
		}
		if len(via) >= 10 {
			return errors.New("too many OAuth discovery redirects")
		}
		return nil
	}
	fetch := config.AuthorizationCodeFetcher
	config.AuthorizationCodeFetcher = func(ctx context.Context, args *auth.AuthorizationArgs) (*auth.AuthorizationResult, error) {
		transport.authURL = args.URL
		result, err := fetch(ctx, args)
		transport.callback.Store(err == nil && result != nil)
		return result, err
	}
	var grant oauthLoginGrant
	config.Client = &client
	config.NewTokenSource = grant.tokenSource
	handler, err := auth.NewAuthorizationCodeHandler(&config)
	if err != nil {
		cancel()
		return err
	}
	done := make(chan struct{})
	var authorizeErr error
	go func() {
		defer close(done)
		authorizeErr = authorize(ctx, handler, &client)
	}()
	defer func() {
		cancel()
		<-done
	}()
	select {
	case <-done:
		return errors.New("staged OAuth login did not reach a valid code exchange")
	case <-ctx.Done():
		return ctx.Err()
	case <-transport.ready:
	}
	metadataCtx, cancelMetadata := context.WithTimeout(ctx, 2*time.Second)
	issuer, revocation := oauthRevocationEndpoint(metadataCtx, original, transport.tokenURL, transport.authURL)
	cancelMetadata()
	var dispatched atomic.Bool
	return fenced(func(codec SecretCodec, key *[32]byte, record SecretRecord, generation int64, node string) (SealedOAuthLogin, error) {
		if dispatched.Swap(true) {
			return SealedOAuthLogin{}, errors.New("staged OAuth code exchange already started")
		}
		close(transport.permit)
		<-done
		if authorizeErr != nil || grant.config == nil || grant.token == nil || grant.token.AccessToken == "" {
			return SealedOAuthLogin{}, errors.New("OAuth provider did not return a usable code exchange result")
		}
		return sealOAuthLogin(codec, key, record, generation, node, issuer, revocation, transport.style, grant.config, grant.token)
	})
}

type oauthLoginClient struct {
	ID         string           `json:"client_id"`
	Secret     string           `json:"client_secret,omitempty"`
	AuthURL    string           `json:"auth_url"`
	TokenURL   string           `json:"token_url"`
	Style      oauth2.AuthStyle `json:"auth_style,omitempty"`
	Scopes     []string         `json:"scopes,omitempty"`
	Redirect   string           `json:"redirect_url,omitempty"`
	Issuer     string           `json:"issuer,omitempty"`
	Revocation string           `json:"revocation_url,omitempty"`
}

func newOAuthLoginClient(config *oauth2.Config, style oauth2.AuthStyle, issuer, revocation string) oauthLoginClient {
	return oauthLoginClient{ID: config.ClientID, Secret: config.ClientSecret, AuthURL: config.Endpoint.AuthURL, TokenURL: config.Endpoint.TokenURL,
		Style: style, Scopes: config.Scopes, Redirect: config.RedirectURL, Issuer: issuer, Revocation: revocation}
}

func sealOAuthLogin(codec SecretCodec, key *[32]byte, record SecretRecord, generation int64, node, issuer, revocation string, style oauth2.AuthStyle, config *oauth2.Config, token *oauth2.Token) (SealedOAuthLogin, error) {
	now, expiry := time.Now().UTC(), token.Expiry.UTC()
	body, err := json.Marshal(struct {
		Client oauthLoginClient   `json:"client"`
		State  oauthRefreshUpdate `json:"state"`
	}{
		Client: newOAuthLoginClient(config, style, issuer, revocation),
		State: oauthRefreshUpdate{Generation: generation, Status: "connected", Renewer: node, UpdatedAt: now, UpdatedBy: node,
			Token: &rotatedToken{token.AccessToken, token.TokenType, token.RefreshToken, now, expiry}},
	})
	if err != nil {
		return SealedOAuthLogin{}, err
	}
	defer clear(body)
	payload, err := codec.Seal(record, key, body)
	return SealedOAuthLogin{Payload: payload, Issuer: issuer, Expiry: expiry}, err
}

// oauthRevocationEndpoint looks up RFC 7009 revocation, best effort.
func oauthRevocationEndpoint(ctx context.Context, client *http.Client, tokenURL, authURL string) (string, string) {
	parsed, err := url.Parse(authURL)
	if err != nil || parsed.Host == "" || !strings.EqualFold(parsed.Scheme, "http") && !strings.EqualFold(parsed.Scheme, "https") {
		return "", ""
	}
	issuer := parsed.Scheme + "://" + parsed.Host
	meta, err := auth.GetAuthServerMetadata(ctx, issuer, client)
	if err != nil || meta == nil || meta.TokenEndpoint != tokenURL {
		return issuer, ""
	}
	return meta.Issuer, meta.RevocationEndpoint
}

// VerifySealedOAuthLogin authenticates rebound ciphertext before replacement or recovery.
func (c SecretCodec) VerifySealedOAuthLogin(record SecretRecord, key *[32]byte, payload []byte, generation int64) error {
	view, err := c.SealedOAuthDelivery(record, key, payload, generation)
	if err != nil {
		return err
	}
	if view.Token == nil || view.Token.Access == "" {
		return errors.New("sealed OAuth login has no access token")
	}
	return nil
}
