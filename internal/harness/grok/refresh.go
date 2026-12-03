package grok

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"strings"
	"time"

	base "github.com/olegpustovit/agentpack/internal/harness"
	"golang.org/x/oauth2"
)

// The grok CLI renews five minutes before expiry (GROK_AUTH_EARLY_INVALIDATION_SECS) and rotates the
// refresh token. Renewing an hour ahead lets one machine renew for all of them.
const refreshAhead = time.Hour

// signIns are the auth.json entries ("<issuer>::<id>") that hold a renewable sign-in.
func signIns(data []byte) map[string]map[string]any {
	var file map[string]any
	if json.Unmarshal(data, &file) != nil {
		return nil
	}
	entries := map[string]map[string]any{}
	for name, value := range file {
		entry, _ := value.(map[string]any)
		key, _ := entry["key"].(string)
		refresh, _ := entry["refresh_token"].(string)
		if key != "" && refresh != "" {
			entries[name] = entry
		}
	}
	return entries
}

func expiresAt(entry map[string]any) time.Time {
	text, _ := entry["expires_at"].(string)
	expires, _ := time.Parse(time.RFC3339Nano, text)
	return expires
}

// ValidCredential reports whether auth.json holds a renewable Grok sign-in.
func ValidCredential(data []byte) bool {
	var file map[string]map[string]any
	if json.Unmarshal(data, &file) != nil {
		return false
	}
	for _, entry := range file {
		// An API key has no refresh token and never expires; a renewable sign-in needs both.
		if key, _ := entry["key"].(string); key != "" && (entry["refresh_token"] != nil && entry["refresh_token"] != "" || entry["expires_at"] == nil) {
			return true
		}
	}
	return false
}

// Freshness is when the latest access token in auth.json expires, zero when unknown.
func Freshness(data []byte) time.Time {
	var latest time.Time
	for _, entry := range signIns(data) {
		if expires := expiresAt(entry); expires.After(latest) {
			latest = expires
		}
	}
	return latest
}

// RefreshCredential renews every Grok sign-in in auth.json that has been due for late, keeping every
// other field, and returns nil while none is due.
func RefreshCredential(ctx context.Context, data []byte, late time.Duration) ([]byte, error) {
	var file map[string]any
	if err := json.Unmarshal(data, &file); err != nil {
		return nil, err
	}
	renewed := false
	for name, entry := range signIns(data) {
		if time.Until(expiresAt(entry)) > refreshAhead-late {
			continue
		}
		issuer, _ := entry["oidc_issuer"].(string)
		client, _ := entry["oidc_client_id"].(string)
		if issuer == "" || client == "" {
			continue
		}
		token, err := refreshOIDC(ctx, issuer, client, entry["refresh_token"].(string))
		if err != nil {
			return nil, err
		}
		entry["key"], entry["refresh_token"], entry["expires_at"] = token.AccessToken, token.RefreshToken, token.Expiry.UTC().Format(time.RFC3339Nano)
		file[name], renewed = entry, true
	}
	if !renewed {
		return nil, nil
	}
	return json.MarshalIndent(file, "", "  ")
}

func refreshOIDC(ctx context.Context, issuer, client, refresh string) (*oauth2.Token, error) {
	ctx, cancel := context.WithTimeout(ctx, 30*time.Second)
	defer cancel()
	request, err := http.NewRequestWithContext(ctx, http.MethodGet, strings.TrimSuffix(issuer, "/")+"/.well-known/openid-configuration", nil)
	if err != nil {
		return nil, err
	}
	response, err := http.DefaultClient.Do(request)
	if err != nil {
		return nil, err
	}
	defer response.Body.Close()
	var discovery struct {
		TokenEndpoint string `json:"token_endpoint"`
	}
	if response.StatusCode != http.StatusOK {
		return nil, fmt.Errorf("OIDC discovery answered %s", response.Status)
	}
	if err := json.NewDecoder(response.Body).Decode(&discovery); err != nil || discovery.TokenEndpoint == "" {
		return nil, errors.New("OIDC discovery names no token endpoint")
	}
	config := oauth2.Config{ClientID: client, Endpoint: oauth2.Endpoint{TokenURL: discovery.TokenEndpoint, AuthStyle: oauth2.AuthStyleInParams}}
	// oauth2 keeps the old refresh token when the provider does not rotate it.
	token, err := config.TokenSource(ctx, &oauth2.Token{RefreshToken: refresh, Expiry: time.Unix(1, 0)}).Token()
	var retrieve *oauth2.RetrieveError
	if errors.As(err, &retrieve) {
		// Name the status only: a token endpoint's body may echo credentials.
		switch retrieve.Response.StatusCode {
		case http.StatusBadRequest, http.StatusUnauthorized, http.StatusForbidden:
			return nil, base.RefreshRefused{Status: retrieve.Response.Status}
		}
		return nil, fmt.Errorf("token refresh answered %s", retrieve.Response.Status)
	}
	if err != nil {
		return nil, err
	}
	if token.AccessToken == "" || token.Expiry.IsZero() {
		return nil, errors.New("token refresh answered without a token")
	}
	return token, nil
}
