package native

import (
	"bytes"
	"encoding/json"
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
