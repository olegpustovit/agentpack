//go:build linux || darwin

package integration

import (
	"bytes"
	"encoding/json"
	"fmt"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/gorilla/websocket"
	"github.com/olegpustovit/agentpack/internal/cli"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/paths"
)

func TestRustClaudeProxyGoParity(t *testing.T) {
	isolateRustLaunchFixture(t)
	host := rustHost(t)
	pm, claude := os.Getenv("AGENTPACK_RUST_PM"), os.Getenv("AGENTPACK_RUST_CLAUDE")
	if pm == "" || claude == "" {
		t.Skip("set candidate PM and Claude libraries")
	}
	if _, err := exec.LookPath("curl"); err != nil {
		t.Skip("requires curl for the synthetic Claude HTTP client")
	}
	rust := installFrozenHost(t, host, pm)
	appendLaunchLibrary(t, rust, "harness_claude", claude)
	project, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	if err := manifest.WriteStub(project, "fixture", "1.0.0"); err != nil {
		t.Fatal(err)
	}
	if err := lockfile.EmptyForProject(project).Save(project); err != nil {
		t.Fatal(err)
	}
	fake := filepath.Join(t.TempDir(), "claude")
	const script = "#!/bin/sh\nset -e\n" +
		"[ -z \"$ANTHROPIC_API_KEY\" ]\n" +
		"[ \"$ANTHROPIC_DEFAULT_OPUS_MODEL\" = existing-model ]\n" +
		"[ \"$CLAUDE_CODE_ENABLE_GATEWAY_MODEL_DISCOVERY\" = 1 ]\n" +
		"printf '%s\\n' \"$ANTHROPIC_BASE_URL\"\n" +
		"curl --noproxy '*' -sf \"$ANTHROPIC_BASE_URL/healthz\" >/dev/null\n" +
		"status=$(curl --noproxy '*' -s -o /dev/null -w '%{http_code}' \"$ANTHROPIC_BASE_URL/v1/models\")\n" +
		"[ \"$status\" = 401 ]\n" +
		"curl --noproxy '*' -sf -H \"Authorization: Bearer $ANTHROPIC_AUTH_TOKEN\" \"$ANTHROPIC_BASE_URL/v1/models\"\n" +
		"curl --noproxy '*' -sf -H \"x-api-key: $ANTHROPIC_AUTH_TOKEN\" -d '{\"system\":\"fixture\",\"messages\":[{\"content\":\"12345678\"}]}' \"$ANTHROPIC_BASE_URL/v1/messages/count_tokens\"\n" +
		"for stream in false true; do\n" +
		"  curl --noproxy '*' -sf -H \"Authorization: Bearer $ANTHROPIC_AUTH_TOKEN\" -H 'x-claude-code-session-id: fixture-session' " +
		"-d '{\"model\":\"gpt-5.4-fast\",\"system\":[{\"type\":\"text\",\"text\":\"x-anthropic-billing-header: hidden\"},{\"type\":\"text\",\"text\":\"fixture\"}],\"messages\":[{\"role\":\"user\",\"content\":\"Review fixture\"}],\"stream\":'\"$stream\"'}' \"$ANTHROPIC_BASE_URL/v1/messages\"\n" +
		"done\n" +
		"curl --noproxy '*' -sf \"$ANTHROPIC_BASE_URL/__agentpack/shutdown\" >/dev/null\n" +
		"for attempt in 1 2 3 4 5 6 7 8 9 10; do\n" +
		"  status=0; curl --noproxy '*' -s --max-time 0.1 \"$ANTHROPIC_BASE_URL/health\" >/dev/null || status=$?\n" +
		"  if [ \"$status\" = 7 ]; then exit 0; fi\n" +
		"  sleep 0.05\n" +
		"done\n" +
		"exit 1\n"
	if err := os.WriteFile(fake, []byte(script), 0700); err != nil {
		t.Fatal(err)
	}
	t.Setenv("CLAUDE_CODE_PATH", fake)
	t.Setenv("AGENTPACK_SESSION_WORKER", "1")
	t.Setenv("OPENAI_API_KEY", "upstream-fixture-only")
	t.Setenv("ANTHROPIC_API_KEY", "downstream-fixture-only")
	t.Setenv("ANTHROPIC_DEFAULT_OPUS_MODEL", "existing-model")
	t.Setenv("AGENTPACK_PROXY_PORT", "0")
	var mu sync.Mutex
	var mode string
	var sent []map[string]any
	var transport []string
	authFile := filepath.Join(t.TempDir(), "auth.json")
	events := []string{
		"{\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"message\",\"id\":\"fixture-message\"}}",
		"{\"type\":\"response.output_text.delta\",\"item_id\":\"fixture-message\",\"delta\":\"hello fixture\"}",
		"{\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"type\":\"message\"}}",
		"{\"type\":\"response.output_item.added\",\"output_index\":1,\"item\":{\"type\":\"function_call\",\"name\":\"Read\",\"call_id\":\"read-fixture\"}}",
		"{\"type\":\"response.function_call_arguments.delta\",\"output_index\":1,\"delta\":\"{\\\"file_path\\\":\\\"fixture.md\\\",\\\"pages\\\":\\\"\\\"}\"}",
		"{\"type\":\"response.output_item.done\",\"output_index\":1,\"item\":{\"type\":\"function_call\"}}",
		"{\"type\":\"response.completed\",\"response\":{\"id\":\"fixture\",\"usage\":{\"input_tokens\":9,\"output_tokens\":4,\"input_tokens_details\":{\"cached_tokens\":3}}}}",
	}
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		mu.Lock()
		defer mu.Unlock()
		if mode == "credential_rotation" && r.Header.Get("Authorization") == "Bearer synthetic-stale-access" {
			if err := os.WriteFile(authFile, []byte(`{"tokens":{"access_token":"upstream-fixture-only","account_id":"fixture"}}`), 0600); err != nil {
				t.Error(err)
			}
			http.Error(w, "fixture rotated", http.StatusUnauthorized)
			return
		}
		if r.Header.Get("Authorization") != "Bearer upstream-fixture-only" || r.Header.Get("Session_Id") != "fixture-session" {
			t.Error("proxy omitted the bound upstream headers")
			http.Error(w, "fixture rejected headers", 400)
			return
		}
		var payload map[string]any
		if websocket.IsWebSocketUpgrade(r) {
			transport = append(transport, "websocket")
			if r.Header.Get("openai-beta") != "responses_websockets=2026-02-06" {
				t.Error("wrong Codex WebSocket revision")
			}
			if mode == "auto" {
				http.Error(w, "fixture fallback", http.StatusUpgradeRequired)
				return
			}
			upgrader := websocket.Upgrader{}
			conn, err := upgrader.Upgrade(w, r, nil)
			if err != nil {
				t.Error(err)
				return
			}
			defer conn.Close()
			if err := conn.ReadJSON(&payload); err != nil {
				t.Error(err)
				return
			}
			if payload["type"] != "response.create" || payload["stream"] != nil {
				t.Errorf("unexpected WebSocket payload: %v", payload)
			}
			delete(payload, "type")
			payload["stream"] = true
			sent = append(sent, payload)
			for _, event := range events {
				if err := conn.WriteMessage(websocket.TextMessage, []byte(event)); err != nil {
					t.Error(err)
					return
				}
			}
			return
		}
		transport = append(transport, "http")
		if err := json.NewDecoder(r.Body).Decode(&payload); err != nil {
			t.Error(err)
			return
		}
		sent = append(sent, payload)
		w.Header().Set("Content-Type", "text/event-stream")
		for _, event := range events {
			fmt.Fprintf(w, "data: %s\n\n", event)
		}
	}))
	defer server.Close()
	t.Setenv("AGENTPACK_PROXY_UPSTREAM_URL", server.URL)
	normalize := func(t *testing.T, output string) []any {
		t.Helper()
		lines := strings.Split(output, "\n")
		if len(lines) < 4 || !strings.HasPrefix(lines[0], "http://127.0.0.1:") {
			t.Fatalf("Claude did not receive a loopback proxy: %q", output)
		}
		if conn, err := net.DialTimeout("tcp", strings.TrimPrefix(lines[0], "http://"), 100*time.Millisecond); err == nil {
			conn.Close()
			t.Fatal("Claude proxy listener survived the launch")
		}
		var result []any
		for _, line := range lines[1:] {
			if line == "" {
				continue
			}
			line = strings.TrimPrefix(line, "data: ")
			if strings.HasPrefix(line, "event: ") || line == "[DONE]" {
				result = append(result, line)
				continue
			}
			var object map[string]any
			if err := json.Unmarshal([]byte(line), &object); err != nil {
				t.Fatal(err)
			}
			delete(object, "id")
			if message, ok := object["message"].(map[string]any); ok {
				delete(message, "id")
			}
			result = append(result, object)
		}
		return result
	}
	for _, selected := range []string{"http", "websocket", "auto", "credential_rotation"} {
		t.Run(selected, func(t *testing.T) {
			if selected == "credential_rotation" {
				t.Setenv("OPENAI_API_KEY", "")
				t.Setenv("AGENTPACK_PROXY_AUTH_JSON", authFile)
				t.Setenv("AGENTPACK_PROXY_TRANSPORT", "http")
			} else {
				t.Setenv("AGENTPACK_PROXY_TRANSPORT", selected)
			}
			args := []string{"--workspace", project, "--proxy", "--no-progress", "claude"}
			var expectedOutput []any
			var expectedRequests []map[string]any
			var expectedTransport []string
			var expectedTrace []map[string]any
			for _, engine := range []string{"go", "rust"} {
				if selected == "credential_rotation" {
					if err := os.WriteFile(authFile, []byte(`{"tokens":{"access_token":"synthetic-stale-access","account_id":"fixture"}}`), 0600); err != nil {
						t.Fatal(err)
					}
				}
				t.Setenv("AGENTPACK_STAGING_ROOT", t.TempDir())
				logs := t.TempDir()
				t.Setenv("AGENTPACK_PROXY_LOG_DIR", "  "+logs+"  ")
				t.Setenv("AGENTPACK_PROXY_LOG_PAYLOADS", "1")
				mu.Lock()
				mode, sent, transport = selected, nil, nil
				mu.Unlock()
				var output, diagnostics bytes.Buffer
				if engine == "go" {
					runner := cli.NewRunner()
					runner.Stdin, runner.Stdout, runner.Stderr = strings.NewReader(""), &output, &diagnostics
					code, err := runner.Execute(t.Context(), args)
					if err != nil || code != 0 {
						t.Fatalf("Go proxy: exit %d: %v: %s", code, err, diagnostics.String())
					}
					if state, _, err := paths.StagingProjectDir(project); err == nil {
						_ = paths.ReleaseStagingSelections(state)
					}
				} else {
					command := exec.CommandContext(t.Context(), rust, args...)
					command.Stdout, command.Stderr = &output, &diagnostics
					if err := command.Run(); err != nil {
						t.Fatalf("Rust proxy: %v: %s", err, diagnostics.String())
					}
				}
				out := normalize(t, output.String())
				trace := readProxyTrace(t, logs)
				mu.Lock()
				requests, used := sent, transport
				mu.Unlock()
				if len(requests) != 2 || requests[0]["model"] != "gpt-5.4" || requests[0]["service_tier"] != "priority" || requests[0]["instructions"] != "fixture" || requests[0]["prompt_cache_key"] != "fixture-session" {
					t.Fatalf("%s bad Codex request: %v", engine, requests)
				}
				if engine == "go" {
					expectedOutput, expectedRequests, expectedTransport = out, requests, used
					expectedTrace = trace
				} else if !reflect.DeepEqual(out, expectedOutput) || !reflect.DeepEqual(requests, expectedRequests) || !reflect.DeepEqual(used, expectedTransport) {
					t.Fatalf("proxy differs: Rust %v / %v / %v; Go %v / %v / %v", out, requests, used, expectedOutput, expectedRequests, expectedTransport)
				} else if !reflect.DeepEqual(trace, expectedTrace) {
					t.Fatalf("proxy diagnostics differ: Rust %v; Go %v", trace, expectedTrace)
				}
			}
			if goParityFixtureDir(t) != "" {
				files := make(map[string]string)
				for _, name := range []string{"agentpack.toml", "pack.lock"} {
					data, err := os.ReadFile(filepath.Join(project, name))
					if err != nil {
						t.Fatal(err)
					}
					files[name] = string(data)
				}
				recordGoParity(t, "proxy.json", map[string]any{"script": script, "files": files, "events": events, "output": expectedOutput, "requests": expectedRequests, "transport": expectedTransport})
			}
		})
	}
}

