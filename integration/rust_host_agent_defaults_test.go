package integration

import (
	"bufio"
	"context"
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestRustAgentDefaultsGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_DB to the real DB dylib")
	}
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	root := t.TempDir()
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	if err := os.Mkdir(rustHome, 0700); err != nil {
		t.Fatal(err)
	}
	fixture, err := state.Open(goHome)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = fixture.Close() })
	if err := fixture.BindNode(t.Context(), "parity-node"); err != nil {
		t.Fatal(err)
	}
	now := time.Now()
	for _, user := range []struct {
		token              string
		role               string
		disabled           bool
		epoch, cookieEpoch int64
		expiry             time.Time
	}{
		{"owner", "owner", false, 0, 0, now.Add(30 * 24 * time.Hour)},
		{"member", "member", false, 0, 0, now.Add(30 * 24 * time.Hour)},
		{"disabled", "member", true, 0, 0, now.Add(30 * 24 * time.Hour)},
		{"expired", "member", false, 0, 0, now.Add(-time.Hour)},
		{"revoked", "member", false, 5, 0, now.Add(30 * 24 * time.Hour)},
		{"stale", "member", false, 0, 0, now.Add(time.Hour)},
	} {
		email := user.token + "@example.com"
		if _, err := fixture.DB.Exec("INSERT INTO users(email,role,disabled,sessions_valid_after) VALUES(?,?,?,?)", email, user.role, user.disabled, user.epoch); err != nil {
			t.Fatal(err)
		}
		hash := sha256.Sum256([]byte(user.token))
		if _, err := fixture.DB.Exec("INSERT INTO auth_sessions(token_hash,email,created_at,expires_at,session_epoch) VALUES(?,?,?,?,?)", hash[:], email, now.UnixMilli(), user.expiry.UnixMilli(), user.cookieEpoch); err != nil {
			t.Fatal(err)
		}
	}
	if err := fixture.Close(); err != nil {
		t.Fatal(err)
	}
	copyParityFile(t, filepath.Join(goHome, "state.db"), filepath.Join(rustHome, "state.db"), 0600)
	binary := filepath.Join(root, filepath.Base(host))
	copyParityFile(t, host, binary, 0700)
	libName := map[string]string{"linux": "libap_db.so", "darwin": "libap_db.dylib", "windows": "libap_db.dll"}[runtime.GOOS]
	libPath := filepath.Join(root, "agentpack-libs", "db", "1.2.3", libName)
	if err := os.MkdirAll(filepath.Dir(libPath), 0700); err != nil {
		t.Fatal(err)
	}
	digest := sha256.Sum256(copyParityFile(t, library, libPath, 0700))
	pin := fmt.Sprintf(`{"abi_major":1,"libraries":[{"name":"db","version":"1.2.3","sha256":{"%s/%s":"%x"}}]}`, runtime.GOOS, runtime.GOARCH, digest)
	if err := os.WriteFile(filepath.Join(root, "release-manifest.json"), []byte(pin), 0600); err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithCancel(t.Context())
	done := make(chan error, 1)
	go func() {
		done <- gateway.ServeGateway(ctx, gateway.GatewayOptions{Home: goHome, Address: "127.0.0.1:0", Version: "fixture"})
	}()
	t.Cleanup(func() {
		cancel()
		select {
		case err := <-done:
			if err != nil {
				t.Error(err)
			}
		case <-time.After(5 * time.Second):
			t.Error("Go gateway did not stop")
		}
	})
	if err := gateway.WaitForGateway(ctx, goHome); err != nil {
		t.Fatal(err)
	}
	node, err := network.LoadNode(goHome)
	if err != nil {
		t.Fatal(err)
	}
	command := exec.CommandContext(t.Context(), binary, "serve-agent-defaults")
	command.Env = append(os.Environ(), "AGENTPACK_HOME="+rustHome)
	command.Stderr = os.Stderr
	stdout, err := command.StdoutPipe()
	if err != nil {
		t.Fatal(err)
	}
	if err := command.Start(); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = command.Process.Kill(); _ = command.Wait() })
	address, err := bufio.NewReader(stdout).ReadString('\n')
	if err != nil {
		t.Fatal(err)
	}
	goURL, rustURL := "http://"+node.Address, strings.TrimSpace(address)
	client := &http.Client{Timeout: 4 * time.Second, Transport: &http.Transport{DisableCompression: true}}
	t.Cleanup(client.CloseIdleConnections)
	type request struct{ method, cookie, body, origin, host, etag string }
	type result struct {
		status                         int
		body, etag, cache, contentType string
	}
	call := func(base string, input request) result {
		t.Helper()
		r, err := http.NewRequestWithContext(t.Context(), input.method, base+"/api/agents/defaults", strings.NewReader(input.body))
		if err != nil {
			t.Fatal(err)
		}
		if input.cookie != "" {
			r.Header.Set("Cookie", input.cookie)
		}
		if input.host != "" {
			r.Host = input.host
		}
		if input.origin == "same" {
			r.Header.Set("Origin", base)
		} else if input.origin != "" {
			r.Header.Set("Origin", input.origin)
		}
		if input.etag != "" {
			r.Header.Set("If-None-Match", input.etag)
		}
		// These headers alone must not grant peer or owner authority.
		r.Header.Set("X-Agentpack-Peer", "fake-node")
		r.Header.Set("X-Agentpack-User", "owner@example.com")
		response, err := client.Do(r)
		if err != nil {
			t.Fatal(err)
		}
		defer response.Body.Close()
		data, err := io.ReadAll(response.Body)
		if err != nil {
			t.Fatal(err)
		}
		return result{response.StatusCode, string(data), response.Header.Get("ETag"), response.Header.Get("Cache-Control"), response.Header.Get("Content-Type")}
	}
	compare := func(input request, expected int) result {
		t.Helper()
		goResult, rustResult := call(goURL, input), call(rustURL, input)
		if goResult.status != expected || goResult != rustResult {
			t.Fatalf("%+v: want %d, Go %+v, Rust %+v", input, expected, goResult, rustResult)
		}
		return rustResult
	}
	for _, token := range []string{"", "missing", "disabled", "expired", "revoked"} {
		compare(request{method: "GET", cookie: "agentpack_session=" + token}, 401)
	}
	compare(request{method: "GET", cookie: "__Host-agentpack_session=owner"}, 401)
	member := "agentpack_session=member"
	owner := "agentpack_session=owner"
	compare(request{method: "GET", cookie: owner, host: "rebind.example"}, 403)
	compare(request{method: "GET", cookie: owner, origin: "https://other.example"}, 403)
	compare(request{method: "PUT", cookie: owner, body: `{"code_mode":false}`}, 403)
	compare(request{method: "PUT", cookie: member, origin: "same", body: `{"code_mode":false}`}, 403)
	compare(request{method: "PUT", cookie: owner, origin: "same", body: `{"code_mode":false,"bad_key":true}`}, 400)
	compare(request{method: "PUT", cookie: owner, origin: "same", body: `{"code_mode":null}`}, 400)
	compare(request{method: "PUT", cookie: owner, origin: "same", body: `{} {}`}, 400)
	prior := compare(request{method: "GET", cookie: member}, 200)
	compare(request{method: "HEAD", cookie: member}, 200)
	compare(request{method: "GET", cookie: member, etag: "W/" + prior.etag}, 304)
	compare(request{method: "GET", cookie: "agentpack_session=stale"}, 200)
	update := compare(request{method: "PUT", cookie: owner, origin: "same", body: `{"code_mode":false,"agentpack_tools":false}`}, 200)
	var defaults state.AgentDefaults
	if err := json.Unmarshal([]byte(update.body), &defaults); err != nil || defaults.CodeMode || defaults.AgentpackTools || !defaults.RemoteCommands {
		t.Fatalf("unexpected defaults after update: %s (%v)", update.body, err)
	}
	compare(request{method: "GET", cookie: member, etag: prior.etag}, 200)
	for _, home := range []string{goHome, rustHome} {
		store, err := state.Open(home)
		if err != nil {
			t.Fatal(err)
		}
		_, err = store.DB.Exec(`CREATE TRIGGER parity_reject_default BEFORE INSERT ON agent_defaults
			WHEN NEW.key='replace_subagents' BEGIN SELECT RAISE(ABORT,'fixture refusal'); END`)
		closeErr := store.Close()
		if err != nil || closeErr != nil {
			t.Fatalf("install rollback fixture: %v, %v", err, closeErr)
		}
	}
	compare(request{method: "PUT", cookie: owner, origin: "same", body: `{"agentpack_tools":true,"replace_subagents":false}`}, 500)
	for _, home := range []string{goHome, rustHome} {
		store, err := state.OpenReadOnly(home)
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { _ = store.Close() })
		got, err := state.ReadAgentDefaults(t.Context(), store)
		if err != nil || got != defaults {
			t.Fatalf("stored defaults in %s: %+v, %v", home, got, err)
		}
		var batches, expires int64
		if err := store.QueryRow("SELECT count(DISTINCT batch) FROM sync_log WHERE \"table\"='agent_defaults'").Scan(&batches); err != nil || batches != 1 {
			t.Fatalf("write did not produce one replicated batch in %s: %d %v", home, batches, err)
		}
		hash := sha256.Sum256([]byte("stale"))
		if err := store.QueryRow("SELECT expires_at FROM auth_sessions WHERE token_hash=?", hash[:]).Scan(&expires); err != nil || expires < now.Add(29*24*time.Hour).UnixMilli() {
			t.Fatalf("stale login was not extended in %s: %d %v", home, expires, err)
		}
	}
}
