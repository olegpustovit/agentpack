package native

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"reflect"
	"strings"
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
	checkSealedOAuthProjection(t, SecretCodec{})
	checkSealedStaticMCPProjection(t, SecretCodec{})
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
		{"surrogate escaped access", `{"state":{"generation":3,"token":{"access_token":"fixture-\ud83e\udd80"}}}`, "Bearer fixture-🦀", 3, true},
		{"oversized authenticated record", `{"client":"` + strings.Repeat("a", 64*1024) + `","state":{"generation":3,"token":{"access_token":"fixture-large"}}}`, "Bearer fixture-large", 3, true},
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

func checkSealedOAuthProjection(t *testing.T, codec SecretCodec) {
	t.Helper()
	goCodec := SecretCodec{}
	key := [32]byte{18, 30}
	record := SecretRecord{Table: "mcp_credentials", Account: "fixture-owner", Row: "fixture-credential", Revision: 5}
	direct := codec
	if direct.oauthDelivery != nil {
		direct.callRecord = func(uint32, []byte, []byte, []byte, []byte, func([]byte) error) error {
			t.Error("sealed native OAuth unexpectedly opened the full record")
			return errors.New("unexpected fallback")
		}
		direct.oauthAuthorization = func(string, string) (string, error) {
			t.Error("sealed native OAuth sent token fields back to Go")
			return "", errors.New("unexpected operation")
		}
	}
	for _, fixture := range []struct{ name, payload, wantHeader string }{
		{"login", `{"client":{"client_secret":"never-deliver","scopes":["fixture"]},"state":{"generation":3,"status":"connected","renewer":"fixture-node","token":{"access_token":"fake-\u0026🦀","token_type":"bE\u0041RER","refresh_token":"never-deliver","issued_at":"2026-12-14T11:00:00Z","expiry":"2026-12-14T12:00:00Z"}}}`, "Bearer fake-&🦀"},
		{"rotated", `{"client":null,"state":{"env":{"STATIC":"fixture-env"},"generation":3,"headers":{"X-Override":"never-deliver"},"renewer":"fixture-peer","status":"connected","token":{"access_token":"fake-rotated","token_type":"DPoP","issued_at":null}}}`, "DPoP fake-rotated"},
		{"signed out", `{"state":{"generation":3,"headers":{"X-Fallback":"fixture-header"},"env":{},"token":null,"status":"needs_login"}}`, ""},
		{"token with empty access", `{"state":{"generation":3,"token":{"access_token":null}}}`, "Bearer "},
		{"invalid overridden headers", `{"state":{"generation":3,"headers":{"X-Invalid":false},"token":{"access_token":"fixture"}}}`, ""},
		{"invalid time", `{"state":{"generation":3,"token":{"access_token":"fixture","expiry":"invalid"}}}`, ""},
		{"invalid generation", `{"state":{"generation":3e0}}`, ""},
	} {
		t.Run(fixture.name, func(t *testing.T) {
			sealed, err := goCodec.Seal(record, &key, []byte(fixture.payload))
			if err != nil {
				t.Fatal(err)
			}
			want, wantErr := goCodec.SealedOAuthDelivery(record, &key, sealed, 3)
			got, gotErr := direct.SealedOAuthDelivery(record, &key, sealed, 3)
			if fmt.Sprint(wantErr) != fmt.Sprint(gotErr) || !reflect.DeepEqual(got, want) || oauthDeliveryAuthorization(got) != fixture.wantHeader {
				t.Fatalf("Rust and Go projection differed on the fixture: %v", gotErr)
			}
		})
	}
	sealed, err := goCodec.Seal(record, &key, []byte(`{"state":{"generation":3,"token":{"access_token":"fixture"}}}`))
	if err != nil {
		t.Fatal(err)
	}
	if got, err := direct.SealedOAuthDelivery(record, &key, sealed, 4); !errors.Is(err, errSealedOAuthDelivery) || !reflect.DeepEqual(got, OAuthDelivery{}) {
		t.Fatal("generation mismatch returned delivery or changed its error", err)
	}
	for _, changed := range []SecretRecord{
		{Table: "other-table", Account: record.Account, Row: record.Row, Revision: record.Revision},
		{Table: record.Table, Account: "other-account", Row: record.Row, Revision: record.Revision},
		{Table: record.Table, Account: record.Account, Row: "other-row", Revision: record.Revision},
		{Table: record.Table, Account: record.Account, Row: record.Row, Revision: record.Revision + 1},
	} {
		if got, err := direct.SealedOAuthDelivery(changed, &key, sealed, 3); err == nil || !reflect.DeepEqual(got, OAuthDelivery{}) {
			t.Fatal("AAD mismatch returned OAuth delivery")
		}
	}
	sealed[len(sealed)-1] ^= 1
	if got, err := direct.SealedOAuthDelivery(record, &key, sealed, 3); err == nil || !reflect.DeepEqual(got, OAuthDelivery{}) {
		t.Fatal("tampering returned OAuth delivery")
	}
}

