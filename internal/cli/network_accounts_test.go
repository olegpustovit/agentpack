package cli

import (
	"context"
	"crypto/sha256"
	"crypto/tls"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/gateway"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/state"
	"github.com/olegpustovit/agentpack/internal/vaultfence"
)

func TestGatewayAccountsOfflineListDisableAndReset(t *testing.T) {
	home := t.TempDir()
	t.Setenv("AGENTPACK_HOME", home)
	store, err := state.Open(home)
	if err != nil {
		t.Fatal(err)
	}
	defer store.Close()
	if _, err := store.DB.Exec("INSERT INTO users(email,role) VALUES ('owner@example.com','owner'),('member@example.com','member')"); err != nil {
		t.Fatal(err)
	}
	hash := sha256.Sum256([]byte("session"))
	if _, err := store.DB.Exec("INSERT INTO auth_sessions(token_hash,email,created_at,expires_at) VALUES (?,'owner@example.com',1,2)", hash[:]); err != nil {
		t.Fatal(err)
	}
	if _, err := store.DB.Exec("INSERT INTO oauth_tokens(secret_hash,kind,email) VALUES ('hash','access','owner@example.com')"); err != nil {
		t.Fatal(err)
	}
	var output strings.Builder
	runner := Runner{Stdout: &output, Stderr: io.Discard, Stdin: strings.NewReader("cancel\n")}
	for _, args := range [][]string{{"gateway", "user", "list"}, {"gateway", "user", "disable", "member@example.com"}} {
		if code, err := runner.Execute(context.Background(), args); err != nil || code != 0 {
			t.Fatalf("args=%v code=%d err=%v", args, code, err)
		}
	}
	if !strings.Contains(output.String(), "owner@example.com\towner") || strings.Contains(output.String(), "password_hash") {
		t.Fatal(output.String())
	}
	var disabled bool
	if err := store.Reader.QueryRow("SELECT disabled FROM users WHERE email='member@example.com'").Scan(&disabled); err != nil || !disabled {
		t.Fatalf("disable did not persist: %v %v", disabled, err)
	}
	if code, err := runner.Execute(context.Background(), []string{"gateway", "reset-owner"}); err == nil || code == 0 {
		t.Fatal("reset without confirmation")
	}
	var count int
	if err := store.Reader.QueryRow("SELECT count(*) FROM users").Scan(&count); err != nil || count != 2 {
		t.Fatalf("cancelled reset changed users: %d %v", count, err)
	}
	runner.Stdin = strings.NewReader("reset\n")
	if code, err := runner.Execute(context.Background(), []string{"gateway", "reset-owner"}); err != nil || code != 0 {
		t.Fatalf("reset: %d %v", code, err)
	}
	for _, table := range []string{"users", "auth_sessions", "oauth_tokens"} {
		if err := store.Reader.QueryRow("SELECT count(*) FROM " + table).Scan(&count); err != nil || count != 0 {
			t.Fatalf("reset retained %s: %d %v", table, count, err)
		}
	}
	for _, args := range [][]string{{"gateway", "passwd", "owner@example.com", "--password=secret"}, {"gateway", "passwd", "owner@example.com", "SENTINEL-PRIVATE-PASSWORD"}, {"gateway", "user", "passwd", "owner@example.com"}, {"gateway", "setup"}, {"gateway", "user", "add"}} {
		if code, err := runner.Execute(context.Background(), args); err == nil || code == 0 {
			t.Fatalf("accepted unsupported account command: %v", args)
		}
	}
	if code, err := runner.Execute(context.Background(), []string{"gateway", "passwd", "owner@example.com"}); err == nil || code == 0 || !strings.Contains(err.Error(), "interactive terminal") {
		t.Fatalf("non-TTY password accepted: %d %v", code, err)
	}
	events, err := obs.Query(context.Background(), home, obs.Filter{Limit: 100})
	if err != nil {
		t.Fatal(err)
	}
	encoded, _ := json.Marshal(events)
	if strings.Contains(string(encoded), "SENTINEL-PRIVATE-PASSWORD") {
		t.Fatal("rejected password argument leaked to diagnostics")
	}
}

