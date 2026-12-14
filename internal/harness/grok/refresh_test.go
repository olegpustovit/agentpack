package grok

import (
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"testing"
	"time"

	base "github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/paths"
)

func TestRefreshCredentialRenewsThroughOIDC(t *testing.T) {
	var form map[string]string
	status := http.StatusOK
	var server *httptest.Server
	server = httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/.well-known/openid-configuration" {
			_ = json.NewEncoder(w).Encode(map[string]string{"token_endpoint": server.URL + "/token"})
			return
		}
		_ = r.ParseForm()
		form = map[string]string{"grant_type": r.PostForm.Get("grant_type"), "refresh_token": r.PostForm.Get("refresh_token"), "client_id": r.PostForm.Get("client_id")}
		w.Header().Set("Content-Type", "application/json")
		w.WriteHeader(status)
		_, _ = w.Write([]byte(`{"access_token":"new-key","refresh_token":"new-refresh","token_type":"Bearer","expires_in":21600}`))
	}))
	defer server.Close()
	file := func(expires time.Time) []byte {
		data, _ := json.Marshal(map[string]any{server.URL + "::user": map[string]any{"key": "old-key", "refresh_token": "old-refresh", "expires_at": expires.UTC().Format(time.RFC3339Nano), "oidc_issuer": server.URL, "oidc_client_id": "client", "email": "kept"}})
		return data
	}
	if renewed, err := RefreshCredential(t.Context(), file(time.Now().Add(2*time.Hour)), 0); renewed != nil || err != nil || form != nil {
		t.Fatalf("renewed early: %s %v", renewed, err)
	}
	stale := file(time.Now().Add(30 * time.Minute))
	if !ValidCredential(stale) || Freshness(stale).IsZero() || !ValidCredential([]byte(`{"x::y":{"key":"k"}}`)) || ValidCredential([]byte(`{"x::y":{"key":"k","expires_at":"2026-01-01T00:00:00Z"}}`)) {
		t.Fatal("validity or freshness")
	}
	renewed, err := RefreshCredential(t.Context(), stale, 0)
	if err != nil {
		t.Fatal(err)
	}
	if form["grant_type"] != "refresh_token" || form["refresh_token"] != "old-refresh" || form["client_id"] != "client" {
		t.Fatalf("grant: %v", form)
	}
	entry := signIns(renewed)[server.URL+"::user"]
	if entry["key"] != "new-key" || entry["refresh_token"] != "new-refresh" || entry["email"] != "kept" || time.Until(Freshness(renewed)) < 5*time.Hour {
		t.Fatalf("renewed file: %v", entry)
	}
	status = http.StatusBadRequest
	if _, err := RefreshCredential(t.Context(), stale, 0); !errors.As(err, new(base.RefreshRefused)) {
		t.Fatalf("refusal: %v", err)
	}
}

func TestSyncLocalSignInHandsARenewedSignInOnlyToOlderHomes(t *testing.T) {
	t.Setenv("AGENTPACK_HOME", t.TempDir())
	shared, err := sharedCredentialsDir()
	if err != nil {
		t.Fatal(err)
	}
	root, err := paths.UserAgentpackHome()
	if err != nil {
		t.Fatal(err)
	}
	entry := func(expires time.Time) []byte {
		return []byte(`{"https://auth.x.ai::u":{"key":"k","refresh_token":"r","expires_at":"` + expires.UTC().Format(time.RFC3339Nano) + `"}}`)
	}
	renewed := entry(time.Now().Add(6 * time.Hour))
	if err := os.MkdirAll(shared, 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(shared, "auth.json"), renewed, 0o600); err != nil {
		t.Fatal(err)
	}
	older, newer := filepath.Join(root, "projects", "p", homesDir, "default"), filepath.Join(root, "projects", "q", homesDir, "default")
	for dir, data := range map[string][]byte{older: entry(time.Now().Add(time.Hour)), newer: entry(time.Now().Add(7 * time.Hour))} {
		if err := os.MkdirAll(dir, 0o700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(dir, "auth.json"), data, 0o600); err != nil {
			t.Fatal(err)
		}
	}
	if wrote, err := SyncLocalSignIn(t.Context()); err != nil || !wrote {
		t.Fatalf("first round: %v %v", wrote, err)
	}
	if got, _ := os.ReadFile(filepath.Join(older, "auth.json")); string(got) != string(renewed) {
		t.Fatal("an older home kept its spent token")
	}
	if got, _ := os.ReadFile(filepath.Join(newer, "auth.json")); string(got) == string(renewed) {
		t.Fatal("a home with a newer token was overwritten")
	}
	if wrote, err := SyncLocalSignIn(t.Context()); err != nil || wrote {
		t.Fatalf("second round rewrote: %v %v", wrote, err)
	}
}
