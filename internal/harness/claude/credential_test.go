package claude

import (
	"encoding/json"
	"github.com/olegpustovit/agentpack/internal/native"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"runtime"
	"testing"
	"time"
)

func TestAuthStatusFallsBackToSyncedCredential(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("requires /bin/sh")
	}
	cli := filepath.Join(t.TempDir(), "claude")
	if err := os.WriteFile(cli, []byte("#!/bin/sh\ncase \x22$TEST_CLAUDE_AUTH\x22 in\n  native|synced) echo '{\x22loggedIn\x22:true}' ;;\n  *) echo '{\x22loggedIn\x22:false}'; exit 1 ;;\nesac\n"), 0o700); err != nil {
		t.Fatal(err)
	}
	fallback := append(os.Environ(), "TEST_CLAUDE_AUTH=synced")
	t.Setenv("TEST_CLAUDE_AUTH", "native")
	if status, env, err := authStatusWithFallback(t.Context(), cli, fallback, nativePlan); err != nil || !*status.LoggedIn || env != nil {
		t.Fatalf("working native login must win: %v", err)
	}
	t.Setenv("TEST_CLAUDE_AUTH", "expired")
	if status, env, err := authStatusWithFallback(t.Context(), cli, fallback, nativePlan); err != nil || !*status.LoggedIn || env == nil {
		t.Fatalf("expired native login must use the working fallback: %v", err)
	}
	if status, env, err := authStatusWithFallback(t.Context(), cli, os.Environ(), nativePlan); err != nil || *status.LoggedIn || env != nil {
		t.Fatalf("an expired fallback must still report signed out: %v", err)
	}
}

func TestRefreshCredentialRenewsAnHourAhead(t *testing.T) {
	var grant map[string]string
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		_ = json.NewDecoder(r.Body).Decode(&grant)
		_, _ = w.Write([]byte(`{"access_token":"new-access","refresh_token":"new-refresh","expires_in":28800,"scope":"user:inference user:profile"}`))
	}))
	defer server.Close()
	tokenURL = server.URL
	file := func(expires time.Time) []byte {
		data, _ := json.Marshal(map[string]any{"mcpOAuth": map[string]any{"x": "kept"}, "claudeAiOauth": map[string]any{"accessToken": "old", "refreshToken": "old-refresh", "expiresAt": expires.UnixMilli(), "scopes": []string{"user:inference"}, "subscriptionType": "max"}})
		return data
	}
	if renewed, err := RefreshCredential(t.Context(), file(time.Now().Add(2*time.Hour)), 0); renewed != nil || err != nil || grant != nil {
		t.Fatalf("renewed early: %s %v", renewed, err)
	}
	renewed, err := RefreshCredential(t.Context(), file(time.Now().Add(30*time.Minute)), 0)
	if err != nil {
		t.Fatal(err)
	}
	if grant["grant_type"] != "refresh_token" || grant["refresh_token"] != "old-refresh" || grant["client_id"] != oauthClientID || grant["scope"] != "user:inference" {
		t.Fatalf("grant: %v", grant)
	}
	var got struct {
		MCP   map[string]string `json:"mcpOAuth"`
		OAuth struct {
			AccessToken, RefreshToken, SubscriptionType string
			ExpiresAt                                   int64
			Scopes                                      []string
		} `json:"claudeAiOauth"`
	}
	if err := json.Unmarshal(renewed, &got); err != nil {
		t.Fatal(err)
	}
	if got.MCP["x"] != "kept" || got.OAuth.AccessToken != "new-access" || got.OAuth.RefreshToken != "new-refresh" || got.OAuth.SubscriptionType != "max" || len(got.OAuth.Scopes) != 2 || time.Until(time.UnixMilli(got.OAuth.ExpiresAt)) < 7*time.Hour {
		t.Fatalf("renewed file: %s", renewed)
	}
}

func TestCredentialValidityAndFreshness(t *testing.T) {
	for data, want := range map[string]struct {
		valid bool
		fresh time.Time
	}{
		`{"claudeAiOauth":{"accessToken":"a","expiresAt":1000}}`: {true, time.UnixMilli(1000)}, // expired, still renewable
		`{"claudeAiOauth":{"accessToken":"a"}}`:                  {true, time.Time{}},
		`{"claudeAiOauth":{"accessToken":""}}`:                   {false, time.Time{}},
		`{"mcpOAuth":{}}`:                                        {false, time.Time{}},
		`{}`:                                                     {false, time.Time{}},
		`not json`:                                               {false, time.Time{}},
	} {
		if got := ValidCredential([]byte(data)); got != want.valid {
			t.Errorf("valid(%s) = %t", data, got)
		}
		if got := Freshness([]byte(data)); !got.Equal(want.fresh) {
			t.Errorf("freshness(%s) = %v", data, got)
		}
	}
}

func TestStaleSyncedKeychainEntryIsCleared(t *testing.T) {
	if got := keychainService("/Users/snowbear/.claude/."); got != "Claude Code-credentials-4996049f" {
		t.Fatalf("service = %s", got)
	}
	// Attribute output of security find-generic-password on macOS 26 (secret not requested).
	out := []byte("keychain: \"/Users/x/Library/Keychains/login.keychain-db\"\n    \"mdat\"<timedate>=0x32303236313230383031303831345A00  \"20261208010814Z\\000\"\n")
	modified, ok := (native.SecretCodec{}).KeychainModified(out)
	if !ok || !modified.Equal(time.Date(2026, 12, 8, 1, 8, 14, 0, time.UTC)) {
		t.Fatalf("modified = %v %t", modified, ok)
	}
	if _, ok := (native.SecretCodec{}).KeychainModified([]byte("no item")); ok {
		t.Fatal("parsed a missing date")
	}
	oldModified, oldDelete := keychainItemModified, deleteKeychainItem
	t.Cleanup(func() { keychainItemModified, deleteKeychainItem = oldModified, oldDelete })
	var deleted []string
	deleteKeychainItem = func(service string) error { deleted = append(deleted, service); return nil }
	file := modified.Add(8*time.Second + 500*time.Millisecond)
	keychainItemModified = func(string) (time.Time, bool) { return modified, true }
	root := t.TempDir() // a fixture home in the temporary directory beside a real-looking user home
	for _, key := range []string{"TMPDIR", "TMP", "TEMP"} {
		t.Setenv(key, filepath.Join(root, "tmp"))
	}
	t.Setenv("HOME", filepath.Join(root, "user"))
	t.Setenv("USERPROFILE", filepath.Join(root, "user"))
	t.Setenv("AGENTPACK_HOME", filepath.Join(root, "tmp", "agentpack"))
	clearStaleSyncedKeychain("/Users/snowbear/.claude/.", file)
	if len(deleted) != 0 {
		t.Fatalf("a temporary home deleted %v", deleted)
	}
	t.Setenv("AGENTPACK_HOME", "") // the default home, as a real gateway runs
	for _, c := range []struct {
		entry  time.Time
		exists bool
		clear  bool
	}{
		{modified, true, true},                    // written before the file was renewed: hides it
		{file.Truncate(time.Second), true, false}, // same second: keep
		{file.Add(time.Minute), true, false},      // Claude renewed after the sync: keep
		{time.Time{}, false, false},               // no entry: nothing to do
	} {
		deleted = nil
		keychainItemModified = func(string) (time.Time, bool) { return c.entry, c.exists }
		clearStaleSyncedKeychain("/Users/snowbear/.claude/.", file)
		if (len(deleted) == 1) != c.clear {
			t.Errorf("entry %v exists=%t: deleted %v", c.entry, c.exists, deleted)
		}
	}
}
