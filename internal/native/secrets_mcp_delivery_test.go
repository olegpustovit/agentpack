package native

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"testing"
)

func oauthDeliveryAuthorization(view OAuthDelivery) string {
	header := make(http.Header)
	view.Headers.Apply(header)
	return header.Get("Authorization")
}

func TestGoOAuthDelivery(t *testing.T) {
	checkOAuthDelivery(t, SecretCodec{})
	checkSealedOAuthReaderCompatibility(t, SecretCodec{})
}

func TestGoMCPHeaderJSON(t *testing.T) {
	checkMCPHeaderJSON(t, SecretCodec{})
}

func checkMCPHeaderJSON(t *testing.T, codec SecretCodec) {
	t.Helper()
	ascii := make([]byte, 128)
	for i := range ascii {
		ascii[i] = byte(i)
	}
	for _, values := range []map[string]string{nil, {}, {
		"z-Token": "a\t<&>\"\\\u2028\u2029🦀�\r\n\x00",
		"A-First": "",
		"X-Bytes": string(ascii),
	}, {"X-Invalid": "\xff\xe2\x82Z"}} {
		headers := NewMCPBridgeHeaders(values)
		got, err := codec.mcpHeaderJSON(headers)
		want, wantErr := json.Marshal(values)
		if err != nil || wantErr != nil {
			t.Fatalf("encode synthetic header JSON: native=%v Go=%v", err, wantErr)
		}
		if !bytes.Equal(got, want) {
			t.Fatalf("synthetic header JSON differed from Go:\nnative %q\nGo     %q", got, want)
		}
	}
}

func TestMCPHeaderJSONFailsClosed(t *testing.T) {
	failure := errors.New("fixture operation failed")
	headers := NewMCPBridgeHeaders(map[string]string{"X-Test": "fixture-value"})
	codec := SecretCodec{mcpHeaders: func(MCPBridgeHeaders) ([]byte, error) { return nil, failure }}
	if got, err := codec.mcpHeaderJSON(headers); got != nil || !errors.Is(err, failure) {
		t.Fatal("native failure fell back to serializing the header in Go")
	}
	codec.mcpHeaders = func(MCPBridgeHeaders) ([]byte, error) { return []byte("{broken}"), nil }
	if got, err := codec.mcpHeaderJSON(headers); got != nil || err == nil {
		t.Fatal("malformed native output reached the bridge")
	}
}

func checkOAuthDelivery(t *testing.T, codec SecretCodec) {
	t.Helper()
	const access = "fixture/🦀"
	record := SecretRecord{Table: "mcp_credentials", Account: "fixture-owner", Row: "fixture-credential", Revision: 5}
	key := [32]byte{18, 30}
	for _, tc := range []struct{ kind, scheme string }{{"", "Bearer"}, {"bEaReR", "Bearer"}, {"DPoP", "DPoP"}} {
		state := fmt.Sprintf(`{"generation":3,"status":"connected","renewer":"fixture-node","headers":{"X-Old":"fixture-old"},"token":{"access_token":%q,"refresh_token":"fixture-refresh","token_type":%q,"issued_at":"2026-12-14T11:00:00Z","expiry":"2026-12-14T12:00:00Z"}}`, access, tc.kind)
		payload := fmt.Sprintf(`{"client":{"client_secret":"fixture-client-secret"},"state":%s}`, state)
		sealed, err := (SecretCodec{}).Seal(record, &key, []byte(payload))
		if err != nil {
			t.Fatal(err)
		}
		view, err := codec.SealedOAuthDelivery(record, &key, sealed, 3)
		if err != nil || view.Generation != 3 || view.Status != "connected" || view.Renewer != "fixture-node" || view.Token == nil || view.Token.Expiry.Sub(view.Token.IssuedAt).Hours() != 1 {
			t.Fatalf("delivery lost public token metadata for %q: %v", tc.kind, err)
		}
		wire, err := json.Marshal(view.Headers)
		want := fmt.Sprintf(`{"Authorization":%q}`, tc.scheme+" "+access)
		if err != nil || !bytes.Equal(wire, []byte(want)) || oauthDeliveryAuthorization(view) != tc.scheme+" "+access {
			t.Fatalf("delivery changed authorization wire for %q: %v", tc.kind, err)
		}
		if _, err := codec.SealedOAuthDelivery(record, &key, sealed, 4); err == nil {
			t.Fatal("delivery accepted another generation")
		}
		wrong := record
		wrong.Account = "other-fixture-owner"
		if _, err := codec.SealedOAuthDelivery(wrong, &key, sealed, 3); err == nil {
			t.Fatal("delivery accepted another owner")
		}
	}
	view, err := codec.parseOAuthDelivery([]byte(`{"status":"needs_login","generation":3,"token":null}`))
	if err != nil || view.Token != nil || !view.Headers.IsZero() {
		t.Fatal("signed-out delivery included authorization", err)
	}
}

func checkSealedOAuthReaderCompatibility(t *testing.T, codec SecretCodec) {
	t.Helper()
	key := [32]byte{18, 30}
	record := SecretRecord{Table: "mcp_credentials", Account: "fixture-owner", Row: "fixture-credential", Revision: 5}
	for _, tc := range []struct {
		name, payload, wantHeader string
		generation                int64
		valid                     bool
	}{
		{"last state wins", `{"client":false,"state":true,"STATE":{"generation":3,"token":{"access_token":"fixture-current","refresh_token":["ignored"]}}}`, "Bearer fixture-current", 3, true},
		{"state objects are not merged", `{"state":{"generation":3,"token":{"access_token":"fixture-previous"}},"state":{"generation":3}}`, "", 3, true},
		{"null state at zero", `{"state":{"generation":3,"token":{"access_token":"fixture-previous"}},"state":null}`, "", 0, true},
		{"invalid final state", `{"state":{"generation":3,"token":{"access_token":"fixture-previous"}},"state":false}`, "", 3, false},
		{"invalid access token", `{"state":{"generation":3,"token":{"access_token":false}}}`, "", 3, false},
		{"missing state", `{"client":null}`, "", 0, false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			sealed, err := (SecretCodec{}).Seal(record, &key, []byte(tc.payload))
			if err != nil {
				t.Fatal(err)
			}
			view, err := codec.SealedOAuthDelivery(record, &key, sealed, tc.generation)
			if (err == nil) != tc.valid || oauthDeliveryAuthorization(view) != tc.wantHeader {
				t.Fatalf("sealed reader changed its projection: %v", err)
			}
		})
	}
}
