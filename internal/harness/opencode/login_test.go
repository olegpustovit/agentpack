package opencode

import (
	"context"
	"encoding/base64"
	"encoding/json"
	"os"
	"path/filepath"
	"runtime"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/harness/codex"
	"github.com/olegpustovit/agentpack/internal/harness/grok"
	"github.com/olegpustovit/agentpack/internal/native"
)

func TestBorrowCopiesAccessTokensAndKeepsOwnSignIns(t *testing.T) {
	t.Setenv("XDG_DATA_HOME", t.TempDir())
	path := CredentialFile()
	expiry := time.Now().Add(time.Hour).Unix()
	jwt := "h." + base64.RawURLEncoding.EncodeToString([]byte(`{"exp":`+jsonInt(expiry)+`}`)) + ".s"
	from := lend(t, []byte(`{"tokens":{"access_token":"`+jwt+`","account_id":"acct","refresh_token":"codex-refresh"}}`),
		[]byte(`{"https://auth.x.ai::id":{"key":"grok-access","refresh_token":"grok-refresh","expires_at":"2099-01-01T00:00:00Z"}}`))
	write := func(content string) {
		_ = os.MkdirAll(filepath.Dir(path), 0o700)
		if err := os.WriteFile(path, []byte(content), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	read := func() map[string]map[string]any {
		var stored map[string]map[string]any
		data, _ := os.ReadFile(path)
		if err := json.Unmarshal(data, &stored); err != nil {
			t.Fatal(err)
		}
		return stored
	}

	// Expired own OpenAI sign-in is replaced, a working own xAI sign-in and other providers are kept.
	write(`{"anthropic":{"type":"api","key":"k"},
		"openai":{"type":"oauth","refresh":"old","access":"old","expires":1},
		"xai":{"type":"oauth","refresh":"mine","access":"mine","expires":` + jsonInt(time.Now().Add(time.Hour).UnixMilli()) + `}}`)
	if wrote, err := Borrow(context.Background(), from); err != nil || !wrote {
		t.Fatalf("Borrow = %v, %v", wrote, err)
	}
	stored := read()
	if stored["anthropic"]["key"] != "k" || stored["xai"]["access"] != "mine" {
		t.Fatalf("own sign-ins changed: %v", stored)
	}
	openai := stored["openai"]
	if openai["access"] != jwt || openai["refresh"] != "" || openai["accountId"] != "acct" || int64(openai["expires"].(float64)) != expiry*1000 {
		t.Fatalf("openai = %v", openai)
	}
	if info, err := os.Stat(path); err != nil || runtime.GOOS != "windows" && info.Mode().Perm() != 0o600 {
		t.Fatalf("stat credential file = %v, %v", info, err)
	}

	// Unchanged sources write nothing.
	if wrote, err := Borrow(context.Background(), from); err != nil || wrote {
		t.Fatalf("second Borrow = %v, %v", wrote, err)
	}

	// A borrowed entry (empty refresh) follows the source; a missing one is added.
	write(`{"openai":{"type":"oauth","refresh":"","access":"stale","expires":` + jsonInt(time.Now().Add(time.Hour).UnixMilli()) + `}}`)
	if wrote, err := Borrow(context.Background(), from); err != nil || !wrote {
		t.Fatalf("Borrow = %v, %v", wrote, err)
	}
	if stored := read(); stored["openai"]["access"] != jwt || stored["xai"]["access"] != "grok-access" || stored["xai"]["refresh"] != "" {
		t.Fatalf("stored = %v", stored)
	}
}

func jsonInt(n int64) string { data, _ := json.Marshal(n); return string(data) }

// lend exercises the same Secrets entry point as the gateway with local fixtures.
func lend(t *testing.T, codexFile, grokFile []byte) native.AgentCredentialLoans {
	t.Helper()
	var loans native.AgentCredentialLoans
	for _, lent := range []struct {
		lend  func([]byte) (string, native.BorrowedAgentToken, bool)
		valid func([]byte) bool
		file  []byte
	}{{codex.Lend, codex.ValidCredential, codexFile}, {grok.Lend, grok.ValidCredential, grokFile}} {
		path := filepath.Join(t.TempDir(), "auth.json")
		if err := os.WriteFile(path, lent.file, 0o600); err != nil {
			t.Fatal(err)
		}
		if !loans.AddLocal(path, lent.valid, lent.lend) {
			t.Fatal("fixture did not lend a grant")
		}
	}
	return loans
}
