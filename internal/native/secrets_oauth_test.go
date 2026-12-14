package native

import (
	"fmt"
	"net/http"
	"net/http/httptest"
	"sync/atomic"
	"testing"
)

func TestGoSealedOAuthRevocation(t *testing.T) {
	checkSealedOAuthRevocation(t, SecretCodec{}, SecretCodec{})
}

func checkSealedOAuthRevocation(t *testing.T, writer, rollback SecretCodec) {
	t.Helper()
	var requests atomic.Int32
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/revoke" {
			t.Error("provider followed a redirect with the revocation request")
			return
		}
		requests.Add(1)
		if err := r.ParseForm(); err != nil || r.Method != http.MethodPost || r.Form.Get("token") != "fake-access-only" ||
			r.Form.Get("token_type_hint") != "access_token" || r.Form.Get("client_id") != "fake-public-client" {
			t.Error("unexpected access token revocation request")
		}
		http.Redirect(w, r, "/other-endpoint", http.StatusTemporaryRedirect)
	}))
	defer server.Close()
	key := [32]byte{24, 71}
	record := SecretRecord{Table: "mcp_credentials", Account: "fixture`example.test", Row: "fixture", Revision: 4}
	payload := []byte(fmt.Sprintf(`{"client":{"client_id":"fake-public-client","revocation_url":%q},"state":{"generation":3,"token":{"access_token":"fake-access-only"}}}`, server.URL+"/revoke"))
	envelope, err := writer.Seal(record, &key, payload)
	if err != nil {
		t.Fatal(err)
	}
	for _, codec := range []SecretCodec{writer, rollback} {
		if op, err := codec.PrepareSealedOAuthRevocation(record, &key, envelope, 4); err == nil || op != nil {
			t.Fatal("an unauthenticated generation was accepted")
		}
		wrongRow := record
		wrongRow.Row = "another-row"
		if op, err := codec.PrepareSealedOAuthRevocation(wrongRow, &key, envelope, 3); err == nil || op != nil {
			t.Fatal("an envelope was accepted for another credential")
		}
		op, err := codec.PrepareSealedOAuthRevocation(record, &key, envelope, 3)
		if err != nil || op == nil {
			t.Fatalf("prepare OAuth revocation: %v", err)
		}
		if err := op(t.Context(), server.Client()); err == nil || err.Error() != "token revocation answered HTTP 307" {
			t.Fatalf("unexpected provider outcome: %v", err)
		}
	}
	if requests.Load() != 2 {
		t.Fatalf("received %d provider calls, want 2", requests.Load())
	}
}
