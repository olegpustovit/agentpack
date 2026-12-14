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
	Generation       int64
	Status, Renewer  string
	IssuedAt, Expiry time.Time
	Renewable        bool

	PrepareRotation func(renewer, connected string) (OAuthRotation, error)
	RefreshLegacy   LegacyOAuthRefresh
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
	if json.Unmarshal(data, &payload) != nil {
		return OAuthRefreshSnapshot{}, errors.New("invalid sealed OAuth refresh payload")
	}
	snapshot, refresh, err := parseOAuthRefresh(payload.Client, payload.State)
	if err != nil || snapshot.Generation != generation {
		return OAuthRefreshSnapshot{}, errors.New("invalid sealed OAuth refresh payload")
	}
	refresh.record = record
	snapshot.PrepareRotation = func(renewer, connected string) (OAuthRotation, error) {
		return refresh.prepareRotation(c, key, renewer, connected)
	}
	return snapshot, nil
}

func PrepareLegacyOAuthRefresh(clientJSON, stateJSON string) (OAuthRefreshSnapshot, error) {
	snapshot, _, err := parseOAuthRefresh([]byte(clientJSON), []byte(stateJSON))
	return snapshot, err
}

func parseOAuthRefresh(clientJSON, stateJSON []byte) (OAuthRefreshSnapshot, oauthRefresh, error) {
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
	var fields map[string]json.RawMessage
	if len(clientJSON) != 0 && json.Unmarshal(clientJSON, &client) != nil ||
		json.Unmarshal(stateJSON, &state) != nil || json.Unmarshal(stateJSON, &fields) != nil || fields == nil {
		return OAuthRefreshSnapshot{}, oauthRefresh{}, errors.New("invalid OAuth refresh payload")
	}
	refresh := oauthRefresh{
		client:  oauth2.Config{ClientID: client.ID, ClientSecret: client.Secret, Endpoint: oauth2.Endpoint{TokenURL: client.URL, AuthStyle: client.Style}},
		refresh: state.Token.Refresh, state: fields, clientJSON: clientJSON, generation: state.Generation,
	}
	return OAuthRefreshSnapshot{
		Generation: state.Generation, Status: state.Status, Renewer: state.Renewer,
		IssuedAt: state.Token.IssuedAt, Expiry: state.Token.Expiry, Renewable: state.Token.Refresh != "",
		RefreshLegacy: refresh.refreshLegacy,
	}, refresh, nil
}

