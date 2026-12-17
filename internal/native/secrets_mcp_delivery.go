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

// DeliveryJSON encodes a static header object after bridge authorization.
func (h MCPBridgeHeaders) DeliveryJSON() (json.RawMessage, error) {
	return InstalledSecretCodec().mcpHeaderJSON(h)
}

func (c SecretCodec) mcpHeaderJSON(h MCPBridgeHeaders) ([]byte, error) {
	if c.mcpHeaders != nil && !h.IsZero() {
		data, err := c.mcpHeaders(h)
		if err != nil {
			return nil, err
		}
		if len(data) == 0 || data[0] != '{' || !json.Valid(data) {
			clear(data)
			return nil, errors.New("invalid libap_secrets MCP header output")
		}
		return data, nil
	}
	return h.MarshalJSON()
}

func (h MCPBridgeHeaders) Apply(target http.Header) {
	for key, value := range h.values {
		target.Set(key, value)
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

type oauthDeliveryWire struct {
	OAuthDelivery
	Token *struct {
		Access string `json:"access_token"`
		Kind   string `json:"token_type"`
		OAuthTokenTiming
	} `json:"token"`
}

type sealedOAuthDeliveryState struct {
	wire  oauthDeliveryWire
	valid bool
}

var (
	errSealedOAuthDelivery       = errors.New("invalid sealed OAuth delivery payload")
	errSealedStaticMCPPayload    = errors.New("invalid sealed credential payload")
	errSealedStaticMCPGeneration = errors.New("invalid sealed MCP credential generation")
)

// StaticMCPDelivery contains projected static header or env credential fields.
type StaticMCPDelivery struct {
	Generation int64
	Status     string
	Headers    MCPBridgeHeaders
	Env        MCPEnvironment
	UpdatedAt  time.Time
}

func (c SecretCodec) SealedStaticMCPDelivery(record SecretRecord, key *[32]byte, envelope []byte, generation int64) (StaticMCPDelivery, error) {
	if c.staticMCPDelivery != nil {
		body, aad, err := sealedRecordInput(record, key, envelope)
		if err != nil {
			return StaticMCPDelivery{}, err
		}
		view, projected, err := c.staticMCPDelivery(body, key[:], aad, generation)
		if err != nil {
			return StaticMCPDelivery{}, err
		}
		if projected {
			return view, nil
		}
	}
	payload, err := c.OpenMCPRecord(record, key, envelope)
	if err != nil {
		return StaticMCPDelivery{}, err
	}
	if payload.State.Generation != generation {
		return StaticMCPDelivery{}, errSealedStaticMCPGeneration
	}
	return StaticMCPDelivery{
		Generation: payload.State.Generation,
		Status:     payload.State.Status,
		Headers:    payload.State.Headers,
		Env:        payload.State.Env,
		UpdatedAt:  payload.State.UpdatedAt,
	}, nil
}

func (s *sealedOAuthDeliveryState) UnmarshalJSON(state []byte) error {
	var wire oauthDeliveryWire
	s.valid = json.Unmarshal(state, &wire) == nil
	s.wire = wire
	// Like the previous RawMessage reader, use only the last state member.
	return nil
}

func (c SecretCodec) SealedOAuthDelivery(record SecretRecord, key *[32]byte, envelope []byte, generation int64) (OAuthDelivery, error) {
	if c.oauthDelivery != nil {
		body, aad, err := sealedRecordInput(record, key, envelope)
		if err != nil {
			return OAuthDelivery{}, err
		}
		view, projected, err := c.oauthDelivery(body, key[:], aad, generation)
		if err != nil {
			return OAuthDelivery{}, err
		}
		if projected {
			return view, nil
		}
	}
	var wire oauthDeliveryWire
	_, err := c.openRecord(record, key, envelope, func(data []byte) error {
		var payload struct {
			State sealedOAuthDeliveryState `json:"state"`
		}
		if json.Unmarshal(data, &payload) != nil || !payload.State.valid || payload.State.wire.Generation != generation {
			return errSealedOAuthDelivery
		}
		wire = payload.State.wire
		return nil
	})
	if err != nil {
		return OAuthDelivery{}, err
	}
	view, err := c.finishOAuthDelivery(wire)
	if err != nil {
		return OAuthDelivery{}, errSealedOAuthDelivery
	}
	return view, nil
}

func LegacyOAuthDelivery(stateJSON string) (OAuthDelivery, error) {
	return InstalledSecretCodec().parseOAuthDelivery([]byte(stateJSON))
}

func (c SecretCodec) parseOAuthDelivery(state []byte) (OAuthDelivery, error) {
	var wire oauthDeliveryWire
	if json.Unmarshal(state, &wire) != nil {
		return OAuthDelivery{}, errors.New("invalid OAuth delivery payload")
	}
	return c.finishOAuthDelivery(wire)
}

func (c SecretCodec) finishOAuthDelivery(wire oauthDeliveryWire) (OAuthDelivery, error) {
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
