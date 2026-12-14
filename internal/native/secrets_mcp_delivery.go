package native

import (
	"encoding/json"
	"errors"
	"iter"
	"maps"
	"net/http"
	"strings"
	"time"
)

// MCPBridgeHeaders keeps bridge header values opaque to routing and caching code.
type MCPBridgeHeaders struct{ values map[string]string }

func NewMCPBridgeHeaders(values map[string]string) MCPBridgeHeaders {
	return MCPBridgeHeaders{values: values}
}

func (h MCPBridgeHeaders) Names() iter.Seq[string] { return maps.Keys(h.values) }

func (h MCPBridgeHeaders) IsZero() bool { return len(h.values) == 0 }

func (h MCPBridgeHeaders) MarshalJSON() ([]byte, error) { return json.Marshal(h.values) }

func (h *MCPBridgeHeaders) UnmarshalJSON(body []byte) error { return json.Unmarshal(body, &h.values) }

func (h MCPBridgeHeaders) Apply(target http.Header) {
	for key, value := range h.values {
		target.Set(key, value)
	}
}

func (h MCPBridgeHeaders) VisitRedactions(remember func(string)) {
	for _, value := range h.values {
		remember(value)
		remember(strings.TrimPrefix(value, "Bearer "))
	}
}

// OAuthDelivery contains bridge headers and public scheduling metadata.
type OAuthDelivery struct {
	Generation int64             `json:"generation"`
	Status     string            `json:"status"`
	Renewer    string            `json:"renewer"`
	Headers    MCPBridgeHeaders  `json:"headers"`
	Env        MCPEnvironment    `json:"env"`
	Token      *OAuthTokenTiming `json:"-"`

	accessPresent bool
}

type OAuthTokenTiming struct {
	IssuedAt time.Time `json:"issued_at"`
	Expiry   time.Time `json:"expiry"`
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
	view, err := c.parseOAuthDelivery(payload.State)
	if err != nil || view.Generation != generation {
		return OAuthDelivery{}, errors.New("invalid sealed OAuth delivery payload")
	}
	return view, nil
}

func LegacyOAuthDelivery(stateJSON string) (OAuthDelivery, error) {
	return InstalledSecretCodec().parseOAuthDelivery([]byte(stateJSON))
}

func (c SecretCodec) parseOAuthDelivery(state []byte) (OAuthDelivery, error) {
	var wire struct {
		OAuthDelivery
		Token *struct {
			Access string `json:"access_token"`
			Kind   string `json:"token_type"`
			OAuthTokenTiming
		} `json:"token"`
	}
	if json.Unmarshal(state, &wire) != nil {
		return OAuthDelivery{}, errors.New("invalid OAuth delivery payload")
	}
	view := wire.OAuthDelivery
	if token := wire.Token; token != nil {
		header, err := c.formatOAuthAuthorization(token.Kind, token.Access)
		if err != nil {
			return OAuthDelivery{}, err
		}
		view.Headers = NewMCPBridgeHeaders(map[string]string{"Authorization": header})
		timing := token.OAuthTokenTiming
		view.Token = &timing
		view.accessPresent = token.Access != ""
	}
	return view, nil
}

func (c SecretCodec) formatOAuthAuthorization(kind, access string) (string, error) {
	if c.oauthAuthorization != nil {
		return c.oauthAuthorization(kind, access)
	}
	if kind == "" || strings.EqualFold(kind, "bearer") {
		kind = "Bearer"
	}
	return kind + " " + access, nil
}