func (s oauthRefresh) prepareRotation(codec SecretCodec, key *[32]byte, renewer, connected string) (OAuthRotation, error) {
	if s.generation <= 0 || s.generation == math.MaxInt64 || s.record.Revision == math.MaxUint64 || s.refresh == "" {
		return nil, errors.New("staged MCP rotation requires a sealed renewable credential")
	}
	if style := s.client.Endpoint.AuthStyle; style != oauth2.AuthStyleInHeader && style != oauth2.AuthStyleInParams {
		return nil, errors.New("staged MCP rotation requires a known provider authentication style")
	}
	return func(ctx context.Context, client *http.Client) ([]byte, time.Time, error) {
		refreshed, err := requestOAuthRefresh(ctx, client, &s.client, s.refresh)
		if err != nil {
			return nil, time.Time{}, errors.New("OAuth refresh did not return a usable provider response")
		}
		expiry := refreshed.Expiry.UTC()
		if err := s.apply(oauthRefreshUpdate{Generation: s.generation + 1, Status: connected, Renewer: renewer,
			Token: s.rotatedToken(refreshed, time.Now().UTC())}); err != nil {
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

func requestOAuthRefresh(ctx context.Context, client *http.Client, config *oauth2.Config, refresh string) (*oauth2.Token, error) {
	provider := *client
	provider.CheckRedirect = func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }
	refreshCtx, cancel := context.WithTimeout(context.WithValue(ctx, oauth2.HTTPClient, &provider), 30*time.Second)
	defer cancel()
	// shortcut: the refresh omits RFC 8707 resource; add it if a server requires it on refresh.
	return config.TokenSource(refreshCtx, &oauth2.Token{RefreshToken: refresh, Expiry: time.Unix(1, 0)}).Token()
}

type oauthRefreshUpdate struct {
	Generation int64         `json:"generation"`
	Status     string        `json:"status"`
	Renewer    string        `json:"renewer,omitempty"`
	Token      *rotatedToken `json:"token,omitempty"`
	UpdatedAt  time.Time     `json:"updated_at,omitzero"`
	UpdatedBy  string        `json:"updated_by,omitempty"`
}

type rotatedToken struct {
	Access  string    `json:"access_token"`
	Type    string    `json:"token_type,omitempty"`
	Refresh string    `json:"refresh_token,omitempty"`
	Issued  time.Time `json:"issued_at"`
	Expiry  time.Time `json:"expiry,omitzero"`
}

func (s oauthRefresh) rotatedToken(refreshed *oauth2.Token, issued time.Time) *rotatedToken {
	refresh := refreshed.RefreshToken
	if refresh == "" {
		refresh = s.refresh
	}
	return &rotatedToken{refreshed.AccessToken, refreshed.TokenType, refresh, issued, refreshed.Expiry.UTC()}
}

func (s oauthRefresh) apply(update oauthRefreshUpdate) error {
	body, err := json.Marshal(update)
	if err != nil {
		return err
	}
	defer clear(body)
	return json.Unmarshal(body, &s.state)
}

// LegacyOAuthRefresh keeps the provider request and response inside Secrets.
// Only the legacy storage callback receives the encoded state and its CAS generation.
type LegacyOAuthRefresh func(ctx context.Context, client *http.Client, node string, generationFloor int64, persist func(generation int64, encodedState string) error) (needsLogin bool, err error)

func (s oauthRefresh) refreshLegacy(ctx context.Context, client *http.Client, node string, generationFloor int64, persist func(int64, string) error) (bool, error) {
	base := max(s.generation, generationFloor)
	update := oauthRefreshUpdate{Generation: base, Status: "needs_login", UpdatedBy: node}
	if s.refresh != "" {
		if base == math.MaxInt64 {
			return false, errors.New("MCP credential generation exhausted")
		}
		config := s.client
		auto := config.Endpoint.AuthStyle == oauth2.AuthStyleAutoDetect
		if auto {
			config.Endpoint.AuthStyle = oauth2.AuthStyleInHeader
			if config.ClientSecret == "" {
				config.Endpoint.AuthStyle = oauth2.AuthStyleInParams
			}
		}
		ctx, cancel := context.WithTimeout(ctx, 30*time.Second)
		defer cancel()
		// x/oauth2 auto-detect retries all errors, including lost responses.
		refreshed, err := requestOAuthRefresh(ctx, client, &config, s.refresh)
		var retrieve *oauth2.RetrieveError
		if auto && config.Endpoint.AuthStyle == oauth2.AuthStyleInHeader && errors.As(err, &retrieve) &&
			retrieve.Response != nil && (retrieve.Response.StatusCode == http.StatusBadRequest || retrieve.Response.StatusCode == http.StatusUnauthorized) && retrieve.ErrorCode == "invalid_client" {
			config.Endpoint.AuthStyle = oauth2.AuthStyleInParams
			refreshed, err = requestOAuthRefresh(ctx, client, &config, s.refresh)
		}
		if err == nil {
			update.Generation++
			update.Status, update.Renewer = "connected", node
			update.Token = s.rotatedToken(refreshed, time.Now().UTC())
		} else {
			retrieve = nil
			if !errors.As(err, &retrieve) || retrieve.Response == nil || retrieve.Response.StatusCode >= 500 ||
				retrieve.Response.StatusCode >= 300 && retrieve.Response.StatusCode < 400 {
				return false, errors.New("MCP token refresh failed: token endpoint unreachable")
			}
		}
	}
	update.UpdatedAt = time.Now().UTC()
	if err := s.apply(update); err != nil {
		return false, err
	}
	data, err := json.Marshal(s.state)
	if err != nil {
		return false, err
	}
	defer clear(data)
	return update.Token == nil, persist(base, string(data))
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
		State json.RawMessage `json:"state"`
	}
	if json.Unmarshal(data, &payload) != nil {
		return OAuthDelivery{}, errors.New("invalid sealed OAuth delivery payload")
	}
	defer clear(payload.State)
	view, err := parseOAuthDelivery(payload.State)
	if err != nil || view.Generation != generation {
		return OAuthDelivery{}, errors.New("invalid sealed OAuth delivery payload")
	}
	return view, nil
}

func LegacyOAuthDelivery(stateJSON string) (OAuthDelivery, error) {
	return parseOAuthDelivery([]byte(stateJSON))
}

func parseOAuthDelivery(state []byte) (OAuthDelivery, error) {
	var view OAuthDelivery
	if json.Unmarshal(state, &view) != nil {
		return OAuthDelivery{}, errors.New("invalid OAuth delivery payload")
	}
	return view, nil
}
