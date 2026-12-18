package integration

import (
	"bufio"
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/base64"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/cli"
	"github.com/olegpustovit/agentpack/internal/gateway"
	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/gateway/projectartifacts"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

func installCredentialsParity(t *testing.T, root, host, dbLib, secretsLib string) string {
	t.Helper()
	binary := filepath.Join(root, filepath.Base(host))
	copyParityFile(t, host, binary, 0700)
	type libSpec struct {
		name string
		src  string
	}
	specs := []libSpec{
		{name: "db", src: dbLib},
		{name: "secrets", src: secretsLib},
	}
	var entries []string
	for _, spec := range specs {
		dst := filepath.Join(root, "agentpack-libs", spec.name, "1.2.3", rustParityLibraryName(spec.name))
		if err := os.MkdirAll(filepath.Dir(dst), 0700); err != nil {
			t.Fatal(err)
		}
		digest := sha256.Sum256(copyParityFile(t, spec.src, dst, 0700))
		entries = append(entries, fmt.Sprintf(`{"name":"%s","version":"1.2.3","sha256":{"%s/%s":"%x"}}`, spec.name, runtime.GOOS, runtime.GOARCH, digest))
	}
	pin := fmt.Sprintf(`{"abi_major":1,"libraries":[%s]}`, strings.Join(entries, ","))
	if err := os.WriteFile(filepath.Join(root, "release-manifest.json"), []byte(pin), 0600); err != nil {
		t.Fatal(err)
	}
	return binary
}

func isolatedHomeEnv(userHome string) map[string]string {
	return map[string]string{
		"HOME":              userHome,
		"USERPROFILE":       userHome,
		"XDG_DATA_HOME":     filepath.Join(userHome, ".local", "share"),
		"XDG_CONFIG_HOME":   filepath.Join(userHome, ".config"),
		"XDG_CACHE_HOME":    filepath.Join(userHome, ".cache"),
		"CODEX_HOME":        filepath.Join(userHome, ".codex"),
		"CLAUDE_CONFIG_DIR": filepath.Join(userHome, ".claude"),
		"GROK_HOME":         filepath.Join(userHome, ".grok"),
		"OMP_HOME":          filepath.Join(userHome, ".omp"),
		"CURSOR_CONFIG_DIR": filepath.Join(userHome, ".cursor"),
		"OPENCODE_DATA_DIR": filepath.Join(userHome, ".local", "share", "opencode"),
	}
}

func assertPathNotRealHome(t *testing.T, realHome, label, candidate string) {
	t.Helper()
	if candidate == "" {
		t.Fatalf("refusing to run credential test: %s is empty", label)
	}
	cleanReal := filepath.Clean(realHome)
	cleanCand := filepath.Clean(candidate)
	if cleanReal != "" && (cleanCand == cleanReal || strings.HasPrefix(cleanCand, cleanReal+string(filepath.Separator))) {
		t.Fatalf("refusing to run credential test: %s=%q resolves inside real user home %q", label, cleanCand, cleanReal)
	}
}

func isolateProcessHome(t *testing.T, realHome string) string {
	t.Helper()
	userHome := t.TempDir()
	for k, v := range isolatedHomeEnv(userHome) {
		assertPathNotRealHome(t, realHome, k, v)
		t.Setenv(k, v)
	}
	return userHome
}

func mergeEnv(base []string, overrides map[string]string, extra []string) []string {
	merged := make(map[string]string, len(base)+len(overrides)+len(extra))
	for _, kv := range base {
		if k, v, ok := strings.Cut(kv, "="); ok {
			merged[k] = v
		}
	}
	for k, v := range overrides {
		merged[k] = v
	}
	for _, kv := range extra {
		if k, v, ok := strings.Cut(kv, "="); ok {
			merged[k] = v
		}
	}
	out := make([]string, 0, len(merged))
	for k, v := range merged {
		out = append(out, k+"="+v)
	}
	return out
}

func startRustManagedGateway(t *testing.T, realHome, binary, home, userHome string, extraEnv ...string) (string, string) {
	t.Helper()
	assertPathNotRealHome(t, realHome, "AGENTPACK_HOME", home)
	assertPathNotRealHome(t, realHome, "HOME", userHome)
	overrides := isolatedHomeEnv(userHome)
	overrides["AGENTPACK_HOME"] = home
	for k, v := range overrides {
		assertPathNotRealHome(t, realHome, k, v)
	}
	cmd := exec.CommandContext(t.Context(), binary, "gateway", "serve", "--listen", "127.0.0.1:0")
	cmd.Env = mergeEnv(os.Environ(), overrides, extraEnv)
	var stderr bytes.Buffer
	cmd.Stderr = &stderr
	stdout, err := cmd.StdoutPipe()
	if err != nil {
		t.Fatal(err)
	}
	if err := cmd.Start(); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		_ = cmd.Process.Kill()
		_ = cmd.Wait()
	})
	line, err := bufio.NewReader(stdout).ReadString('\n')
	if err != nil {
		t.Fatalf("rust gateway failed to start: %v\nstderr: %s", err, stderr.String())
	}
	origin := strings.TrimSpace(line)
	node, err := network.LoadNode(home)
	if err != nil {
		t.Fatalf("load rust node.json: %v", err)
	}
	return origin, node.Secret
}