func checkSealedStaticMCPProjection(t *testing.T, codec SecretCodec) {
	t.Helper()
	goCodec := SecretCodec{}
	key := [32]byte{19, 31}
	record := SecretRecord{Table: "mcp_credentials", Account: "fixture-owner", Row: "fixture-static", Revision: 5}
	direct := codec
	if direct.staticMCPDelivery != nil {
		direct.callRecord = func(uint32, []byte, []byte, []byte, []byte, func([]byte) error) error {
			t.Error("sealed native static MCP unexpectedly opened the full record")
			return errors.New("unexpected fallback")
		}
	}
	for _, fixture := range []struct {
		name, payload string
		generation    int64
	}{
		{"headers", `{"client":{"client_id":"","auth_url":"","token_url":""},"state":{"generation":3,"status":"connected","headers":{"Authorization":"Bearer fake-\u0026🦀","X-Null":null},"updated_at":"2026-12-15T11:00:00Z","updated_by":"node-1"}}`, 3},
		{"env", `{"client":{"client_id":"","auth_url":"","token_url":""},"state":{"generation":3,"status":"connected","env":{"API_KEY":"fixture-\"val\"","OTHER":"v2"},"updated_at":"0001-01-01T00:00:00Z"}}`, 3},
		{"empty maps", `{"client":{},"state":{"generation":3,"status":"connected","headers":{},"env":{},"token":null,"renewer":null,"updated_at":null,"updated_by":null}}`, 3},
		{"null maps", `{"client":null,"state":{"generation":3,"status":"connected","headers":null,"env":null}}`, 3},
		{"null state at zero", `{"client":{},"state":null}`, 0},
		{"duplicate inner map key", `{"client":{},"state":{"generation":3,"status":"connected","headers":{"X-Dup":"first","X-Dup":"second"}}}`, 3},
		{"invalid updated_at string", `{"client":{},"state":{"generation":3,"status":"connected","updated_at":"not-a-time"}}`, 3},
	} {
		t.Run(fixture.name, func(t *testing.T) {
			sealed, err := goCodec.Seal(record, &key, []byte(fixture.payload))
			if err != nil {
				t.Fatal(err)
			}
			want, wantErr := goCodec.SealedStaticMCPDelivery(record, &key, sealed, fixture.generation)
			got, gotErr := direct.SealedStaticMCPDelivery(record, &key, sealed, fixture.generation)
			if fmt.Sprint(wantErr) != fmt.Sprint(gotErr) || !reflect.DeepEqual(got, want) {
				t.Fatalf("Rust and Go static projection differed: got=(%+v, %v) want=(%+v, %v)", got, gotErr, want, wantErr)
			}
			if wantErr == nil {
				wantStatus, wantStatusErr := goCodec.SealedMCPStatus(record, &key, sealed, fixture.generation)
				gotStatus, gotStatusErr := direct.SealedMCPStatus(record, &key, sealed, fixture.generation)
				if fmt.Sprint(wantStatusErr) != fmt.Sprint(gotStatusErr) || gotStatus != wantStatus {
					t.Fatalf("Rust and Go status differed: got=(%q, %v) want=(%q, %v)", gotStatus, gotStatusErr, wantStatus, wantStatusErr)
				}
			}
		})
	}
	for _, fixture := range []struct {
		name, payload string
		generation    int64
	}{
		{"surrogate escaped value", `{"client":{},"state":{"generation":3,"status":"connected","env":{"K":"v-\ud83e\udd80"}}}`, 3},
		{"oversized record", `{"client":{},"state":{"generation":3,"status":"connected","env":{"K":"` + strings.Repeat("a", 64*1024) + `"}}}`, 3},
		{"non-empty client", `{"client":{"client_id":"cid","auth_url":"https://a","token_url":"https://t"},"state":{"generation":3,"status":"connected"}}`, 3},
		{"token present", `{"client":{},"state":{"generation":3,"status":"connected","token":{"access_token":"tok"}}}`, 3},
		{"case folded state", `{"STATE":{"generation":3,"status":"connected","env":{"K":"V"}}}`, 3},
		{"non-string updated_at", `{"client":{},"state":{"generation":3,"status":"connected","updated_at":123}}`, 3},
		{"invalid generation float", `{"client":{},"state":{"generation":3e0}}`, 3},
	} {
		t.Run("compat "+fixture.name, func(t *testing.T) {
			sealed, err := goCodec.Seal(record, &key, []byte(fixture.payload))
			if err != nil {
				t.Fatal(err)
			}
			want, wantErr := goCodec.SealedStaticMCPDelivery(record, &key, sealed, fixture.generation)
			got, gotErr := codec.SealedStaticMCPDelivery(record, &key, sealed, fixture.generation)
			if fmt.Sprint(wantErr) != fmt.Sprint(gotErr) || !reflect.DeepEqual(got, want) {
				t.Fatalf("Rust and Go static compat differed: got=(%+v, %v) want=(%+v, %v)", got, gotErr, want, wantErr)
			}
		})
	}
	sealed, err := goCodec.Seal(record, &key, []byte(`{"client":{},"state":{"generation":3,"status":"connected","env":{"K":"V"}}}`))
	if err != nil {
		t.Fatal(err)
	}
	if got, err := direct.SealedStaticMCPDelivery(record, &key, sealed, 4); !errors.Is(err, errSealedStaticMCPGeneration) || !reflect.DeepEqual(got, StaticMCPDelivery{}) {
		t.Fatalf("generation mismatch returned delivery or wrong error: got=%+v err=%v", got, err)
	}
	for _, changed := range []SecretRecord{
		{Table: "other-table", Account: record.Account, Row: record.Row, Revision: record.Revision},
		{Table: record.Table, Account: "other-account", Row: record.Row, Revision: record.Revision},
		{Table: record.Table, Account: record.Account, Row: "other-row", Revision: record.Revision},
		{Table: record.Table, Account: record.Account, Row: record.Row, Revision: record.Revision + 1},
	} {
		if got, err := direct.SealedStaticMCPDelivery(changed, &key, sealed, 3); err == nil || !reflect.DeepEqual(got, StaticMCPDelivery{}) {
			t.Fatal("AAD mismatch returned static MCP delivery")
		}
	}
	sealed[len(sealed)-1] ^= 1
	if got, err := direct.SealedStaticMCPDelivery(record, &key, sealed, 3); err == nil || !reflect.DeepEqual(got, StaticMCPDelivery{}) {
		t.Fatal("tampering returned static MCP delivery")
	}
}
