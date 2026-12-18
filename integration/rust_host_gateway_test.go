package integration

import (
	"bytes"
	"io"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/cli"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestRustGatewayHeadersGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_DB to the real DB dylib")
	}
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	root := t.TempDir()
	goHome, rustHome := gatewayParityHomes(t, root, "headers-node")
	goURL, rustURL := startBrowserParity(t, root, goHome, rustHome, host, library)
	client := &http.Client{Timeout: 2 * time.Second, Transport: &http.Transport{DisableCompression: true}}
	t.Cleanup(client.CloseIdleConnections)
	type response struct {
		code                                                          int
		csp, nosniff, referrer, cache, media, vary, etag, allow, body string
	}
	call := func(base, method, path, token, match string) response {
		t.Helper()
		req, err := http.NewRequestWithContext(t.Context(), method, base+path, nil)
		if err != nil {
			t.Fatal(err)
		}
		req.Header.Set("Origin", base)
		if token == "chat" {
			req.Header.Set("Authorization", "Bearer session-invalid.test")
		} else if token != "" {
			req.AddCookie(&http.Cookie{Name: "agentpack_session", Value: token})
		}
		if match != "" {
			req.Header.Set("If-None-Match", match)
		}
		res, err := client.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		defer res.Body.Close()
		data, err := io.ReadAll(res.Body)
		if err != nil {
			t.Fatal(err)
		}
		h := res.Header.Get
		out := response{res.StatusCode, h("Content-Security-Policy"), h("X-Content-Type-Options"), h("Referrer-Policy"), h("Cache-Control"), h("Content-Type"), h("Vary"), h("ETag"), h("Allow"), string(data)}
		// Config and status include capabilities specific to each host.
		if path == "/api/config" || path == "/api/status" {
			out.body = ""
		}
		return out
	}
	var observations []goParityHTTP
	compare := func(method, path, token, match string, code int) response {
		t.Helper()
		want, got := call(goURL, method, path, token, match), call(rustURL, method, path, token, match)
		if want.code != code || got != want {
			t.Errorf("%s %s expected %d\nGo   %+v\nRust %+v", method, path, code, want, got)
		}
		headers := map[string]string{"Origin": "$ORIGIN"}
		if token == "chat" {
			headers["Authorization"] = "Bearer session-invalid.test"
		} else if token != "" {
			headers["Cookie"] = "agentpack_session=" + token
		}
		if match != "" {
			headers["If-None-Match"] = match
		}
		body := []string{want.body}
		if path == "/api/config" || path == "/api/status" {
			body = nil
		}
		observations = append(observations, goParityHTTP{
			Method: method, Path: path, Request: headers, Status: want.code,
			Headers: []string{want.csp, want.nosniff, want.referrer, want.cache, want.media, want.vary, want.etag, want.allow},
			Body:    body,
		})
		return got
	}
	compare("POST", "/", "", "", 405)
	compare("GET", "/api/unknown", "", "", 401)
	compare("GET", "/api/unknown", "chat", "", 401)
	compare("PATCH", "/api/agents/defaults", "owner", "", 404)
	compare("PUT", "/api/agents/defaults", "member", "", 403)
	for _, path := range []string{"/api/", "/api/unknown", "/api/unknown/nested"} {
		compare("GET", path, "owner", "", 404)
		compare("POST", path, "owner", "", 404)
	}
	for _, path := range []string{"/healthz", "/api/config", "/api/status", "/api/agents/defaults?stream=1"} {
		compare("GET", path, "owner", "*", 200)
	}
	for _, path := range []string{"/api/agents/defaults", "/api/sessions", "/api/sessions?history=1", "/api/crew/threads"} {
		result := compare("GET", path, "owner", "", 200)
		if result.etag == "" {
			t.Fatalf("missing ETag for %s", path)
		}
		compare("HEAD", path, "owner", "", 200)
		compare("GET", path, "owner", "\"stale\", W/"+result.etag, 304)
		compare("HEAD", path, "owner", result.etag, 304)
	}
	recordGoParity(t, "http.json", observations)
}

func TestRustGatewayAccountsGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_DB to the real DB dylib")
	}
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	root := t.TempDir()
	binary := installBrowserParity(t, root, host, library)
	const epoch = 9000000000000
	goHome, rustHome := gatewayParityHomes(t, root, "accounts-node")
	var reference string
	var observations []goParityCommand
	var recordedState []any
	for _, home := range []string{goHome, rustHome} {
		impl := filepath.Base(home)
		t.Setenv("AGENTPACK_HOME", home)
		store, err := state.Open(home)
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { _ = store.Close() })
		for _, sql := range []string{
			"INSERT INTO mesh_settings(key,value) VALUES ('account_epoch','8999999999999')",
			"UPDATE auth_sessions SET session_epoch=9000000000000",
			"INSERT INTO oauth_tokens(secret_hash) VALUES ('fixture')",
			"INSERT INTO users(email,role,disabled) VALUES ('disabled@example.com','member',1)",
		} {
			if _, err := store.DB.Exec(sql); err != nil {
				t.Fatal(err)
			}
		}
		if err := os.MkdirAll(filepath.Join(home, "network"), 0700); err != nil {
			t.Fatal(err)
		}
		for _, name := range []string{"root-password", "setup-token"} {
			if err := os.WriteFile(filepath.Join(home, "network", name), []byte("fixture"), 0600); err != nil {
				t.Fatal(err)
			}
		}
		nextState := ""
		run := func(code int, input string, args ...string) string {
			t.Helper()
			var out, diagnostic bytes.Buffer
			args = append([]string{"gateway"}, args...)
			var got int
			if home == goHome {
				runner := cli.Runner{Stdin: strings.NewReader(input), Stdout: &out, Stderr: &diagnostic}
				got, _ = runner.Execute(t.Context(), args)
			} else {
				cmd := exec.CommandContext(t.Context(), binary, args...)
				cmd.Stdin, cmd.Stdout, cmd.Stderr = strings.NewReader(input), &out, &diagnostic
				if err := cmd.Run(); err != nil {
					if cmd.ProcessState == nil {
						t.Fatal(err)
					}
					got = cmd.ProcessState.ExitCode()
				}
			}
			if got != code {
				t.Fatalf("%s %v exit %d, want %d: %s", impl, args, got, code, diagnostic.String())
			}
			const prompt = "Type reset to remove every gateway account and revoke all logins:"
			reset := args[1] == "reset-owner" && len(args) == 2
			if reset && !strings.Contains(diagnostic.String(), prompt) {
				t.Fatalf("%s missing reset confirmation", impl)
			}
			if home == goHome {
				observation := goParityCommand{Args: args, Stdin: input, ExitCode: got, Stdout: out.String(), State: nextState}
				if reset {
					observation.StderrContains = []string{prompt}
				}
				if len(args) == 2 && args[1] == "user" {
					observation.FoldWhitespace = true
					observation.Stdout = strings.Join(strings.Fields(observation.Stdout), " ")
				}
				observations = append(observations, observation)
			}
			nextState = ""
			return out.String()
		}
		help := strings.Join(strings.Fields(run(0, "", "user")), " ")
		if home == goHome {
			reference = help
		} else if help != reference {
			t.Fatalf("user help differs:\nGo %q\nRust %q", reference, help)
		}
		run(2, "", "user", "unknown")
		run(2, "", "whoami")
		for _, name := range []string{"reset-owner", "status", "restart", "desktop-enable"} {
			run(2, "", name, "unexpected")
		}
		if got := run(0, "", "whoami", "Member@Example.com"); got != "Local gateway actions now use Member@Example.com\n" {
			t.Fatal(got)
		}
		run(1, "", "whoami", "disabled@example.com")
		run(1, "", "whoami", "missing@example.com")
		run(1, "cancel\n", "reset-owner")
		run(1, "reset", "reset-owner")
		var bound string
		if err := store.Reader.QueryRow("SELECT account_email FROM local_node WHERE id=1").Scan(&bound); err != nil || bound != "member@example.com" {
			t.Fatalf("%s binding %q: %v", impl, bound, err)
		}
		if home == goHome {
			recordedState = append(recordedState, bound)
		}
		nextState = "check-binding"
		if got := run(0, "reset\n", "reset-owner"); got != "Owner reset. Open the gateway to claim it again.\n" {
			t.Fatal(got)
		}
		var remaining, clock int64
		if err := store.Reader.QueryRow("SELECT (SELECT count(*) FROM users)+(SELECT count(*) FROM auth_sessions)+(SELECT count(*) FROM oauth_tokens), (SELECT value FROM mesh_settings WHERE key='account_epoch'), account_email||join_peer FROM local_node WHERE id=1").Scan(&remaining, &clock, &bound); err != nil || remaining != 0 || clock != epoch+1 || bound != "" {
			t.Fatalf("%s reset left %d records, epoch %d, binding %q: %v", impl, remaining, clock, bound, err)
		}
		if home == goHome {
			recordedState = append(recordedState, remaining, clock, bound)
		}
		for _, name := range []string{"root-password", "setup-token"} {
			if _, err := os.Stat(filepath.Join(home, "network", name)); !os.IsNotExist(err) {
				t.Fatalf("%s reset retained %s", impl, name)
			}
		}
	}
	recordGoParity(t, "commands.json", observations)
	recordGoParity(t, "state.json", recordedState)
}