func startGoManagedGateway(t *testing.T, realHome, goHome string) (string, string) {
	t.Helper()
	assertPathNotRealHome(t, realHome, "AGENTPACK_HOME", goHome)
	assertPathNotRealHome(t, realHome, "HOME", os.Getenv("HOME"))
	assertPathNotRealHome(t, realHome, "CODEX_HOME", os.Getenv("CODEX_HOME"))
	assertPathNotRealHome(t, realHome, "CLAUDE_CONFIG_DIR", os.Getenv("CLAUDE_CONFIG_DIR"))
	assertPathNotRealHome(t, realHome, "GROK_HOME", os.Getenv("GROK_HOME"))
	assertPathNotRealHome(t, realHome, "XDG_DATA_HOME", os.Getenv("XDG_DATA_HOME"))
	socket, only := mesh.Tailscale.Socket, mesh.Tailscale.UseSocketOnly
	mesh.Tailscale.Socket, mesh.Tailscale.UseSocketOnly = filepath.Join(goHome, "offline.sock"), true
	t.Cleanup(func() { mesh.Tailscale.Socket, mesh.Tailscale.UseSocketOnly = socket, only })
	ctx, cancel := context.WithCancel(t.Context())
	done := make(chan error, 1)
	libStore, err := registry.New(goHome)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = libStore.Close() })
	go func() {
		done <- gateway.ServeGateway(ctx, gateway.GatewayOptions{
			Home:    goHome,
			Address: "127.0.0.1:0",
			Version: "fixture",
			Assets:  gateway.WebAssets(),
			Library: projectartifacts.LibraryOptions{Store: libStore},
		})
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
	return "http://" + node.Address, node.Secret
}

func seedLocalOwnerBinding(t *testing.T, home string) {
	t.Helper()
	store, err := state.Open(home)
	if err != nil {
		t.Fatal(err)
	}
	defer store.Close()
	if _, err := store.DB.Exec("UPDATE local_node SET account_email='owner@example.com' WHERE id=1"); err != nil {
		t.Fatal(err)
	}
	owner := &session.Actor{Kind: "browser", User: "owner@example.com", Incarnation: "owner-incarnation"}
	info := session.SessionInfo{
		ID:        "sess-cred-1",
		Directory: filepath.Join(home, "repo"),
		Harness:   "codex",
		Mode:      "dev",
		Transport: "acp",
		StartedAt: time.Now(),
		LastUsed:  time.Now(),
		StartedBy: owner,
	}
	if err := session.UpsertSession(t.Context(), store.DB, info); err != nil {
		t.Fatal(err)
	}
}

func makeTestJWT(exp int64, email string) string {
	hdr := base64.RawURLEncoding.EncodeToString([]byte(`{"alg":"none","typ":"JWT"}`))
	claims, _ := json.Marshal(map[string]any{
		"exp": exp,
		"https://api.openai.com/profile": map[string]any{
			"email": email,
		},
	})
	return hdr + "." + base64.RawURLEncoding.EncodeToString(claims) + ".sig"
}

