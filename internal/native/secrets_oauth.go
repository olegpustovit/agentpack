package native

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"math"
	"net/http"
	"net/url"
	"strings"
	"time"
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
	return prepareOAuthRevocation(c.URL, c.ID, c.Secret, s.Token.Access, s.Token.Refresh)
}

// OAuthRevocation is a prepared provider call for a single credential snapshot.
// The caller dispatches it only after committing the local change.
type OAuthRevocation func(context.Context, *http.Client) error

func (c SecretCodec) PrepareSealedOAuthRevocation(record SecretRecord, key *[32]byte, envelope []byte, generation int64) (OAuthRevocation, error) {
	var revoke OAuthRevocation
	_, err := c.openRecord(record, key, envelope, func(data []byte) error {
		var payload struct {
			Client oauthRevocationClient `json:"client"`
			State  oauthRevocationState  `json:"state"`
		}
		if json.Unmarshal(data, &payload) != nil || payload.State.Generation != generation {
			return errors.New("invalid sealed OAuth revocation payload")
		}
		revoke = payload.State.prepare(payload.Client)
		return nil
	})
	if err != nil {
		return nil, err
	}
	return revoke, nil
}

func PrepareLegacyOAuthRevocation(clientJSON, stateJSON string) (OAuthRevocation, error) {
	var client oauthRevocationClient
	var state oauthRevocationState
	if (clientJSON != "" && json.Unmarshal([]byte(clientJSON), &client) != nil) || json.Unmarshal([]byte(stateJSON), &state) != nil {
		return nil, errors.New("invalid legacy OAuth revocation payload")
	}
	return state.prepare(client), nil
}

// OAuthSignOut contains a token-free legacy state or encrypted replacement and
// a provider operation. Empty state means there was no token set to clear.
type OAuthSignOut struct {
	State      []byte
	Generation int64
	Revoke     OAuthRevocation
}

func PrepareLegacyOAuthSignOut(clientJSON, stateJSON, node string) (OAuthSignOut, error) {
	return prepareOAuthSignOut([]byte(clientJSON), []byte(stateJSON), node, nil)
}

func (c SecretCodec) PrepareSealedOAuthSignOut(record SecretRecord, key *[32]byte, envelope []byte, generation int64, node string) (OAuthSignOut, error) {
	var next OAuthSignOut
	_, err := c.openRecord(record, key, envelope, func(body []byte) error {
		var payload struct {
			Client json.RawMessage `json:"client"`
			State  json.RawMessage `json:"state"`
		}
		if json.Unmarshal(body, &payload) != nil {
			return errors.New("invalid sealed OAuth sign-out payload")
		}
		defer clear(payload.Client)
		defer clear(payload.State)
		prepared, err := prepareOAuthSignOut(payload.Client, payload.State, node, &generation)
		if err != nil || len(prepared.State) == 0 {
			next = prepared
			return err
		}
		defer clear(prepared.State)
		if record.Revision == math.MaxUint64 {
			return errors.New("sealed MCP revision exhausted")
		}
		payload.State = prepared.State
		encoded, err := json.Marshal(payload)
		if err != nil {
			return err
		}
		defer clear(encoded)
		updated := record
		updated.Revision++
		prepared.State, err = c.Seal(updated, key, encoded)
		if err != nil {
			return err
		}
		next = prepared
		return nil
	})
	if err != nil {
		return OAuthSignOut{}, err
	}
	return next, nil
}

func prepareOAuthSignOut(clientJSON, stateJSON []byte, node string, expected *int64) (OAuthSignOut, error) {
	var client oauthRevocationClient
	var state oauthRevocationState
	if (len(clientJSON) != 0 && json.Unmarshal(clientJSON, &client) != nil) || json.Unmarshal(stateJSON, &state) != nil ||
		expected != nil && state.Generation != *expected {
		return OAuthSignOut{}, errors.New("invalid OAuth sign-out payload")
	}
	if state.Token == nil {
		return OAuthSignOut{}, nil
	}
	if state.Generation == math.MaxInt64 {
		return OAuthSignOut{}, errors.New("MCP credential generation exhausted")
	}
	var fields map[string]json.RawMessage
	if err := json.Unmarshal(stateJSON, &fields); err != nil {
		return OAuthSignOut{}, err
	}
	clear(fields["token"])
	delete(fields, "token")
	update := oauthRefreshUpdate{Generation: state.Generation + 1, Status: "needs_login", UpdatedAt: time.Now().UTC(), UpdatedBy: node}
	patch, err := json.Marshal(update)
	if err != nil {
		return OAuthSignOut{}, err
	}
	if err := json.Unmarshal(patch, &fields); err != nil {
		return OAuthSignOut{}, err
	}
	encoded, err := json.Marshal(fields)
	if err != nil {
		return OAuthSignOut{}, err
	}
	return OAuthSignOut{State: encoded, Generation: update.Generation, Revoke: state.prepare(client)}, nil
}

func prepareOAuthRevocation(endpoint, clientID, clientSecret, accessToken, refreshToken string) OAuthRevocation {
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
