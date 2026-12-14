package native

import (
	"context"
	"encoding/json"
	"errors"
	"math"
	"net/http"
	"time"

	"golang.org/x/oauth2"
)

// OAuthRefreshSnapshot exposes authenticated scheduling fields. The OAuth
// client and refresh token remain private to the operation.
type OAuthRefreshSnapshot struct {
	Status, Renewer  string
	IssuedAt, Expiry time.Time
	Renewable        bool

	PrepareRotation func(renewer, connected string) (OAuthRotation, error)
}

// OAuthRotation returns the next authenticated envelope and public expiry.
// The operation must run only after durable dispatch authorization.
type OAuthRotation func(context.Context, *http.Client) ([]byte, time.Time, error)

type oauthRefresh struct {
	client     oauth2.Config
	refresh    string
	state      map[string]json.RawMessage
	clientJSON json.RawMessage
	generation int64
	record     SecretRecord
}

func (c SecretCodec) PrepareSealedOAuthRefresh(record SecretRecord, key *[32]byte, envelope []byte, generation int64) (OAuthRefreshSnapshot, error) {
	data, err := c.Open(record, key, envelope)
	if err != nil {
		return OAuthRefreshSnapshot{}, err
	}
	defer clear(data)
	var payload struct {
		Client json.RawMessage `json:"client"`
		State  json.RawMessage `json:"state"`
	}
	var client struct {
		ID     string           `json:"client_id"`
		Secret string           `json:"client_secret"`
		URL    string           `json:"token_url"`
		Style  oauth2.AuthStyle `json:"auth_style"`
	}
	var state struct {
		Generation int64  `json:"generation"`
		Status     string `json:"status"`
		Renewer    string `json:"renewer"`
		Token      struct {
			Refresh  string    `json:"refresh_token"`
			IssuedAt time.Time `json:"issued_at"`
			Expiry   time.Time `json:"expiry"`
		} `json:"token"`
	}
	if json.Unmarshal(data, &payload) != nil || json.Unmarshal(payload.Client, &client) != nil ||
		json.Unmarshal(payload.State, &state) != nil || state.Generation != generation {
		return OAuthRefreshSnapshot{}, errors.New("invalid sealed OAuth refresh payload")
	}
	var fields map[string]json.RawMessage
	if json.Unmarshal(payload.State, &fields) != nil {
		return OAuthRefreshSnapshot{}, errors.New("invalid sealed OAuth refresh state")
	}
	snapshot := oauthRefresh{
		client:  oauth2.Config{ClientID: client.ID, ClientSecret: client.Secret, Endpoint: oauth2.Endpoint{TokenURL: client.URL, AuthStyle: client.Style}},
		refresh: state.Token.Refresh, state: fields, clientJSON: payload.Client, generation: generation, record: record,
	}
	return OAuthRefreshSnapshot{
		Status: state.Status, Renewer: state.Renewer, IssuedAt: state.Token.IssuedAt, Expiry: state.Token.Expiry, Renewable: state.Token.Refresh != "",
		PrepareRotation: func(renewer, connected string) (OAuthRotation, error) {
			return snapshot.prepareRotation(c, key, renewer, connected)
		},
	}, nil
}

func (s oauthRefresh) prepareRotation(codec SecretCodec, key *[32]byte, renewer, connected string) (OAuthRotation, error) {
	if s.generation <= 0 || s.generation == math.MaxInt64 || s.record.Revision == math.MaxUint64 || s.refresh == "" {
		return nil, errors.New("staged MCP rotation requires a sealed renewable credential")
	}
	if style := s.client.Endpoint.AuthStyle; style != oauth2.AuthStyleInHeader && style != oauth2.AuthStyleInParams {
		return nil, errors.New("staged MCP rotation requires a known provider authentication style")
	}
	return func(ctx context.Context, client *http.Client) ([]byte, time.Time, error) {
		provider := *client
		provider.CheckRedirect = func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }
		refreshed, err := RequestOAuthRefresh(ctx, &provider, &s.client, s.refresh)
		if err != nil {
			return nil, time.Time{}, errors.New("OAuth refresh did not return a usable provider response")
		}
		issued, expiry := time.Now().UTC(), refreshed.Expiry.UTC()
		type rotatedToken struct {
			Access  string    `json:"access_token"`
			Type    string    `json:"token_type,omitempty"`
			Refresh string    `json:"refresh_token,omitempty"`
			Issued  time.Time `json:"issued_at"`
			Expiry  time.Time `json:"expiry,omitzero"`
		}
		token := rotatedToken{refreshed.AccessToken, refreshed.TokenType, refreshed.RefreshToken, issued, expiry}
		// OAuth providers can renew the access token without rotating the refresh token.
		if token.Refresh == "" {
			token.Refresh = s.refresh
		}
		update, err := json.Marshal(struct {
			Generation int64        `json:"generation"`
			Status     string       `json:"status"`
			Renewer    string       `json:"renewer"`
			Token      rotatedToken `json:"token"`
		}{s.generation + 1, connected, renewer, token})
		if err != nil {
			return nil, time.Time{}, err
		}
		defer clear(update)
		if err := json.Unmarshal(update, &s.state); err != nil {
			return nil, time.Time{}, err
		}
		body, err := json.Marshal(struct {
			Client json.RawMessage            `json:"client"`
			State  map[string]json.RawMessage `json:"state"`
		}{s.clientJSON, s.state})
		if err != nil {
			return nil, time.Time{}, err
		}
		defer clear(body)
		record := s.record
		record.Revision++
		sealed, err := codec.Seal(record, key, body)
		return sealed, expiry, err
	}, nil
}

func RequestOAuthRefresh(ctx context.Context, client *http.Client, config *oauth2.Config, refresh string) (*oauth2.Token, error) {
	refreshCtx, cancel := context.WithTimeout(context.WithValue(ctx, oauth2.HTTPClient, client), 30*time.Second)
	defer cancel()
	// shortcut: the refresh omits RFC 8707 resource; add it if a server requires it on refresh.
	return config.TokenSource(refreshCtx, &oauth2.Token{RefreshToken: refresh, Expiry: time.Unix(1, 0)}).Token()
}

// OAuthDelivery contains only the data the authorized MCP bridge needs.
// A provider client secret or refresh token is never part of this projection.
type OAuthDelivery struct {
	Generation int64             `json:"generation"`
	Status     string            `json:"status"`
	Renewer    string            `json:"renewer"`
	Headers    map[string]string `json:"headers"`
	Env        map[string]string `json:"env"`
	Token      *struct {
		Access   string    `json:"access_token"`
		Type     string    `json:"token_type"`
		IssuedAt time.Time `json:"issued_at"`
		Expiry   time.Time `json:"expiry"`
	} `json:"token"`
}

func (c SecretCodec) SealedOAuthDelivery(record SecretRecord, key *[32]byte, envelope []byte, generation int64) (OAuthDelivery, error) {
	data, err := c.Open(record, key, envelope)
	if err != nil {
		return OAuthDelivery{}, err
	}
	defer clear(data)
	var payload struct {
		State OAuthDelivery `json:"state"`
	}
	if json.Unmarshal(data, &payload) != nil || payload.State.Generation != generation {
		return OAuthDelivery{}, errors.New("invalid sealed OAuth delivery payload")
	}
	return payload.State, nil
}
