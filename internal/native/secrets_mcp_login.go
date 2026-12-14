package native

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/url"
	"strings"

	"github.com/modelcontextprotocol/go-sdk/auth"
	"github.com/modelcontextprotocol/go-sdk/oauthex"
	"golang.org/x/oauth2"
)

// OAuthLoginClientInput decodes the optional pre-registered client from the login request.
type OAuthLoginClientInput struct {
	ClientID     string                `json:"client_id"`
	ClientSecret OAuthLoginSecretInput `json:"client_secret"`
}

type OAuthLoginSecretInput struct{ value string }

var (
	errOAuthLoginDeclined = errors.New("the authorization was declined")
	errOAuthLoginAuthURL  = errors.New("the authorization server returned an unusable authorization URL")
)

func (s *OAuthLoginSecretInput) UnmarshalJSON(body []byte) error {
	return json.Unmarshal(body, &s.value)
}

// OAuthLoginCallback exposes the fields needed to route the attempt and redirect the browser.
type OAuthLoginCallback struct {
	State   string
	Outcome string
	result  *auth.AuthorizationResult
}

func ReadOAuthLoginCallback(query url.Values) OAuthLoginCallback {
	callback := OAuthLoginCallback{State: query.Get("state")}
	switch query.Get("error") {
	case "access_denied":
		callback.Outcome = "denied"
	case "canceled", "cancelled", "user_canceled", "user_cancelled":
		callback.Outcome = "canceled"
	case "":
		if code := query.Get("code"); code != "" {
			callback.result = &auth.AuthorizationResult{Code: code, State: callback.State, Iss: query.Get("iss")}
		} else {
			callback.Outcome = "canceled"
		}
	}
	return callback
}

// OAuthLogin keeps the SDK configuration and provider challenge inside Secrets.
type OAuthLogin struct {
	endpoint string
	config   auth.AuthorizationCodeHandlerConfig
}

func (input OAuthLoginClientInput) NewLogin(endpoint, redirectURL string, scopes []string, client *http.Client, fetch func(context.Context, string, string) (OAuthLoginCallback, error)) OAuthLogin {
	login := OAuthLogin{endpoint: endpoint, config: auth.AuthorizationCodeHandlerConfig{
		RedirectURL:         redirectURL,
		RequestRefreshToken: true,
		Client:              client,
		AuthorizationCodeFetcher: func(ctx context.Context, args *auth.AuthorizationArgs) (*auth.AuthorizationResult, error) {
			parsed, err := url.Parse(args.URL)
			if err != nil || parsed.Scheme != "https" && parsed.Scheme != "http" {
				return nil, errOAuthLoginAuthURL
			}
			callback, err := fetch(ctx, args.URL, parsed.Query().Get("state"))
			if err != nil {
				return nil, err
			}
			if callback.result == nil {
				return nil, errOAuthLoginDeclined
			}
			return callback.result, nil
		},
	}}
	if input.ClientID != "" {
		login.config.PreregisteredClient = &oauthex.ClientCredentials{ClientID: input.ClientID}
		if input.ClientSecret.value != "" {
			login.config.PreregisteredClient.ClientSecretAuth = &oauthex.ClientSecretAuth{ClientSecret: input.ClientSecret.value}
		}
	} else {
		login.config.DynamicClientRegistrationConfig = &auth.DynamicClientRegistrationConfig{Metadata: &oauthex.ClientRegistrationMetadata{
			RedirectURIs: []string{redirectURL}, ClientName: "agentpack", TokenEndpointAuthMethod: "none",
			GrantTypes: []string{"authorization_code", "refresh_token"}, ResponseTypes: []string{"code"},
		}}
	}
	if len(scopes) != 0 {
		login.config.ScopeFilter = func([]string) []string { return scopes }
	}
	return login
}

func (l OAuthLogin) authorize(ctx context.Context, handler *auth.AuthorizationCodeHandler, client *http.Client) error {
	body := strings.NewReader(`{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"agentpack","version":"1"}}}`)
	request, err := http.NewRequestWithContext(ctx, http.MethodPost, l.endpoint, body)
	if err != nil {
		return err
	}
	request.Header.Set("Content-Type", "application/json")
	request.Header.Set("Accept", "application/json, text/event-stream")
	response, err := client.Do(request)
	if err != nil {
		return errors.New("the MCP server is unreachable")
	}
	if response.StatusCode != http.StatusUnauthorized && response.StatusCode != http.StatusForbidden {
		response.Body.Close()
		return fmt.Errorf("the MCP server did not ask for a login (HTTP %d); if it needs a token, add it as a header credential", response.StatusCode)
	}
	if err := handler.Authorize(ctx, request, response); err != nil {
		// Provider-controlled error details can echo client credentials or the authorization code.
		var retrieve *oauth2.RetrieveError
		switch {
		case errors.As(err, &retrieve):
			switch retrieve.ErrorCode {
			case "invalid_request", "invalid_client", "invalid_grant", "unauthorized_client", "unsupported_grant_type", "invalid_scope", "server_error", "temporarily_unavailable":
				return fmt.Errorf("the authorization server refused the login (%s)", retrieve.ErrorCode)
			default:
				return errors.New("the authorization server refused the login")
			}
		case errors.Is(err, errOAuthLoginDeclined), errors.Is(err, errOAuthLoginAuthURL):
			return fmt.Errorf("OAuth login failed: %w", err)
		case errors.Is(err, context.Canceled), errors.Is(err, context.DeadlineExceeded):
			return errors.New("OAuth login failed: the sign-in was not completed in time")
		case strings.Contains(err.Error(), "no configured client registration methods"):
			return errors.New("this server does not register clients automatically: enter the client ID of an OAuth app registered with the redirect URL shown in Settings → Vault, or add a token header")
		default:
			return errors.New("OAuth login failed")
		}
	}
	return nil
}