func TestRustCredentialsGoParity(t *testing.T) {
	host := rustHost(t)
	dbLib := os.Getenv("AGENTPACK_RUST_DB")
	if dbLib == "" {
		t.Skip("set AGENTPACK_RUST_DB to the real DB dylib")
	}
	secretsLib := os.Getenv("AGENTPACK_RUST_SECRETS")
	if secretsLib == "" {
		candidate := filepath.Join(filepath.Dir(dbLib), rustParityLibraryName("secrets"))
		if _, err := os.Stat(candidate); err == nil {
			secretsLib = candidate
		}
	}
	if secretsLib == "" {
		t.Skip("set AGENTPACK_RUST_SECRETS to the real secrets dylib")
	}
	realHome, err := os.UserHomeDir()
	if err != nil || realHome == "" {
		t.Fatalf("determine real home before isolation: %v", err)
	}
	isolateProcessHome(t, realHome)
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	t.Setenv("AGENTPACK_ACTIVE_PROBES", "0")

	root := t.TempDir()
	binary := installCredentialsParity(t, root, host, dbLib, secretsLib)

	client := &http.Client{Timeout: 5 * time.Second}
	t.Cleanup(client.CloseIdleConnections)
	recorders := map[string]*credentialLaneRecorder{}
	recordLane := func(t *testing.T, base, home, remote string) {
		if goParityFixtureDir(t) == "" {
			return
		}
		lane := credentialLane(home, remote)
		recorders[base] = lane
		t.Cleanup(func() { recordGoParity(t, "http.json", lane.steps) })
	}

	doJSON := func(t *testing.T, base, method, path, cookie, bearer string, body any) (int, []byte) {
		t.Helper()
		var reader io.Reader
		if body != nil {
			b, err := json.Marshal(body)
			if err != nil {
				t.Fatal(err)
			}
			reader = bytes.NewReader(b)
		}
		req, err := http.NewRequestWithContext(t.Context(), method, base+path, reader)
		if err != nil {
			t.Fatal(err)
		}
		if body != nil {
			req.Header.Set("Content-Type", "application/json")
		}
		if cookie != "" {
			req.Header.Set("Origin", base)
			req.AddCookie(&http.Cookie{Name: "agentpack_session", Value: cookie})
		}
		if bearer != "" {
			req.Header.Set("Authorization", "Bearer "+bearer)
		}
		res, err := client.Do(req)
		if err != nil {
			t.Fatalf("%s %s%s: %v", method, base, path, err)
		}
		defer res.Body.Close()
		data, err := io.ReadAll(res.Body)
		if err != nil {
			t.Fatal(err)
		}
		if recorder := recorders[base]; recorder != nil {
			recorder.observe(t, method, path, cookie, bearer != "", body, res.StatusCode, data)
		}
		return res.StatusCode, data
	}

	t.Run("AuthPoliciesAndVaultReadiness", func(t *testing.T) {
		userHome := isolateProcessHome(t, realHome)
		sub := t.TempDir()
		goHome, rustHome := gatewayParityHomes(t, sub, "cred-auth-node")
		seedLocalOwnerBinding(t, goHome)
		seedLocalOwnerBinding(t, rustHome)
		goURL, _ := startGoManagedGateway(t, realHome, goHome)
		recordLane(t, goURL, goHome, "")
		rustURL, _ := startRustManagedGateway(t, realHome, binary, rustHome, userHome)

		checks := []struct {
			method, path, cookie string
			want                 int
		}{
			{"GET", "/api/agents", "", 401},
			{"GET", "/api/agents/shared", "member", 403},
			{"GET", "/api/agents/shared", "owner", 200},
			{"GET", "/api/git-identities", "member", 403},
			{"GET", "/api/git-identities", "owner", 200},
			{"GET", "/api/mcp/credentials", "", 401},
			{"GET", "/api/mcp/credentials", "owner", 200},
			{"GET", "/api/library/replication/vault-readiness", "member", 403},
			{"GET", "/api/library/replication/vault-readiness", "owner", 404},
		}
		for _, c := range checks {
			gCode, gBody := doJSON(t, goURL, c.method, c.path, c.cookie, "", nil)
			rCode, rBody := doJSON(t, rustURL, c.method, c.path, c.cookie, "", nil)
			if gCode != c.want || rCode != c.want {
				t.Fatalf("%s %s (cookie=%q): want %d, Go=%d (%s), Rust=%d (%s)", c.method, c.path, c.cookie, c.want, gCode, gBody, rCode, rBody)
			}
		}
	})

	t.Run("AgentSignInRenewalNoDoubleRefreshAndLending", func(t *testing.T) {
		var refreshCount atomic.Int32
		newAccess := makeTestJWT(time.Now().Add(48*time.Hour).Unix(), "owner@example.com")
		oauthSrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			refreshCount.Add(1)
			w.Header().Set("Content-Type", "application/json")
			_ = json.NewEncoder(w).Encode(map[string]any{
				"access_token":  newAccess,
				"refresh_token": "rt_rotated_fresh_2",
				"id_token":      newAccess,
			})
		}))
		defer oauthSrv.Close()

		oldAccess := makeTestJWT(time.Now().Add(2*time.Hour).Unix(), "owner@example.com")
		oldCodex, _ := json.Marshal(map[string]any{
			"tokens": map[string]any{
				"access_token":  oldAccess,
				"refresh_token": "rt_initial_1",
				"account_id":    "acct-codex-1",
			},
			"last_refresh": time.Now().Add(-(7*24*time.Hour + 2*time.Minute)).UTC().Format(time.RFC3339),
		})
		rowVal, _ := json.Marshal(map[string]any{
			"data":     base64.StdEncoding.EncodeToString(oldCodex),
			"modified": time.Now().Add(-time.Hour).UnixNano(),
			"rev":      1,
			"node":     "node-main",
		})

		seedClusterHome := func(dir, nodeID string) string {
			home := filepath.Join(dir, nodeID)
			if err := os.MkdirAll(home, 0700); err != nil {
				t.Fatal(err)
			}
			store, err := state.Open(home)
			if err != nil {
				t.Fatal(err)
			}
			defer store.Close()
			if err := store.BindNode(t.Context(), nodeID); err != nil {
				t.Fatal(err)
			}
			for _, sqlStmt := range []string{
				"INSERT INTO mesh_nodes(node_id, name) VALUES ('node-main','main'),('node-peer','peer')",
				"INSERT INTO mesh_settings(key, value) VALUES ('main_node','node-main'),('main_epoch','1') ON CONFLICT(key) DO UPDATE SET value=excluded.value",
			} {
				if _, err := store.DB.Exec(sqlStmt); err != nil {
					t.Fatal(err)
				}
			}
			if _, err := store.DB.Exec("INSERT INTO agent_credentials(key, value) VALUES ('codex/auth.json', ?)", string(rowVal)); err != nil {
				t.Fatal(err)
			}
			return home
		}

		sub := t.TempDir()
		peerUserHome := filepath.Join(sub, "peer-user-home")
		mainUserHome := filepath.Join(sub, "main-user-home")
		_ = os.MkdirAll(peerUserHome, 0700)
		_ = os.MkdirAll(mainUserHome, 0700)

		// 1. Peer starts first: its renewalTurn is 5 minutes, so it installs the file but MUST NOT refresh!
		peerHome := seedClusterHome(sub, "node-peer")
		startRustManagedGateway(t, realHome, binary, peerHome, peerUserHome,
			"AGENTPACK_CATCHUP_SECONDS=0",
			"AGENTPACK_AGENT_SYNC_INTERVAL_MS=100",
			"AGENTPACK_CODEX_TOKEN_URL="+oauthSrv.URL,
		)
		deadline := time.Now().Add(3 * time.Second)
		peerCodex := filepath.Join(peerUserHome, ".codex", "auth.json")
		for time.Now().Before(deadline) {
			if _, err := os.Stat(peerCodex); err == nil {
				break
			}
			time.Sleep(50 * time.Millisecond)
		}
		if _, err := os.Stat(peerCodex); err != nil {
			t.Fatalf("peer did not install replicated codex/auth.json: %v", err)
		}
		time.Sleep(350 * time.Millisecond)
		if got := refreshCount.Load(); got != 0 {
			t.Fatalf("peer refreshed before its renewalTurn! refreshCount=%d, want 0", got)
		}

		// 2. Main starts: renewalTurn == 0 -> renews ONCE, writes file before table, bumps rev=2, lends access-only to OpenCode!
		mainHome := seedClusterHome(sub, "node-main")
		startRustManagedGateway(t, realHome, binary, mainHome, mainUserHome,
			"AGENTPACK_CATCHUP_SECONDS=0",
			"AGENTPACK_AGENT_SYNC_INTERVAL_MS=100",
			"AGENTPACK_CODEX_TOKEN_URL="+oauthSrv.URL,
		)
		deadline = time.Now().Add(5 * time.Second)
		var renewedRev int
		for time.Now().Before(deadline) {
			store, err := state.Open(mainHome)
			if err == nil {
				var raw string
				if store.DB.QueryRow("SELECT value FROM agent_credentials WHERE key='codex/auth.json'").Scan(&raw) == nil {
					var cell struct {
						Data string `json:"data"`
						Rev  int    `json:"rev"`
					}
					if json.Unmarshal([]byte(raw), &cell) == nil && cell.Rev >= 2 {
						renewedRev = cell.Rev
						_ = store.Close()
						break
					}
				}
				_ = store.Close()
			}
			time.Sleep(80 * time.Millisecond)
		}
		if renewedRev < 2 {
			t.Fatalf("main node did not renew codex/auth.json (rev=%d, refreshCount=%d)", renewedRev, refreshCount.Load())
		}
		if got := refreshCount.Load(); got != 1 {
			t.Fatalf("expected exactly 1 refresh across both nodes (no double refresh), got %d", got)
		}
		mainCodexBytes, err := os.ReadFile(filepath.Join(mainUserHome, ".codex", "auth.json"))
		if err != nil || !strings.Contains(string(mainCodexBytes), newAccess) {
			t.Fatalf("main codex auth.json missing renewed access token: %v", err)
		}
		ocPath := filepath.Join(mainUserHome, ".local", "share", "opencode", "auth.json")
		var ocBytes []byte
		lendDeadline := time.Now().Add(3 * time.Second)
		for time.Now().Before(lendDeadline) {
			if b, readErr := os.ReadFile(ocPath); readErr == nil && strings.Contains(string(b), newAccess) {
				ocBytes = b
				break
			}
			time.Sleep(50 * time.Millisecond)
		}
		if !strings.Contains(string(ocBytes), newAccess) {
			t.Fatalf("OpenCode auth.json missing lent access token (got %q)", string(ocBytes))
		}
		if strings.Contains(string(ocBytes), "rt_rotated_fresh_2") || strings.Contains(string(ocBytes), "rt_initial_1") {
			t.Fatalf("SECURITY VIOLATION: refresh token was leaked to OpenCode borrower: %s", string(ocBytes))
		}

		// 3. Reverse direction (Rust-published row read cleanly by Go gateway /api/agents/shared)
		goVerifyHome := filepath.Join(sub, "go-verify")
		if err := os.MkdirAll(goVerifyHome, 0700); err != nil {
			t.Fatal(err)
		}
		if st, err := state.Open(mainHome); err == nil {
			_, _ = st.DB.Exec("PRAGMA wal_checkpoint(TRUNCATE)")
			_ = st.Close()
		}
		copyParityFile(t, filepath.Join(mainHome, "state.db"), filepath.Join(goVerifyHome, "state.db"), 0600)
		isolateProcessHome(t, realHome)
		goURL, goBearer := startGoManagedGateway(t, realHome, goVerifyHome)
		code, body := doJSON(t, goURL, "GET", "/api/agents/shared", "", goBearer, nil)
		if code != 200 || !strings.Contains(string(body), `"codex"`) {
			t.Fatalf("Go gateway did not read Rust-renewed agent_credentials row: %d %s", code, body)
		}
		recordGoParity(t, "renewal.json", []any{map[string]any{"status": code, "harness": "codex", "revision": renewedRev,
			"refresh_count": refreshCount.Load(), "peer_refreshed": false, "borrower_has_refresh": false}})
	})

	t.Run("HiddenLoginTerminalAndRedaction", func(t *testing.T) {
		userHome := isolateProcessHome(t, realHome)
		sub := t.TempDir()
		_, rustHome := gatewayParityHomes(t, sub, "login-node")
		seedLocalOwnerBinding(t, rustHome)

		binDir := filepath.Join(sub, "fakebin")
		if err := os.MkdirAll(binDir, 0700); err != nil {
			t.Fatal(err)
		}
		secretURL := "https://auth.example.invalid/device?tok=SUPER_SECRET_URL_TOKEN"
		secretCode := "ZXCV-9876"
		pastedSecret := "PASTE_SECRET_TOKEN_XYZ"
		script := fmt.Sprintf("#!/bin/sh\necho 'Open: %s'\necho 'Enter code: %s'\nread line\necho \"fatal: url=%s code=%s input=$line\"\nexit 1\n", secretURL, secretCode, secretURL, secretCode)
		grokBin := filepath.Join(binDir, "grok")
		if err := os.WriteFile(grokBin, []byte(script), 0700); err != nil {
			t.Fatal(err)
		}

		rustURL, rustBearer := startRustManagedGateway(t, realHome, binary, rustHome, userHome, "PATH="+binDir+string(os.PathListSeparator)+os.Getenv("PATH"))

		code, body := doJSON(t, rustURL, "POST", "/api/agents/grok/login", "", rustBearer, map[string]any{})
		if code != 200 {
			t.Fatalf("start grok login: %d %s", code, body)
		}
		var step struct {
			ID    string `json:"id"`
			URL   string `json:"url"`
			Code  string `json:"code"`
			State string `json:"state"`
			Error string `json:"error"`
		}
		if err := json.Unmarshal(body, &step); err != nil || step.ID == "" {
			t.Fatalf("invalid login step: %v %s", err, body)
		}
		if step.URL != secretURL {
			t.Fatalf("expected parsed URL, got %+v", step)
		}
		code, _ = doJSON(t, rustURL, "POST", "/api/agents/grok/login/"+step.ID, "", rustBearer, map[string]any{"input": pastedSecret})
		if code != 200 {
			t.Fatalf("submit login input: %d", code)
		}
		deadline := time.Now().Add(3 * time.Second)
		for time.Now().Before(deadline) {
			code, body = doJSON(t, rustURL, "GET", "/api/agents/grok/login/"+step.ID, "", rustBearer, nil)
			if code == 200 && json.Unmarshal(body, &step) == nil && step.State != "waiting" {
				break
			}
			time.Sleep(50 * time.Millisecond)
		}
		if step.State != "failed" {
			t.Fatalf("expected failed login state, got %+v", step)
		}
		for _, secret := range []string{secretURL, "SUPER_SECRET_URL_TOKEN", secretCode, pastedSecret} {
			if strings.Contains(step.Error, secret) {
				t.Fatalf("SECURITY VIOLATION: login error leaked %q: %q", secret, step.Error)
			}
		}
		code, _ = doJSON(t, rustURL, "DELETE", "/api/agents/grok/login/"+step.ID, "", rustBearer, nil)
		if code != 204 && code != 200 {
			t.Fatalf("cancel login: %d", code)
		}
		code, _ = doJSON(t, rustURL, "POST", "/api/agents/grok/logout", "", rustBearer, nil)
		if code != 200 && code != 204 {
			t.Fatalf("logout grok: %d", code)
		}
		recordGoParity(t, "login.json", []any{map[string]string{"script": script, "url": secretURL, "code": secretCode, "input": pastedSecret,
			"terminal_state": step.State}})
	})

	t.Run("GitIdentitiesHTTPAndCLIParity", func(t *testing.T) {
		userHome := isolateProcessHome(t, realHome)
		sub := t.TempDir()
		goHome, rustHome := gatewayParityHomes(t, sub, "git-node")
		seedLocalOwnerBinding(t, goHome)
		seedLocalOwnerBinding(t, rustHome)
		goURL, goBearer := startGoManagedGateway(t, realHome, goHome)
		recordLane(t, goURL, goHome, "")
		rustURL, rustBearer := startRustManagedGateway(t, realHome, binary, rustHome, userHome)

		type hostCtx struct {
			name, base, bearer, home string
			rust                     bool
		}
		for _, h := range []hostCtx{
			{"go", goURL, goBearer, goHome, false},
			{"rust", rustURL, rustBearer, rustHome, true},
		} {
			code, body := doJSON(t, h.base, "POST", "/api/git-identities", "", h.bearer, map[string]any{
				"label": "work",
				"name":  "Alice Example",
				"email": "alice@example.com",
				"key":   "create",
			})
			if code != 200 && code != 201 {
				t.Fatalf("%s create git identity: %d %s", h.name, code, body)
			}
			var created struct {
				Identity struct {
					ID          string `json:"id"`
					Label       string `json:"label"`
					Fingerprint string `json:"fingerprint"`
				} `json:"identity"`
				ID          string `json:"id"`
				Fingerprint string `json:"fingerprint"`
			}
			_ = json.Unmarshal(body, &created)
			id := created.Identity.ID
			if id == "" {
				id = created.ID
			}
			if id == "" {
				t.Fatalf("%s create returned no id: %s", h.name, body)
			}

			code, body = doJSON(t, h.base, "GET", "/api/git-identities", "", h.bearer, nil)
			if code != 200 || !strings.Contains(string(body), id) {
				t.Fatalf("%s list git identities: %d %s", h.name, code, body)
			}
			code, _ = doJSON(t, h.base, "PATCH", "/api/git-identities/"+id, "", h.bearer, map[string]any{
				"label": "work-updated",
				"name":  "Alice Updated",
				"email": "alice@example.com",
			})
			if code != 200 {
				t.Fatalf("%s patch git identity: %d", h.name, code)
			}
			code, _ = doJSON(t, h.base, "PUT", "/api/git-identities/default", "", h.bearer, map[string]any{"id": id})
			if code != 200 && code != 204 {
				t.Fatalf("%s set default git identity: %d", h.name, code)
			}
			repoDir := filepath.Join(h.home, "repo")
			_ = os.MkdirAll(repoDir, 0700)
			code, _ = doJSON(t, h.base, "PUT", "/api/git-identity-bindings", "", h.bearer, map[string]any{
				"path":     repoDir,
				"scope":    "folder",
				"identity": id,
			})
			if code != 200 && code != 204 {
				t.Fatalf("%s bind folder: %d", h.name, code)
			}
			nested := filepath.Join(repoDir, "nested")
			sibling := filepath.Join(h.home, "repo-sibling")
			for _, dir := range []string{filepath.Join(nested, "leaf"), sibling} {
				if err := os.MkdirAll(dir, 0700); err != nil {
					t.Fatal(err)
				}
			}
			code, _ = doJSON(t, h.base, "PUT", "/api/git-identity-bindings", "", h.bearer, map[string]any{
				"path": nested, "scope": "folder", "identity": id,
			})
			if code != 200 && code != 204 {
				t.Fatalf("%s bind nested folder: %d", h.name, code)
			}
			for _, c := range []struct{ path, via, target string }{
				{repoDir, "folder", repoDir},
				{filepath.Join(nested, "leaf"), "folder", nested},
				{sibling, "default", ""},
				{repoDir + string(filepath.Separator) + "missing" + string(filepath.Separator) + ".." + string(filepath.Separator) + ".." + string(filepath.Separator) + "repo-sibling", "default", ""},
			} {
				code, body = doJSON(t, h.base, "GET", "/api/git-identity?path="+url.QueryEscape(c.path), "", h.bearer, nil)
				var resolved struct{ Identity, Via, Target string }
				wantTarget := c.target
				if wantTarget != "" {
					var err error
					wantTarget, err = filepath.EvalSymlinks(wantTarget)
					if err != nil {
						t.Fatal(err)
					}
				}
				if code != 200 || json.Unmarshal(body, &resolved) != nil || resolved.Identity != id || resolved.Via != c.via || resolved.Target != wantTarget {
					t.Fatalf("%s resolve Git identity for %s (want via %s and target %q): %d %s", h.name, c.path, c.via, wantTarget, code, body)
				}
			}
			code, body = doJSON(t, h.base, "GET", "/api/sessions/sess-cred-1/git-identity", "", h.bearer, nil)
			if code != 200 || !strings.Contains(string(body), id) {
				t.Fatalf("%s session git identity: %d %s", h.name, code, body)
			}
			code, body = doJSON(t, h.base, "GET", "/api/sessions/sess-cred-1/agent-env?git=1", "", h.bearer, nil)
			if code != 200 || !strings.Contains(string(body), "GIT_AUTHOR_EMAIL") {
				t.Fatalf("%s session agent-env git=1: %d %s", h.name, code, body)
			}
			code, _ = doJSON(t, h.base, "GET", "/api/git-identities/scan", "", h.bearer, nil)
			if code != 200 {
				t.Fatalf("%s scan git identities: %d", h.name, code)
			}

			runCLI := func(args ...string) string {
				t.Helper()
				var out, errBuf bytes.Buffer
				if h.rust {
					cmd := exec.CommandContext(t.Context(), binary, args...)
					cmd.Env = append(os.Environ(), "AGENTPACK_HOME="+h.home)
					cmd.Dir = repoDir
					cmd.Stdout, cmd.Stderr = &out, &errBuf
					if err := cmd.Run(); err != nil {
						t.Fatalf("rust %v failed: %v\nstdout=%s\nstderr=%s", args, err, out.String(), errBuf.String())
					}
				} else {
					t.Setenv("AGENTPACK_HOME", h.home)
					prev, _ := os.Getwd()
					_ = os.Chdir(repoDir)
					runner := cli.Runner{Stdout: &out, Stderr: &errBuf}
					exitCode, err := runner.Execute(t.Context(), args)
					_ = os.Chdir(prev)
					if err != nil || exitCode != 0 {
						t.Fatalf("go %v failed (%d): %v\nstdout=%s\nstderr=%s", args, exitCode, err, out.String(), errBuf.String())
					}
				}
				return out.String()
			}
			listOut := runCLI("git", "identity", "list")
			if !strings.Contains(listOut, "work-updated") {
				t.Fatalf("%s git identity list missing work-updated: %s", h.name, listOut)
			}
			whichOut := runCLI("git", "which")
			if !strings.Contains(whichOut, "work-updated") {
				t.Fatalf("%s git which missing work-updated: %s", h.name, whichOut)
			}
			addedID := strings.TrimSpace(runCLI("git", "identity", "add", "personal", "--name", "Bob", "--email", "bob@example.com", "--no-key"))
			if addedID == "" {
				t.Fatalf("%s git identity add returned empty ID", h.name)
			}
			runCLI("git", "identity", "delete", addedID, "--yes")
		}
	})

	t.Run("MCPCredentialsEnvOAuthBridgeAndVaultCLIParity", func(t *testing.T) {
		var revokeCalled atomic.Int32
		var oauthServer *httptest.Server
		oauthServer = httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			w.Header().Set("Content-Type", "application/json")
			switch r.URL.Path {
			case "/mcp":
				w.Header().Set("WWW-Authenticate", `Bearer resource_metadata="`+oauthServer.URL+`/.well-known/oauth-protected-resource/mcp"`)
				w.WriteHeader(http.StatusUnauthorized)
			case "/.well-known/oauth-protected-resource/mcp":
				_ = json.NewEncoder(w).Encode(map[string]any{
					"resource": oauthServer.URL + "/mcp", "authorization_servers": []string{oauthServer.URL},
				})
			case "/.well-known/oauth-authorization-server":
				_ = json.NewEncoder(w).Encode(map[string]any{
					"issuer":                           oauthServer.URL,
					"authorization_endpoint":           oauthServer.URL + "/authorize",
					"token_endpoint":                   oauthServer.URL + "/token",
					"revocation_endpoint":              oauthServer.URL + "/revoke",
					"registration_endpoint":            oauthServer.URL + "/register",
					"response_types_supported":         []string{"code"},
					"code_challenge_methods_supported": []string{"S256"},
					"grant_types_supported":            []string{"authorization_code", "refresh_token"},
				})
			case "/register":
				w.WriteHeader(201)
				_ = json.NewEncoder(w).Encode(map[string]any{
					"client_id": "dyn-client-1",
				})
			case "/token":
				_ = json.NewEncoder(w).Encode(map[string]any{
					"access_token":  "mcp_access_tok_v2",
					"refresh_token": "mcp_refresh_tok_v2",
					"token_type":    "Bearer",
					"expires_in":    3600,
				})
			case "/revoke":
				revokeCalled.Add(1)
				w.WriteHeader(200)
			default:
				w.WriteHeader(404)
			}
		}))
		defer oauthServer.Close()

		userHome := isolateProcessHome(t, realHome)
		sub := t.TempDir()
		goHome, rustHome := gatewayParityHomes(t, sub, "mcp-node")
		seedLocalOwnerBinding(t, goHome)
		seedLocalOwnerBinding(t, rustHome)
		goURL, goBearer := startGoManagedGateway(t, realHome, goHome)
		recordLane(t, goURL, goHome, oauthServer.URL)
		rustURL, rustBearer := startRustManagedGateway(t, realHome, binary, rustHome, userHome)

		type hostCtx struct {
			name, base, bearer, home string
			rust                     bool
		}
		for _, h := range []hostCtx{
			{"go", goURL, goBearer, goHome, false},
			{"rust", rustURL, rustBearer, rustHome, true},
		} {
			code, body := doJSON(t, h.base, "POST", "/api/mcp/credentials", "", h.bearer, map[string]any{
				"url":    "https://mcp.example.com/rpc",
				"label":  "api-hdr",
				"kind":   "header",
				"values": map[string]string{"Authorization": "Bearer hdr-secret-123"},
			})
			if code != 200 && code != 201 {
				t.Fatalf("%s create header mcp cred: %d %s", h.name, code, body)
			}
			var hdrCred struct {
				ID string `json:"id"`
			}
			_ = json.Unmarshal(body, &hdrCred)
			if hdrCred.ID == "" {
				t.Fatalf("%s header cred missing id: %s", h.name, body)
			}
			code, _ = doJSON(t, h.base, "POST", "/api/mcp/credentials/"+hdrCred.ID+"/approvals", "", h.bearer, map[string]any{
				"module": "mod-a",
			})
			if code != 200 && code != 204 {
				t.Fatalf("%s approve mcp cred: %d", h.name, code)
			}
			code, body = doJSON(t, h.base, "GET", "/api/mcp/credentials/"+hdrCred.ID+"/secret", "", h.bearer, nil)
			if code != 200 || !strings.Contains(string(body), "hdr-secret-123") {
				t.Fatalf("%s get mcp secret: %d %s", h.name, code, body)
			}

			code, body = doJSON(t, h.base, "POST", "/api/mcp/credentials", "", h.bearer, map[string]any{
				"url":    "",
				"label":  "shared-env",
				"kind":   "env",
				"values": map[string]string{"MY_APP_API_KEY": "super-secret-env-val"},
			})
			if code != 200 && code != 201 {
				t.Fatalf("%s create env mcp cred: %d %s", h.name, code, body)
			}
			var envCred struct {
				ID string `json:"id"`
			}
			_ = json.Unmarshal(body, &envCred)
			code, _ = doJSON(t, h.base, "POST", "/api/mcp/credentials/"+envCred.ID+"/approvals", "", h.bearer, map[string]any{
				"module": "agentpack:agents",
			})
			if code != 200 && code != 204 {
				t.Fatalf("%s approve agentpack:agents: %d", h.name, code)
			}
			// Browser callers MUST be refused (403) on /secret and /agent-env (local CLI only)
			code, _ = doJSON(t, h.base, "GET", "/api/mcp/credentials/"+envCred.ID+"/secret", "owner", "", nil)
			if code != 403 {
				t.Fatalf("%s SECURITY: /secret must refuse browser caller with 403, got %d", h.name, code)
			}
			code, _ = doJSON(t, h.base, "GET", "/api/sessions/sess-cred-1/agent-env", "owner", "", nil)
			if code != 403 {
				t.Fatalf("%s SECURITY: /agent-env must refuse browser caller with 403, got %d", h.name, code)
			}
			code, body = doJSON(t, h.base, "GET", "/api/sessions/sess-cred-1/agent-env", "", h.bearer, nil)
			if code != 200 || !strings.Contains(string(body), "super-secret-env-val") {
				t.Fatalf("%s session agent-env missing shared secret: %d %s", h.name, code, body)
			}

			code, body = doJSON(t, h.base, "POST", "/api/mcp/logins", "", h.bearer, map[string]any{
				"url":       oauthServer.URL + "/mcp",
				"label":     "fake-oauth",
				"client_id": "test-client",
			})
			var loginRes struct {
				ID  string `json:"login"`
				URL string `json:"authorize_url"`
			}
			if code != 200 || json.Unmarshal(body, &loginRes) != nil || loginRes.ID == "" || loginRes.URL == "" {
				t.Fatalf("%s start MCP OAuth: %d %s", h.name, code, body)
			}
			parsed, err := url.Parse(loginRes.URL)
			if err != nil || parsed.Query().Get("state") == "" {
				t.Fatalf("%s invalid authorize URL: %v", h.name, err)
			}
			cbCode, _ := doJSON(t, h.base, "GET", "/mcp-oauth/callback?code=authcode-1&state="+url.QueryEscape(parsed.Query().Get("state")), "", "", nil)
			if cbCode != 200 {
				t.Fatalf("%s mcp oauth callback: %d", h.name, cbCode)
			}
			deadline := time.Now().Add(time.Second)
			for {
				stCode, stBody := doJSON(t, h.base, "GET", "/api/mcp/logins/"+loginRes.ID, "", h.bearer, nil)
				if stCode == 200 && strings.Contains(string(stBody), `"connected"`) {
					break
				}
				if stCode != 200 || !strings.Contains(string(stBody), `"pending"`) || time.Now().After(deadline) {
					t.Fatalf("%s mcp login status after callback: %d %s", h.name, stCode, stBody)
				}
				time.Sleep(5 * time.Millisecond)
			}

			code, _ = doJSON(t, h.base, "POST", "/api/mcp/credentials/revoke-all", "", h.bearer, nil)
			if code != 200 && code != 204 {
				t.Fatalf("%s revoke-all: %d", h.name, code)
			}
		}

		// Rust ap mcp-bridge env mode injects secret via libap_secrets op 8
		code, body := doJSON(t, rustURL, "POST", "/api/mcp/credentials", "", rustBearer, map[string]any{
			"url":    "",
			"label":  "bridge-env",
			"kind":   "env",
			"values": map[string]string{"BRIDGE_INJECTED_VAR": "bridge-val-99"},
		})
		if code != 200 && code != 201 {
			t.Fatalf("create bridge env cred: %d %s", code, body)
		}
		var bCred struct {
			ID string `json:"id"`
		}
		_ = json.Unmarshal(body, &bCred)
		bridgeCmd := exec.CommandContext(t.Context(), binary, "mcp-bridge", bCred.ID, "--", "/bin/sh", "-c", "printf '%s' \"$BRIDGE_INJECTED_VAR\"")
		bridgeCmd.Env = append(os.Environ(), "AGENTPACK_HOME="+rustHome)
		out, err := bridgeCmd.CombinedOutput()
		if err != nil || string(out) != "bridge-val-99" {
			t.Fatalf("rust ap mcp-bridge env injection failed: %v out=%q", err, string(out))
		}

		// Rust ap mcp connections CLI
		listCmd := exec.CommandContext(t.Context(), binary, "mcp", "connections")
		listCmd.Env = append(os.Environ(), "AGENTPACK_HOME="+rustHome)
		listOut, err := listCmd.CombinedOutput()
		if err != nil || !strings.Contains(string(listOut), "bridge-env") {
			t.Fatalf("rust ap mcp connections failed: %v out=%q", err, string(listOut))
		}
	})
}
