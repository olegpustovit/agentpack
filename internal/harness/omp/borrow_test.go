package omp

import (
	"context"
	"database/sql"
	"encoding/base64"
	"encoding/json"
	"path/filepath"
	"testing"
	"time"

	base "github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/harness/codex"
	"github.com/olegpustovit/agentpack/internal/harness/grok"
)

// ompSchema is the part of OMP 18.20's agent.db that Borrow touches, triggers included.
const ompSchema = `
CREATE TABLE auth_credentials (id INTEGER PRIMARY KEY AUTOINCREMENT, provider TEXT NOT NULL, credential_type TEXT NOT NULL, data TEXT NOT NULL, disabled_cause TEXT DEFAULT NULL, identity_key TEXT DEFAULT NULL, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
CREATE TABLE auth_change_revision (id INTEGER PRIMARY KEY CHECK (id = 1), revision INTEGER NOT NULL);
INSERT INTO auth_change_revision VALUES (1, 0);
CREATE TRIGGER rev_insert AFTER INSERT ON auth_credentials BEGIN UPDATE auth_change_revision SET revision = revision + 1 WHERE id = 1; END;
CREATE TRIGGER rev_update AFTER UPDATE ON auth_credentials BEGIN UPDATE auth_change_revision SET revision = revision + 1 WHERE id = 1; END;
INSERT INTO auth_credentials (provider, credential_type, data, created_at, updated_at) VALUES ('anthropic', 'oauth', '{"access":"a","refresh":"r","expires":1}', 0, 0);
`

func TestSignedInDB(t *testing.T) {
	path := filepath.Join(t.TempDir(), "agent.db")
	db, err := sql.Open("sqlite3", "file:"+path)
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	if _, err := db.Exec(ompSchema); err != nil {
		t.Fatal(err)
	}
	now := time.Now()
	for _, tt := range []struct {
		sql  string
		want bool
	}{
		{"UPDATE auth_credentials SET data='bad'", false},
		{`UPDATE auth_credentials SET data='{"access":"a","expires":1}'`, false},
		{`UPDATE auth_credentials SET data='{"access":"a","refresh":"r","expires":1}'`, true},
		{"UPDATE auth_credentials SET disabled_cause='revoked'", false},
	} {
		if _, err := db.Exec(tt.sql); err != nil {
			t.Fatal(err)
		}
		if got := signedInDB(t.Context(), path, now); got != tt.want {
			t.Errorf("after %q: signed in %v, want %v", tt.sql, got, tt.want)
		}
	}
}

func TestBorrowWritesCodexAndGrokOnce(t *testing.T) {
	now := time.Unix(1_800_000_000, 0)
	path := filepath.Join(t.TempDir(), "agent.db")
	db, err := sql.Open("sqlite3", "file:"+path)
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	if _, err := db.Exec(ompSchema); err != nil {
		t.Fatal(err)
	}
	// OMP's own xAI sign-in still works; its expired ChatGPT one is replaced (revision 3 -> 4, once).
	if _, err := db.Exec(`INSERT INTO auth_credentials (provider, credential_type, data, created_at, updated_at) VALUES
		('openai-codex', 'oauth', '{"access":"old","refresh":"own","expires":1}', 0, 0),
		('xai-oauth', 'oauth', ?, 0, 0)`, `{"access":"mine","refresh":"own","expires":`+jsonInt(now.Add(time.Hour).UnixMilli())+`}`); err != nil {
		t.Fatal(err)
	}
	claims, _ := json.Marshal(map[string]any{"exp": now.Add(time.Hour).Unix(), "https://api.openai.com/profile": map[string]string{"email": "A@b.c"}})
	access := "h." + base64.RawURLEncoding.EncodeToString(claims) + ".s"
	codex, _ := json.Marshal(map[string]any{"tokens": map[string]string{"access_token": access, "refresh_token": "secret", "account_id": "acct"}})
	grok := []byte(`{"https://auth.x.ai::c":{"key":"xk","refresh_token":"secret","expires_at":"2027-01-15T08:00:00Z"}}`)
	from := lend(t, codex, grok)

	for i, want := range []bool{true, false} {
		wrote, err := borrowInto(context.Background(), path, from, now)
		if err != nil || wrote != want {
			t.Fatalf("round %d: wrote=%v err=%v, want %v", i, wrote, err, want)
		}
	}
	var codexData, xaiData string
	var revision, count int
	db.QueryRow("SELECT data FROM auth_credentials WHERE provider='openai-codex'").Scan(&codexData)
	db.QueryRow("SELECT data FROM auth_credentials WHERE provider='xai-oauth'").Scan(&xaiData)
	db.QueryRow("SELECT revision FROM auth_change_revision").Scan(&revision)
	db.QueryRow("SELECT count(*) FROM auth_credentials").Scan(&count)
	wantCodex := `{"access":"` + access + `","refresh":"","expires":` + jsonInt(now.Add(time.Hour).Unix()*1000) + `,"accountId":"acct","orgId":"acct","email":"a@b.c"}`
	if codexData != wantCodex || xaiData[:16] != `{"access":"mine"` || revision != 4 || count != 3 {
		t.Fatalf("codex=%s xai=%s revision=%d count=%d", codexData, xaiData, revision, count)
	}

	// Once OMP's xAI sign-in expires, Grok's token replaces it.
	if wrote, err := borrowInto(context.Background(), path, from, now.Add(2*time.Hour)); err != nil || !wrote {
		t.Fatalf("expired: wrote=%v err=%v", wrote, err)
	}
	db.QueryRow("SELECT data FROM auth_credentials WHERE provider='xai-oauth'").Scan(&xaiData)
	if xaiData != `{"access":"xk","refresh":"","expires":`+jsonInt(time.Date(2027, 1, 15, 8, 0, 0, 0, time.UTC).UnixMilli())+`}` {
		t.Fatalf("xai=%s", xaiData)
	}
}

func jsonInt(n int64) string {
	b, _ := json.Marshal(n)
	return string(b)
}

// lend is what the gateway hands Borrow: the tokens Codex's and Grok's files lend.
func lend(t *testing.T, codexFile, grokFile []byte) map[string]base.BorrowedToken {
	tokens := map[string]base.BorrowedToken{}
	for _, lent := range []struct {
		lend func([]byte) (string, base.BorrowedToken, bool)
		file []byte
	}{{codex.Lend, codexFile}, {grok.Lend, grokFile}} {
		provider, token, ok := lent.lend(lent.file)
		if !ok {
			t.Fatalf("not lent: %s", lent.file)
		}
		tokens[provider] = token
	}
	return tokens
}
