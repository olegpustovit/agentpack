package native

import (
	"encoding/json"
	"errors"
	"math"
	"slices"
	"time"

	"golang.org/x/oauth2"
)

type MCPToken struct {
	AccessToken  string    `json:"access_token"`
	TokenType    string    `json:"token_type,omitempty"`
	RefreshToken string    `json:"refresh_token,omitempty"`
	IssuedAt     time.Time `json:"issued_at"`
	Expiry       time.Time `json:"expiry,omitzero"`
}

type MCPCredentialState struct {
	Generation int64            `json:"generation"`
	Status     string           `json:"status"`
	Headers    MCPBridgeHeaders `json:"headers,omitzero"`
	Env        MCPEnvironment   `json:"env,omitzero"`
	Token      *MCPToken        `json:"token,omitempty"`
	Renewer    string           `json:"renewer,omitempty"`
	UpdatedAt  time.Time        `json:"updated_at"`
	UpdatedBy  string           `json:"updated_by,omitempty"`
}

type MCPOAuthClient struct {
	ClientID      string   `json:"client_id"`
	ClientSecret  string   `json:"client_secret,omitempty"`
	AuthURL       string   `json:"auth_url"`
	TokenURL      string   `json:"token_url"`
	AuthStyle     int      `json:"auth_style,omitempty"`
	Scopes        []string `json:"scopes,omitempty"`
	RedirectURL   string   `json:"redirect_url,omitempty"`
	Issuer        string   `json:"issuer,omitempty"`
	RevocationURL string   `json:"revocation_url,omitempty"`
}

// MCPRecord is the encrypted MCP payload. Static header and environment values
// remain opaque after reading either its sealed or its legacy representation.
type MCPRecord struct {
	Client MCPOAuthClient     `json:"client"`
	State  MCPCredentialState `json:"state"`
}

func (c SecretCodec) OpenMCPRecord(record SecretRecord, key *[32]byte, envelope []byte) (MCPRecord, error) {
	var payload MCPRecord
	_, err := c.openRecord(record, key, envelope, func(data []byte) error {
		if json.Unmarshal(data, &payload) != nil {
			return errSealedStaticMCPPayload
		}
		return nil
	})
	if err != nil {
		return MCPRecord{}, err
	}
	return payload, nil
}

// SealedMCPStatus validates the stored record and returns its display status.
func (c SecretCodec) SealedMCPStatus(record SecretRecord, key *[32]byte, envelope []byte, generation int64) (string, error) {
	if c.staticMCPDelivery != nil {
		body, aad, err := sealedRecordInput(record, key, envelope)
		if err != nil {
			return "", err
		}
		view, projected, err := c.staticMCPDelivery(body, key[:], aad, generation)
		if err != nil {
			return "", err
		}
		if projected {
			return view.Status, nil
		}
	}
	payload, err := c.OpenMCPRecord(record, key, envelope)
	if err != nil {
		return "", err
	}
	if payload.State.Generation != generation {
		return "", errSealedStaticMCPGeneration
	}
	return payload.State.Status, nil
}

// LegacyMCPConversionMetadata carries only the public metadata and eligibility
// decision for sealing a legacy OAuth credential, keeping token bytes in native.
type LegacyMCPConversionMetadata struct {
	Generation  int64
	Status      string
	Issuer      string
	ExpiresAt   time.Time
	Names       []string
	Convertible bool
}

// CheckLegacyMCPConversion validates a legacy row's client and state JSON and
// reports whether it is a renewable OAuth credential with a known auth style.
func CheckLegacyMCPConversion(client, state string) (LegacyMCPConversionMetadata, error) {
	var payload MCPRecord
	if client != "" && json.Unmarshal([]byte(client), &payload.Client) != nil {
		return LegacyMCPConversionMetadata{}, errors.New("unreadable MCP credential client")
	}
	if json.Unmarshal([]byte(state), &payload.State) != nil {
		return LegacyMCPConversionMetadata{}, errors.New("unreadable MCP credential state")
	}
	meta := LegacyMCPConversionMetadata{
		Generation: payload.State.Generation,
		Status:     payload.State.Status,
		Issuer:     payload.Client.Issuer,
	}
	for name := range payload.State.Headers.Names() {
		meta.Names = append(meta.Names, name)
	}
	for name := range payload.State.Env.Names() {
		meta.Names = append(meta.Names, name)
	}
	slices.Sort(meta.Names)
	style := oauth2.AuthStyle(payload.Client.AuthStyle)
	if token := payload.State.Token; token != nil {
		meta.ExpiresAt = token.Expiry
		meta.Convertible = payload.State.Generation > 0 && payload.State.Generation < math.MaxInt64 &&
			token.RefreshToken != "" && (style == oauth2.AuthStyleInHeader || style == oauth2.AuthStyleInParams)
	}
	return meta, nil
}

// LegacyMCPStatus validates the same client and state shapes as the full reader.
func LegacyMCPStatus(client, state string) (string, error) {
	var payload MCPRecord
	if client != "" && json.Unmarshal([]byte(client), &payload.Client) != nil {
		return "", errors.New("unreadable MCP credential client")
	}
	if json.Unmarshal([]byte(state), &payload.State) != nil {
		return "", errors.New("unreadable MCP credential state")
	}
	return payload.State.Status, nil
}

func (c SecretCodec) SealMCPRecord(record SecretRecord, key *[32]byte, payload MCPRecord) ([]byte, error) {
	return c.sealMCPRecord(record, key, payload)
}

// SealLegacyMCPRecord preserves fields from legacy rows this reader does not interpret.
func (c SecretCodec) SealLegacyMCPRecord(record SecretRecord, key *[32]byte, client, state string) ([]byte, error) {
	payload := struct {
		Client json.RawMessage `json:"client"`
		State  json.RawMessage `json:"state"`
	}{json.RawMessage(client), json.RawMessage(state)}
	defer clear(payload.Client)
	defer clear(payload.State)
	return c.sealMCPRecord(record, key, payload)
}

func (c SecretCodec) sealMCPRecord(record SecretRecord, key *[32]byte, payload any) ([]byte, error) {
	data, err := json.Marshal(payload)
	if err != nil {
		return nil, err
	}
	defer clear(data)
	return c.Seal(record, key, data)
}