func readProxyTrace(t *testing.T, directory string) []map[string]any {
	t.Helper()
	var latest struct {
		Path      string
		StartedAt time.Time `json:"started_at"`
		PID       int
	}
	index, err := os.ReadFile(filepath.Join(directory, "latest.json"))
	if err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(index, &latest); err != nil || latest.PID <= 0 || latest.StartedAt.IsZero() || filepath.Dir(latest.Path) != directory {
		t.Fatalf("bad proxy diagnostics index: %s (%v)", index, err)
	}
	trace, err := os.ReadFile(latest.Path)
	if err != nil {
		t.Fatal(err)
	}
	for _, secret := range []string{"upstream-fixture-only", "downstream-fixture-only", "synthetic-stale-access", "agentpack-proxy-", "fixture-session", "Review fixture", "hello fixture", "fixture.md", "12345678"} {
		if bytes.Contains(trace, []byte(secret)) {
			t.Errorf("proxy trace retained private fixture data %q", secret)
		}
	}
	var events []map[string]any
	for _, line := range bytes.Split(bytes.TrimSpace(trace), []byte("\n")) {
		var event map[string]any
		if err := json.Unmarshal(line, &event); err != nil {
			t.Fatal(err)
		}
		if _, err := time.Parse(time.RFC3339Nano, fmt.Sprint(event["ts"])); err != nil {
			t.Fatal(err)
		}
		if elapsed, ok := event["elapsed_ms"].(float64); !ok || elapsed < 0 {
			t.Fatalf("bad proxy diagnostics elapsed time: %v", event)
		}
		for _, key := range []string{"ts", "elapsed_ms", "bind_addr", "error"} {
			delete(event, key)
		}
		events = append(events, event)
	}
	return events
}
