package native

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/url"
	"strings"
)

type oauthRevocationClient struct {
	ID     string `json:"client_id"`
	Secret string `json:"client_secret"`
	URL    string `json:"revocation_url"`
}

type oauthRevocationState struct {
	Generation int64 `json:"generation"`
	Token      *struct {
		Access  string `json:"access_token"`
		Refresh string `json:"refresh_token"`
	} `json:"token"`
}

func (s oauthRevocationState) prepare(c oauthRevocationClient) OAuthRevocation {
	if s.Token == nil {
		return nil
	}
	return PrepareOAuthRevocation(c.URL, c.ID, c.Secret, s.Token.Access, s.Token.Refresh)
}

// OAuthRevocation is a prepared provider call for a single credential snapshot.
// The caller dispatches it only after committing the local change.
type OAuthRevocation func(context.Context, *http.Client) error

func (c SecretCodec) PrepareSealedOAuthRevocation(record SecretRecord, key *[32]byte, envelope []byte, generation int64) (OAuthRevocation, error) {
	data, err := c.Open(record, key, envelope)
	if err != nil {
		return nil, err
	}
	defer clear(data)
	var payload struct {
		Client oauthRevocationClient `json:"client"`
		State  oauthRevocationState  `json:"state"`
	}
	if json.Unmarshal(data, &payload) != nil || payload.State.Generation != generation {
		return nil, errors.New("invalid sealed OAuth revocation payload")
	}
	return payload.State.prepare(payload.Client), nil
}

func PrepareLegacyOAuthRevocation(clientJSON, stateJSON string) (OAuthRevocation, error) {
	var client oauthRevocationClient
	var state oauthRevocationState
	if (clientJSON != "" && json.Unmarshal([]byte(clientJSON), &client) != nil) || json.Unmarshal([]byte(stateJSON), &state) != nil {
		return nil, errors.New("invalid legacy OAuth revocation payload")
	}
	return state.prepare(client), nil
}

func PrepareOAuthRevocation(endpoint, clientID, clientSecret, accessToken, refreshToken string) OAuthRevocation {
	value, hint := refreshToken, "refresh_token"
	if value == "" {
		value, hint = accessToken, "access_token"
	}
	if endpoint == "" || value == "" {
		return nil
	}
	return func(ctx context.Context, client *http.Client) error {
		form := url.Values{"token": {value}, "token_type_hint": {hint}}
		if clientSecret == "" {
			form.Set("client_id", clientID)
		}
		request, err := http.NewRequestWithContext(ctx, http.MethodPost, endpoint, strings.NewReader(form.Encode()))
		if err != nil {
			return errors.New("invalid token revocation endpoint")
		}
		request.Header.Set("Content-Type", "application/x-www-form-urlencoded")
		if clientSecret != "" {
			request.SetBasicAuth(url.QueryEscape(clientID), url.QueryEscape(clientSecret))
		}
		provider := *client
		provider.CheckRedirect = func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }
		response, err := provider.Do(request)
		if err != nil {
			return errors.New("token revocation endpoint unreachable")
		}
		response.Body.Close()
		if response.StatusCode != http.StatusOK {
			return fmt.Errorf("token revocation answered HTTP %d", response.StatusCode)
		}
		return nil
	}
}