func TestGatewayStatusPrintsUnclaimedPublicURL(t *testing.T) {
	home := t.TempDir()
	t.Setenv("AGENTPACK_HOME", home)
	t.Setenv("AGENTPACK_PUBLIC_URL", "https://agentpack.example")
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/api/status" {
			_, _ = w.Write([]byte(`{"claimed":false,"legacy":false,"authenticated":false,"email":""}`))
		} else {
			_, _ = w.Write([]byte(`[]`))
		}
	}))
	defer server.Close()
	if err := os.Mkdir(filepath.Join(home, "network"), 0700); err != nil {
		t.Fatal(err)
	}
	data, _ := json.Marshal(map[string]string{"address": strings.TrimPrefix(server.URL, "http://"), "secret": strings.Repeat("s", 64)})
	if err := os.WriteFile(filepath.Join(home, "network", "node.json"), data, 0600); err != nil {
		t.Fatal(err)
	}
	var output strings.Builder
	runner := Runner{Stdout: &output, Stderr: io.Discard, Stdin: strings.NewReader("")}
	if code, err := runner.Execute(context.Background(), []string{"gateway", "status"}); err != nil || code != 0 {
		t.Fatalf("status: %d %v", code, err)
	}
	if !strings.Contains(output.String(), "UNCLAIMED: open https://agentpack.example now") {
		t.Fatal(output.String())
	}
}

func TestGatewayStatusMissingNodeIsCleanExpectedStatus(t *testing.T) {
	home := t.TempDir()
	t.Setenv("AGENTPACK_HOME", home)
	var output strings.Builder
	runner := Runner{Stdout: &output, Stderr: io.Discard, Stdin: strings.NewReader("")}
	code, err := runner.Execute(context.Background(), []string{"gateway", "status"})
	if code != 1 || !errors.Is(err, gateway.ErrGatewayNotRunning) {
		t.Fatalf("status: %d %v", code, err)
	}
	if output.String() != "{\"running\":false}\n" {
		t.Fatalf("status output: %q", output.String())
	}
	entries, err := os.ReadDir(filepath.Join(home, "logs", "spool"))
	if err != nil && !os.IsNotExist(err) {
		t.Fatal(err)
	}
	if len(entries) != 0 {
		t.Fatalf("expected stopped status was recorded to diagnostics: %d files", len(entries))
	}
}

func TestGatewayJoinClosesClaimWindowOnlyAfterConfirmation(t *testing.T) {
	home := t.TempDir()
	t.Setenv("AGENTPACK_HOME", home)
	var output strings.Builder
	runner := Runner{Stdin: strings.NewReader("cancel\n"), Stdout: &output, Stderr: io.Discard}
	if code, err := runner.Execute(t.Context(), []string{"gateway", "join", "source"}); err == nil || code == 0 {
		t.Fatal("join accepted without confirmation")
	}
	if _, err := os.Stat(filepath.Join(home, "state.db")); !os.IsNotExist(err) {
		t.Fatalf("cancelled join created state: %v", err)
	}
	runner.Stdin = strings.NewReader("trust\n")
	if code, err := runner.Execute(t.Context(), []string{"gateway", "join", "source"}); err != nil || code != 0 {
		t.Fatalf("join: %d %v", code, err)
	}
	store, err := state.Open(home)
	if err != nil {
		t.Fatal(err)
	}
	defer store.Close()
	var peer string
	if err := store.Reader.QueryRow("SELECT join_peer FROM local_node WHERE id=1").Scan(&peer); err != nil || peer != "source" {
		t.Fatalf("pending join: %q %v", peer, err)
	}
	library, err := runner.networkLibrary(home)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		if err := library.Store.Close(); err != nil {
			t.Error(err)
		}
	})
	peers, err := library.Store.ListPeers()
	if err != nil || len(peers) != 1 || !peers[0].Mesh {
		t.Fatalf("mesh approval: %+v %v", peers, err)
	}
	if !strings.Contains(output.String(), "Owner claiming is disabled") {
		t.Fatal("missing join state", output.String())
	}
}

