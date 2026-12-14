package native

import (
	"bytes"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync/atomic"
	"testing"
)

func TestGoSealedOAuthRefresh(t *testing.T) {
	checkSealedOAuthRefresh(t, SecretCodec{}, SecretCodec{})
}

func checkSealedOAuthRefresh(t *testing.T, writer, reader SecretCodec) {
	t.Helper()
	const refresh = "fake-existing-refresh"
	const access = "fake-new-access"
	const clientSecret = "fake-provider-client-secret"
	var attempts atomic.Int32
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		attempts.Add(1)
		if err := r.ParseForm(); err != nil || r.Form.Get("grant_type") != "refresh_token" || r.Form.Get("refresh_token") != refresh || r.Form.Get("client_id") != "fake-client" || r.Form.Get("client_secret") != clientSecret {
			t.Error("fake token endpoint received the wrong OAuth grant")
		}
		w.Header().Set("Content-Type", "application/json")
		fmt.Fprintf(w, `{"access_token":%q,"token_type":"Bearer","expires_in":3600}`, access)
	}))
	defer server.Close()
	key := [32]byte{18, 59}
	record := SecretRecord{Table: "mcp_credentials", Account: "fixture@example.test", Row: "fixture", Revision: 5}
	payload := []byte(fmt.Sprintf(`{"client":{"client_id":"fake-client","client_secret":%q,"token_url":%q,"auth_style":1,"future":"keep-client"},"state":{"generation":3,"status":"connected","renewer":"old-node","token":{"refresh_token":%q},"future":"keep-state"}}`, clientSecret, server.URL, refresh))
	sealed, err := writer.Seal(record, &key, payload)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := writer.PrepareSealedOAuthRefresh(record, &key, sealed, 4); err == nil {
		t.Fatal("mismatched generation passed the authenticated snapshot read")
	}
	snapshot, err := writer.PrepareSealedOAuthRefresh(record, &key, sealed, 3)
	if err != nil || snapshot.Renewer != "old-node" {
		t.Fatalf("read refresh schedule: %v", err)
	}
	for _, secret := range []string{refresh, clientSecret} {
		if strings.Contains(fmt.Sprintf("%+v", snapshot), secret) {
			t.Fatal("snapshot exposed provider credentials")
		}
	}
	rotate, err := snapshot.PrepareRotation("new-node", "connected")
	if err != nil || attempts.Load() != 0 {
		t.Fatalf("preparing the operation reached the provider: %v", err)
	}
	sealed, expiry, err := rotate(t.Context(), server.Client())
	if err != nil || expiry.IsZero() || attempts.Load() != 1 {
		t.Fatalf("opaque rotation did not return sealed state: %v", err)
	}
	for _, secret := range []string{access, refresh, clientSecret} {
		if bytes.Contains(sealed, []byte(secret)) {
			t.Fatal("sealed result exposed provider credentials")
		}
	}
	record.Revision++
	view, err := reader.SealedOAuthDelivery(record, &key, sealed, 4)
	if err != nil || view.Renewer != "new-node" || view.Token == nil || view.Token.Access != access || !expiry.Equal(view.Token.Expiry) {
		t.Fatalf("bridge read after rotation: %v", err)
	}
	projection, err := json.Marshal(view)
	if err != nil {
		t.Fatal(err)
	}
	for _, secret := range []string{refresh, clientSecret} {
		if bytes.Contains(projection, []byte(secret)) {
			t.Fatal("bridge projection exposed provider credentials")
		}
	}
	body, err := reader.Open(record, &key, sealed)
	if err != nil || !bytes.Contains(body, []byte(refresh)) || !bytes.Contains(body, []byte("keep-client")) || !bytes.Contains(body, []byte("keep-state")) {
		t.Fatalf("rotation lost the old refresh token or untouched fields: %v", err)
	}
}