func TestGatewayWhoamiBindsAnEnabledAccountOffline(t *testing.T) {
	home := t.TempDir()
	t.Setenv("AGENTPACK_HOME", home)
	store, err := state.Open(home)
	if err != nil {
		t.Fatal(err)
	}
	defer store.Close()
	if _, err := store.DB.Exec("INSERT INTO users(email,role) VALUES ('member@example.com','member')"); err != nil {
		t.Fatal(err)
	}
	var output strings.Builder
	runner := Runner{Stdin: strings.NewReader(""), Stdout: &output, Stderr: io.Discard}
	code, err := runner.Execute(t.Context(), []string{"gateway", "whoami", "member@example.com"})
	if err != nil || code != 0 {
		t.Fatalf("whoami: %d %v", code, err)
	}
	var email string
	if err := store.Reader.QueryRow("SELECT account_email FROM local_node WHERE id=1").Scan(&email); err != nil || email != "member@example.com" {
		t.Fatalf("binding: %q %v", email, err)
	}
}

func TestGatewayJoinCannotBypassStagedVaultAuthority(t *testing.T) {
	ctx := t.Context()
	home := t.TempDir()
	store, err := state.Open(home)
	if err != nil {
		t.Fatal(err)
	}
	defer store.Close()
	if err := store.BindNode(ctx, "local-node"); err != nil {
		t.Fatal(err)
	}
	library, err := registry.NewWithStore(store, filepath.Join(home, "registry"))
	if err != nil {
		t.Fatal(err)
	}
	client, err := vaultfence.NewClient("https://unused.invalid", "pin", "local-node", vaultfence.Reader{}, &tls.Config{}, [32]byte{1})
	if err != nil {
		t.Fatal(err)
	}
	if err := library.StageMeshAuthority(ctx, client); err != nil {
		t.Fatal(err)
	}
	runner := Runner{Stdin: strings.NewReader("trust\n"), Stdout: io.Discard, Stderr: io.Discard}
	if code, err := runner.runGatewayJoin(ctx, home, []string{"source"}); code == 0 || !errors.Is(err, vaultfence.ErrUnavailable) {
		t.Fatalf("offline CLI bypassed authority: %d %v", code, err)
	}
	var pending string
	if err := store.Reader.QueryRowContext(ctx, "SELECT join_peer FROM local_node WHERE id=1").Scan(&pending); err != nil || pending != "" {
		t.Fatalf("denied join changed claim window: %q %v", pending, err)
	}
	if peer, err := library.Peer("source"); err != nil || peer.Node != "" {
		t.Fatalf("denied join enrolled a peer: %+v %v", peer, err)
	}
}

func TestGatewayVaultMCPOperatorCommands(t *testing.T) {
	home := t.TempDir()
	t.Setenv("AGENTPACK_HOME", home)
	secret := strings.Repeat("s", 64)
	const receipt = `{"operation_id":"fake","reserved_generation":1}`
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method != http.MethodPost || (r.URL.Path != "/api/mcp/credentials/mcpc-fake/finish-rotation" && r.URL.Path != "/api/mcp/credentials/mcpc-fake/seal" && r.URL.Path != "/api/mcp/logins/mcpc-fake/finish") || r.Header.Get("Authorization") != "Bearer "+secret {
			http.Error(w, "unexpected recovery request", http.StatusBadRequest)
			return
		}
		_, _ = io.WriteString(w, receipt)
	}))
	defer server.Close()
	dir := filepath.Join(home, "network")
	if err := os.Mkdir(dir, 0700); err != nil {
		t.Fatal(err)
	}
	data, _ := json.Marshal(map[string]string{"address": server.Listener.Addr().String(), "secret": secret})
	if err := os.WriteFile(filepath.Join(dir, "node.json"), data, 0600); err != nil {
		t.Fatal(err)
	}
	for _, action := range []string{"vault-finish-rotation", "vault-seal-mcp", "vault-finish-login"} {
		var output strings.Builder
		runner := Runner{Stdout: &output, Stderr: io.Discard, Stdin: strings.NewReader("")}
		if code, err := runner.Execute(t.Context(), []string{"gateway", action, "mcpc-fake"}); code != 0 || err != nil || strings.TrimSpace(output.String()) != receipt {
			t.Fatalf("%s failed: %d %v %q", action, code, err, output.String())
		}
	}
}
