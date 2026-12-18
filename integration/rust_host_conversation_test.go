package integration

import (
	"bufio"
	"bytes"
	"context"
	"crypto/sha256"
	"database/sql"
	"encoding/base64"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"reflect"
	"runtime"
	"strings"
	"syscall"
	"testing"
	"time"
	"unicode/utf8"

	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/session"
	packSync "github.com/olegpustovit/agentpack/internal/sync"
)

func isolatedConversationHome(t *testing.T) string {
	t.Helper()
	root, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	// Workers and gateways discover native credentials independently of AGENTPACK_HOME.
	for _, key := range []string{"HOME", "USERPROFILE", "AGENTPACK_HOME", "AGENTPACK_COMPUTER_HOME", "AGENTPACK_STAGING_ROOT", "XDG_DATA_HOME", "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_STATE_HOME", "CODEX_HOME", "GROK_HOME", "CLAUDE_CONFIG_DIR", "CLAUDE_SECURESTORAGE_CONFIG_DIR", "CURSOR_CONFIG_DIR", "CURSOR_DATA_DIR", "CURSOR_HOME", "OPENCODE_CONFIG_DIR", "OPENCODE_HOME", "OPENCODE_STATE_DIR", "OPENCODE_DATA_DIR", "XDG_RUNTIME_DIR", "GEMINI_CLI_HOME", "APPDATA", "LOCALAPPDATA", "PI_CONFIG_DIR", "PI_CODING_AGENT_DIR", "OMP_HOME", "AGY_HOME", "ANTIGRAVITY_HOME", "GEMINI_HOME", "GH_CONFIG_DIR"} {
		dir := filepath.Join(root, key)
		if err := os.Mkdir(dir, 0700); err != nil {
			t.Fatal(err)
		}
		t.Setenv(key, dir)
		resolved, err := filepath.EvalSymlinks(os.Getenv(key))
		if err != nil || filepath.Dir(resolved) != root {
			t.Fatalf("unsafe test home for %s", key)
		}
	}
	return root
}

func conversationCall(t *testing.T, rec network.WorkerRecord, method, path string, body []byte) (int, []byte) {
	t.Helper()
	req, err := http.NewRequestWithContext(t.Context(), method, "http://"+rec.Address+path, bytes.NewReader(body))
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set("Authorization", "Bearer "+rec.Secret)
	if path == "/restart?when=idle" {
		req.Header.Set("Idempotency-Key", "wp06-deferred-restart")
	}
	if path == "/restart" {
		req.Header.Set("Idempotency-Key", "wp06-renew-agent-operation")
	}
	res, err := (&http.Client{Timeout: 2 * time.Second}).Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer res.Body.Close()
	data, err := io.ReadAll(res.Body)
	if err != nil {
		t.Fatal(err)
	}
	return res.StatusCode, data
}
func conversationWorker(t *testing.T, home, binary, root, harness string) network.WorkerRecord {
	t.Helper()
	owner := session.Actor{Kind: "browser", Node: "fixture-cancel-node", User: "owner@example.com", Incarnation: "owner-fixture"}
	launch := network.WorkerLaunch{Program: filepath.Join(root, "fixture"), Directory: root, Transport: "acp", Session: session.SessionInfo{Harness: harness, Transport: "acp", Directory: root, StartedBy: &owner}}
	id := startParityWorker(t, home, binary, launch)
	t.Cleanup(func() { _ = network.StopWorker(context.Background(), home, id) })
	rec, err := network.ReadWorkerRecord(home, id)
	if err != nil {
		t.Fatal(err)
	}
	return rec
}
func TestRustWorkerConversationGoParity(t *testing.T) {
	host := rustHost(t)
	lib := os.Getenv("AGENTPACK_RUST_DB")
	if lib == "" {
		t.Skip("set AGENTPACK_RUST_DB")
	}
	root := isolatedConversationHome(t)
	binary := installBrowserParity(t, root, host, lib)
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	t.Setenv("AGENTPACK_TEST_ACP", "1")
	fixture, err := filepath.Abs("../testdata/acp/full.jsonl")
	if err != nil {
		t.Fatal(err)
	}
	t.Setenv("AGENTPACK_TEST_ACP_FIXTURE", fixture)
	var workers []network.WorkerRecord
	for _, lane := range []struct{ name, program string }{{"go", ""}, {"rust", binary}} {
		home := filepath.Join(root, lane.name)
		seedWorkerCancellation(t, home)
		workers = append(workers, conversationWorker(t, home, lane.program, root, "opencode"))
	}
	image := []byte("\x89PNG\r\n\x1a\n" + "fixture")
	type observation struct {
		goParityHTTP
		Page []json.RawMessage `json:"page,omitempty"`
	}
	var observations []observation
	record := goParityFixtureDir(t) != ""
	compare := func(method, path string, data []byte) []byte {
		t.Helper()
		wantStatus, want := conversationCall(t, workers[0], method, path, data)
		status, got := conversationCall(t, workers[1], method, path, data)
		if status != wantStatus {
			t.Errorf("%s %s status %d want %d", method, path, status, wantStatus)
		}
		if !bytes.Equal(got, want) {
			a, b := bufio.NewScanner(bytes.NewReader(got)), bufio.NewScanner(bytes.NewReader(want))
			a.Buffer(nil, 4<<20)
			b.Buffer(nil, 4<<20)
			for line := 1; ; line++ {
				l, r := a.Scan(), b.Scan()
				if l != r {
					t.Errorf("%s: rows differ at %d: Rust %.160s Go %.160s", path, line, a.Bytes(), b.Bytes())
					break
				}
				if !l {
					break
				}
				if bytes.Equal(a.Bytes(), b.Bytes()) {
					continue
				}
				var x, y any
				if json.Unmarshal(a.Bytes(), &x) == nil && json.Unmarshal(b.Bytes(), &y) == nil {
					if event, ok := x.(map[string]any); ok && event["kind"] == "agent_configuration" {
						delete(event, "ts")
						delete(y.(map[string]any), "ts")
					}
					if reflect.DeepEqual(x, y) {
						continue
					}
				}
				t.Errorf("%s line %d: Rust %.300s Go %.300s", path, line, a.Bytes(), b.Bytes())
				break
			}
			if a.Err() != nil || b.Err() != nil {
				t.Fatal("bad fixture read")
			}
		}
		if record {
			item := observation{goParityHTTP: goParityHTTP{Method: method, Path: path, Status: wantStatus, Headers: []string{}}}
			if utf8.Valid(data) {
				item.Input = string(data)
			} else {
				item.InputB64 = base64.StdEncoding.EncodeToString(data)
			}
			switch {
			case method == "GET" && strings.HasPrefix(path, "/conversation"):
				item.Page = conversationReplayPage(t, want)
			case utf8.Valid(want):
				item.Body = []string{string(want)}
			default:
				item.BodyB64 = base64.StdEncoding.EncodeToString(want)
			}
			observations = append(observations, item)
		}
		return want
	}
	compare("GET", "/conversation", nil)
	compare("GET", "/conversation?since=11", nil)
	var uploaded struct{ Sha string }
	if err := json.Unmarshal(compare("POST", "/conversation/blobs", image), &uploaded); err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(compare("GET", "/blobs/"+uploaded.Sha, nil), image) {
		t.Fatal("wrong image")
	}
	for _, path := range []string{"prompt", "prompt/images", "permission", "elicitation", "revert", "config", "goal", "show"} {
		compare("POST", "/conversation/"+path, []byte("{}"))
	}
	compare("DELETE", "/conversation/queue/unknown", nil)
	compare("DELETE", "/conversation/crew-attempts/invalid", nil)
	attempt := "/conversation/crew-attempts/" + network.CrewAttemptID("fixture", 1)
	compare("DELETE", attempt, nil)
	compare("DELETE", attempt, nil)
	compare("PATCH", "/conversation/queue/unknown", []byte(`{"text":"edit"}`))
	compare("POST", "/conversation/queue/unknown/steer", nil)
	compare("PATCH", "/conversation/goal", []byte(`{"action":"resume"}`))
	compare("DELETE", "/conversation/goal", nil)
	compare("POST", "/conversation/show", []byte(`{"title":"Note","markdown":"body"}`))
	compare("POST", "/conversation/show", []byte(`{"title":"Note","html":{"title":"Note","height":100,"blob":"bad"}}`))
	compare("POST", "/conversation/show", []byte(fmt.Sprintf(`{"title":"Note","image":{"blob":%q}}`, uploaded.Sha)))
	compare("POST", "/conversation/cancel", []byte(`{"subagent":"missing-child"}`))
	compare("POST", "/conversation/config", []byte(`{"key":"model","value":"one"}`))
	compare("POST", "/conversation/goal", []byte(`{"objective":"proof","limits":{"turns":1}}`))
	compare("PATCH", "/conversation/goal", []byte(`{"action":"pause"}`))
	compare("DELETE", "/conversation/goal", nil)

	normal := observations
	observations = nil

	// Two entries fall outside the 4 MiB memory tail. A reconnect after the first recovers the second from SQLite.
	var stream bytes.Buffer
	payload := strings.Repeat("x", 900<<10)
	for i := 1; i <= 6; i++ {
		fmt.Fprintf(&stream, `{"seq":%d,"ts":10,"kind":"notice","payload":{"description":"%s"}}
`, i, payload)
	}
	large := filepath.Join(root, "eviction.jsonl")
	if err := os.WriteFile(large, stream.Bytes(), 0600); err != nil {
		t.Fatal(err)
	}
	t.Setenv("AGENTPACK_TEST_ACP_FIXTURE", large)
	workers[0] = conversationWorker(t, filepath.Join(root, "go"), "", root, "opencode")
	workers[1] = conversationWorker(t, filepath.Join(root, "rust"), binary, root, "opencode")
	if got := compare("GET", "/conversation", nil); bytes.Count(got, []byte(`"kind":"notice"`)) != 4 {
		t.Fatal("wrong tail length")
	}
	if got := compare("GET", "/conversation?since=1", nil); bytes.Count(got, []byte(`"kind":"notice"`)) != 5 {
		t.Fatal("incomplete SQLite replay")
	}
	recordGoParity(t, "conversation.json", normal)
	recordGoParity(t, "eviction.json", observations)
}

func TestRustWorkerConversationStoreGoParity(t *testing.T) {
	host := rustHost(t)
	lib := os.Getenv("AGENTPACK_RUST_DB")
	if lib == "" {
		t.Skip("set AGENTPACK_RUST_DB")
	}
	root := isolatedConversationHome(t)
	binary := installBrowserParity(t, root, host, lib)
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	t.Setenv("AGENTPACK_TEST_ACP", "1")
	fixture := filepath.Join(root, "store.jsonl")
	events := `{"seq":1,"ts":123456700,"kind":"prompt","payload":{"text":{"text":"start"}}}
{"seq":2,"ts":123456701,"kind":"agent_message_chunk","payload":{"text":{"text":"hel"}}}
{"seq":3,"ts":123456702,"kind":"agent_message_chunk","payload":{"text":{"text":"lo"}}}
{"seq":4,"ts":123456703,"kind":"agent_thought_chunk","payload":{"text":{"text":"deep"}}}
{"seq":5,"ts":123456704,"kind":"agent_thought_chunk","payload":{"text":{"text":" thought"}}}
{"seq":6,"ts":123456705,"kind":"subagent_update","payload":{"sessionId":"child-A","state":{"state":"running"},"title":"fixture"}}
{"seq":7,"ts":123456706,"kind":"usage_update","payload":{"used":123,"cost":{"amount":1.75,"currency":"USD"}}}
{"seq":8,"ts":123456707,"kind":"usage_update","payload":{"used":456,"cost":{"amount":2.5,"currency":"USD"}}}
{"seq":9,"ts":123456708,"kind":"turn_end","payload":{"stopReason":"end_turn","usage":{"inputTokens":123,"outputTokens":49,"thoughtTokens":2,"cachedReadTokens":11,"cachedWriteTokens":12},"_meta":{"modelId":"fixture-model"}}}`
	if err := os.WriteFile(fixture, []byte(events), 0600); err != nil {
		t.Fatal(err)
	}
	t.Setenv("AGENTPACK_TEST_ACP_FIXTURE", fixture)
	const stateSQL = `SELECT json_array(turns,input_tokens,output_tokens,cache_read_tokens,cache_write_tokens,cost_micros,model,
   (SELECT group_concat(json_extract(body,'$.payload.text.text'),'|') FROM (SELECT body FROM conversation_events WHERE session_id=s.id AND kind IN ('agent_message_chunk','agent_thought_chunk') ORDER BY seq)),
   (SELECT sum(agent_ms) FROM usage_hourly WHERE model='fixture-model'),json_extract(subagents,'$[0].id')) FROM sessions s WHERE id=?`
	var pages []json.RawMessage
	run := func(lane, program string) string {
		home := filepath.Join(root, lane)
		seedWorkerCancellation(t, home)
		worker := conversationWorker(t, home, program, root, "opencode")
		status, page := conversationCall(t, worker, "GET", "/conversation", nil)
		if status != 200 || bytes.Count(page, []byte(`"kind":"agent_message_chunk"`)) != 2 {
			t.Fatalf("%s lost live chunks", lane)
		}
		db, err := sql.Open("sqlite3", filepath.Join(home, "state.db"))
		if err != nil {
			t.Fatal(err)
		}
		defer db.Close()
		var state string
		err = db.QueryRowContext(t.Context(), stateSQL, worker.ID).Scan(&state)
		if err != nil {
			t.Fatal(err)
		}
		if lane == "go" && goParityFixtureDir(t) != "" {
			pages = conversationReplayPage(t, page)
		}
		return state
	}
	want := run("go", "")
	if got := run("rust", binary); got != want || !strings.Contains(got, "hello|deep thought") {
		t.Fatalf("stored conversation %s want %s", got, want)
	}
	recordGoParity(t, "worker.json", map[string]any{"events": events, "page": pages, "query": stateSQL, "state": json.RawMessage(want)})
}

func conversationReplayPage(t *testing.T, data []byte) []json.RawMessage {
	t.Helper()
	var page []json.RawMessage
	for _, line := range bytes.Split(bytes.TrimSpace(data), []byte("\n")) {
		var event map[string]json.RawMessage
		if err := json.Unmarshal(line, &event); err != nil {
			t.Fatal(err)
		}
		if string(event["kind"]) == `"agent_configuration"` {
			delete(event, "ts")
		}
		if len(event["payload"]) > 64<<10 {
			var payload map[string]any
			if err := json.Unmarshal(event["payload"], &payload); err != nil {
				t.Fatal(err)
			}
			text, ok := payload["description"].(string)
			if !ok {
				t.Fatal("unexpected large fixture event")
			}
			payload["description"] = fmt.Sprintf("sha256:%x", sha256.Sum256([]byte(text)))
			compact, err := json.Marshal(payload)
			if err != nil {
				t.Fatal(err)
			}
			event["payload"] = compact
		}
		body, err := json.Marshal(event)
		if err != nil {
			t.Fatal(err)
		}
		page = append(page, body)
	}
	return page
}

// Feed the same ACP update through Go's SDK replay agent and each real Rust harness recipe.
func writeACPFile(t *testing.T, path, data string) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(path), 0700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte(data), 0700); err != nil {
		t.Fatal(err)
	}
}

func seedTestAdapters(t *testing.T, home string) {
	t.Helper()
	for name, version := range map[string]string{"@agentclientprotocol/claude-agent-acp": "0.100.0", "@agentclientprotocol/codex-acp": "2.8.0"} {
		relative, bin := "node_modules/"+name, "adapter.js"
		tree := []mcp.NPMTreeEntry{{Path: relative, Version: version, Integrity: "sha512-fixture"}}
		spec := mcp.TreeSpec{Server: name + "@" + version, Package: name, Version: version, Registry: "https://registry.npmjs.org", Bin: bin, Tree: tree, TreeDigest: mcp.TreeDigest(tree)}
		slot := filepath.Join(home, "adapters", strings.NewReplacer("/", "_", "@", "_").Replace(name)+"@"+version)
		key := strings.TrimPrefix(spec.TreeDigest, mcp.TreeDigestPrefix)
		install := filepath.Join(slot, key)
		writeACPFile(t, filepath.Join(slot, key+".lock"), "")
		writeACPFile(t, filepath.Join(install, relative, bin), "fixture")
		digest := sha256.Sum256([]byte(fmt.Sprintf("%s/%s\x00true\x00%x\n", relative, bin, sha256.Sum256([]byte("fixture")))))
		writeACPFile(t, filepath.Join(install, ".agentpack-tree-complete"), fmt.Sprintf("%s\nfiles-sha256:%x\n", spec.TreeDigest, digest))
		payload, err := json.Marshal(spec)
		if err != nil {
			t.Fatal(err)
		}
		writeACPFile(t, filepath.Join(slot, "adapter.json"), string(payload))
	}
}

func TestRustGatewayClaudeLaunchHarnessesGoParity(t *testing.T) {
	host := rustHost(t)
	lib := os.Getenv("AGENTPACK_RUST_DB")
	if lib == "" || runtime.GOOS == "windows" {
		t.Skip("requires POSIX fake adapter and AGENTPACK_RUST_DB")
	}
	root := isolatedConversationHome(t)
	binary := installBrowserParity(t, root, host, lib)
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	fake := filepath.Join(root, "fixture")
	writeACPFile(t, fake, `#!/bin/sh
if [ "$1" = --version ]; then echo 2.0.0; exit 0; fi
case "$WP06_HARNESS" in
 codex) printf '%s' "$CODEX_HOME" > staged-codex ;;
 grok) printf '%s' "$GROK_HOME" > staged-grok ;;
 cursor) printf '%s' "$HOME" > staged-cursor ;;
 opencode) [ -n "$OPENCODE_CONFIG_CONTENT" ] || exit 14 ;;
esac
[ "$AGENTPACK_SESSION" = 1 ] && [ -z "$AGENTPACK_SESSION_ID$AGENTPACK_SESSION_WORKER" ] || exit 12
case "$1" in
 *claude-agent-acp*) case ",$AGENTPACK_SHARED_ENV," in *,CLAUDE_CODE_EXECUTABLE,*) ;; *) exit 13 ;; esac ;;
esac
while IFS= read -r line; do
 id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
 case "$line" in
 *'"method":"initialize"'*)
 case "$@" in
 *--add-dir*) result='{"protocolVersion":1,"agentCapabilities":{"loadSession":true},"_meta":{"jetbrains":{"air":{"goal":{"version":1,"controlMethod":"_session/goal","actions":["pause"]}}}}}' ;;
 *) result='{"protocolVersion":1,"agentCapabilities":{"loadSession":true},"authMethods":[{"id":"grok.com","name":"fake"}]}' ;;
 esac ;;
 *'"method":"_session/goal"'*)
 printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"01a00000-0000-7000-8000-000000000001","update":{"sessionUpdate":"session_info_update","_meta":{"jetbrains":{"air":{"goal":{"status":"paused","objective":"native goal"}}}}}}}'
 result='{}' ;;
 *'"method":"session/new"'*) result='{"sessionId":"01a00000-0000-7000-8000-000000000001"}' ;;
 *'"method":"session/load"'*) result='{"configOptions":[{"id":"model","type":"select","options":[{"value":"one"}],"currentValue":"default"}]}' ;;
 *'"method":"session/set_config_option"'*) result='{"configOptions":[{"id":"model","type":"select","options":[{"value":"one"}],"currentValue":"one"}]}' ;;
 *'"method":"session/prompt"'*'renewal fixture'*)
 printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32000,"message":"Authentication required"}}\n' "$id"
 continue ;;
 *'"method":"session/prompt"'*'lost session fixture'*)
 printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32002,"message":"Session not found"}}\n' "$id"
 continue ;;
 *'"method":"session/prompt"'*'network failure fixture'*)
 printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"01a00000-0000-7000-8000-000000000001","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"API Error: Connection error."}}}}'
 result='{"stopReason":"end_turn"}' ;;
 *'"method":"session/prompt"'*'metered goal'*)
 printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"01a00000-0000-7000-8000-000000000001","update":{"sessionUpdate":"usage_update","size":4096,"used":128,"cost":{"amount":0.4,"currency":"USD"}}}}'
 result='{"stopReason":"end_turn"}' ;;
 *'"method":"session/prompt"'*'edit fixture file'*)
 printf '%s' 'new file text long enough for compaction' > wp06-edit
 printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"01a00000-0000-7000-8000-000000000001","update":{"sessionUpdate":"tool_call","toolCallId":"edit","title":"edit","kind":"edit","status":"completed","rawInput":{"content":"new file text long enough for compaction"},"content":[{"type":"diff","path":"wp06-edit","oldText":"original","newText":"new file text long enough for compaction"}]}}}'
 result='{"stopReason":"end_turn"}' ;;
 *'"method":"session/prompt"'*'hold this prompt'*) held=$id; continue ;;
 *'"method":"_session/steering"'*)
 printf '{"jsonrpc":"2.0","id":%s,"result":{"outcome":"injected"}}\n' "$id"
 id=$held
 result='{"stopReason":"end_turn"}' ;;
 *'"method":"session/cancel"'*) id=$held; result='{"stopReason":"cancelled"}' ;;
 *'"method":"session/prompt"'*'goal proof'*)
 printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"01a00000-0000-7000-8000-000000000001","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"GOAL: met"}}}}'
 result='{"stopReason":"end_turn"}' ;;
 *'"method":"session/prompt"'*)
 case "$line" in
 *'crash this adapter'*) exit 7 ;;
 *'fixture prompt'*)
 case "$1" in *codex-acp*)
 printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"01a00000-0000-7000-8000-000000000001","update":{"sessionUpdate":"session_info_update","_meta":{"codex":{"error":{"willRetry":true,"message":"Reconnecting 1/5","codexErrorInfo":"rateLimitExceeded"}}}}}}'
 ;; esac ;;

 *'cursor form'*)
 printf '%s\n' '{"jsonrpc":"2.0","id":910,"method":"cursor/ask_question","params":{"toolCallId":"tool-Q","questions":[{"id":"one","prompt":"pick","options":[{"id":"a","label":"A"}]},{"id":"two","prompt":"pick two","allowMultiple":true,"options":[{"id":"b","label":"B"},{"id":"c","label":"C"}]}]}}'
 IFS= read -r reply
 case "$reply" in *'"selectedOptionIds":["a"]'*'"selectedOptionIds":["b","c"]'*) ;; *) exit 10 ;; esac
 printf '%s\n' '{"jsonrpc":"2.0","id":911,"method":"cursor/create_plan","params":{"toolCallId":"tool-P","plan":"A plan","todos":[]}}'
 IFS= read -r reply
 case "$reply" in *'"outcome":"accepted"'*) ;; *) exit 11 ;; esac
 printf '%s\n' '{"jsonrpc":"2.0","id":912,"method":"elicitation/create","params":{"mode":"url","elicitationId":"redirect","url":"https://example.invalid/fixture"}}'
 IFS= read -r reply
 case "$reply" in *'"action":"decline"'*) ;; *) exit 12 ;; esac
 ;;
 *'ask before acting'*)
 printf '%s\n' '{"jsonrpc":"2.0","id":900,"method":"session/request_permission","params":{"sessionId":"01a00000-0000-7000-8000-000000000001","toolCall":{"toolCallId":"tool-A","kind":"read","title":"check"},"options":[{"optionId":"allow","name":"Allow","kind":"allow_once"}]}}'
 IFS= read -r reply
 case "$line" in
 *'acting unknown'*) case "$reply" in *'"outcome":"cancelled"'*) ;; *) exit 8 ;; esac ;;
 *) case "$reply" in *'"optionId":"allow"'*) ;; *) exit 8 ;; esac ;;
 esac
 printf '%s\n' '{"jsonrpc":"2.0","id":901,"method":"elicitation/create","params":{"message":"choose","requestedSchema":{"type":"object","properties":{"color":{"type":"string"}}}}}'
 IFS= read -r reply
 case "$reply" in *'"color":"blue"'*) ;; *) exit 9 ;; esac
 ;;
 esac
 printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"01a00000-0000-7000-8000-000000000001","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"fixture answer"}}}}'
 result='{"stopReason":"end_turn"}' ;;
 *) result='{}' ;;
 esac
 printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$result"
done
`)
	if err := os.Symlink(fake, filepath.Join(root, "node")); err != nil {
		t.Fatal(err)
	}
	t.Setenv("PATH", root+string(os.PathListSeparator)+os.Getenv("PATH"))

	t.Setenv("CODEX_HOME", filepath.Join(os.Getenv("HOME"), ".codex"))
	t.Setenv("GROK_HOME", filepath.Join(os.Getenv("HOME"), ".grok"))
	writeACPFile(t, filepath.Join(os.Getenv("HOME"), ".grok", "auth.json"), "{}")
	t.Setenv("CODEX_CONFIG", fmt.Sprintf(`{"sqlite_home":%q}`, root))
	for _, key := range []string{"OPENCODE_PATH", "OMP_PATH", "CURSOR_AGENT_PATH", "GROK_PATH", "AGY_PATH", "CODEX_PATH", "CLAUDE_CODE_PATH"} {
		t.Setenv(key, fake)
	}
	fixture := filepath.Join(root, "replay.jsonl")
	writeACPFile(t, fixture, `{"seq":1,"ts":10,"kind":"agent_message_chunk","payload":{"text":{"text":"fixture answer"}}}`)
	t.Setenv("AGENTPACK_TEST_ACP_FIXTURE", fixture)
	goHome := filepath.Join(root, "go")
	seedWorkerCancellation(t, goHome)
	run := func(t *testing.T, rec network.WorkerRecord, gateway string) []string {
		t.Helper()
		prompt := []byte(`{"text":"fixture prompt"}`)
		if gateway == "" {
			if status, _ := conversationCall(t, rec, "POST", "/conversation/prompt", prompt); status != 200 {
				t.Fatalf("Go prompt: %d", status)
			}
		} else {
			req, err := http.NewRequestWithContext(t.Context(), "POST", gateway+"/api/sessions/"+rec.ID+"/conversation/prompt", bytes.NewReader(prompt))
			if err != nil {
				t.Fatal(err)
			}
			req.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "owner"})
			req.Header.Set("Origin", gateway)
			req.Header.Set("Content-Type", "application/json")
			res, err := (&http.Client{Timeout: 3 * time.Second}).Do(req)
			if err != nil {
				t.Fatal(err)
			}
			defer res.Body.Close()
			if res.StatusCode != 200 {
				t.Fatalf("gateway prompt: %d", res.StatusCode)
			}
		}
		deadline := time.Now().Add(2 * time.Second)
		for time.Now().Before(deadline) {
			_, history := conversationCall(t, rec, "GET", "/conversation", nil)
			scanner := bufio.NewScanner(bytes.NewReader(history))
			var steps []string
			for scanner.Scan() {
				var e struct {
					Kind    string
					Payload struct {
						Text       struct{ Text string }
						StopReason string
					}
				}
				if err := json.Unmarshal(scanner.Bytes(), &e); err != nil {
					t.Fatal(err)
				}
				switch e.Kind {
				case "prompt", "agent_message_chunk":
					steps = append(steps, e.Kind+" "+e.Payload.Text.Text)
				case "turn_end":
					return append(steps, e.Payload.StopReason)
				}
			}
			time.Sleep(10 * time.Millisecond)
		}
		t.Fatal("no turn end")
		return nil
	}
	t.Setenv("AGENTPACK_TEST_ACP", "")
	home := filepath.Join(root, "rust")
	seedWorkerCancellation(t, home)
	seedTestAdapters(t, home)
	writeACPFile(t, filepath.Join(home, "shared", "grok", "auth.json"), "{}")
	recording := goParityFixtureDir(t) != ""
	if recording {
		adapter, err := os.ReadFile(fake)
		if err != nil {
			t.Fatal(err)
		}
		recordGoParity(t, "adapter.json", []string{string(adapter)})
		recordGoParity(t, "adapters.json", captureStagingReplayTree(t, filepath.Join(home, "adapters"), "adapters", strings.NewReplacer()))
	}
	installProjectParityLibrary(t, root, "pm", filepath.Join(filepath.Dir(lib), rustParityLibraryName("pm")))
	harnesses := []string{"claude", "codex", "opencode", "cursor", "agy", "grok", "omp"}
	for _, harness := range harnesses {
		name := "harness_" + harness
		installProjectParityLibrary(t, root, name, filepath.Join(filepath.Dir(lib), rustParityLibraryName(name)))
	}
	gateway, _, _ := startManagedRust(t, binary, home)
	for _, harness := range harnesses {
		t.Run(harness, func(t *testing.T) {
			t.Setenv("AGENTPACK_TEST_ACP", "2")
			want := run(t, conversationWorker(t, goHome, "", root, harness), "")
			recordGoParity(t, "turn.json", want)
			if harness == "opencode" {
				asks := filepath.Join(root, "requests.jsonl")
				writeACPFile(t, asks, `{"seq":1,"ts":10,"kind":"permission_request","payload":{"requestId":"tool-A","tool":"read","summary":"check","options":[{"id":"allow","label":"Allow"}]}}
{"seq":2,"ts":11,"kind":"elicitation","payload":{"elicitationId":"color","prompt":"choose","choices":["blue","green"]}}`)
				t.Setenv("AGENTPACK_TEST_ACP_FIXTURE", asks)
				checkLiveAgent(t, conversationWorker(t, goHome, "", root, harness), harness, true, "go-controls")
			}
			t.Setenv("AGENTPACK_TEST_ACP", "")
			t.Setenv("WP06_HARNESS", harness)
			rec := conversationWorker(t, home, binary, root, harness)
			got := run(t, rec, "http://"+gateway.Address)
			if !reflect.DeepEqual(got, want) {
				t.Fatalf("turn: %q, want %q", got, want)
			}
			path := filepath.Join(home, "network", "sessions", rec.ID, "environment")
			var stamp network.Environment
			data, err := os.ReadFile(path)
			if err != nil || json.Unmarshal(data, &stamp) != nil || stamp.Stamp == "" || !strings.Contains(stamp.Binary, filepath.Base(binary)) || stamp.Digest != fmt.Sprintf("%x", sha256.Sum256(nil)) {
				t.Fatalf("invalid launch fingerprint: %v", err)
			}
			if harness == "codex" || harness == "grok" || harness == "cursor" {
				staged, err := os.ReadFile(filepath.Join(root, "staged-"+harness))
				if err != nil || !filepath.IsAbs(string(staged)) || string(staged) == os.Getenv("HOME") {
					t.Fatal("missing staged harness home")
				}
				if harness != "cursor" {
					paths := []string{"sessions"}
					if harness == "codex" {
						paths = append(paths, "history.jsonl", "archived_sessions", "thread-writer-locks")
					}
					for _, name := range paths {
						src, a := os.Stat(filepath.Join(os.Getenv("HOME"), "."+harness, name))
						dst, b := os.Stat(filepath.Join(string(staged), name))
						if a != nil || b != nil || !os.SameFile(src, dst) {
							t.Fatalf("staged %s does not share native %s", harness, name)
						}
					}
				}
			}
			if harness == "codex" {
				_, history := conversationCall(t, rec, "GET", "/conversation", nil)
				if !bytes.Contains(history, []byte(`"kind":"retry_status"`)) || !bytes.Contains(history, []byte(`"title":"Rate limited"`)) {
					t.Fatal("missing Codex retry status")
				}
				checkCodexRecovery(t, root, rec)
			}
			if harness == "agy" {
				t.Setenv("AGENTPACK_LIB_HARNESS_AGY", filepath.Join(t.TempDir(), "unavailable-library"))
				t.Setenv("AGENTPACK_HOME", goHome)
				realGo := conversationWorker(t, goHome, "", root, harness)
				run(t, realGo, "")
				checkLiveAgent(t, realGo, harness, false, "go-controls")
				checkLiveAgent(t, rec, harness, false, "")
			}
			if harness == "opencode" || harness == "claude" {
				checkLiveAgent(t, rec, harness, false, "rust-controls")
			}
			if harness == "cursor" {
				checkLiveAgent(t, rec, harness, false, "rust-controls")
				checkDeadWorker(t, home, binary, root, rec)
			}
		})
	}
}

func TestRustGatewayConversationGoParity(t *testing.T) {
	host := rustHost(t)
	lib := os.Getenv("AGENTPACK_RUST_DB")
	if lib == "" || runtime.GOOS == "windows" {
		t.Skip("requires managed Unix gateway fixture and AGENTPACK_RUST_DB")
	}
	root := isolatedConversationHome(t)
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")

	fixture, err := filepath.Abs("../testdata/acp/full.jsonl")
	if err != nil {
		t.Fatal(err)
	}
	t.Setenv("AGENTPACK_TEST_ACP_FIXTURE", fixture)
	t.Setenv("AGENTPACK_TEST_ACP", "1")
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	seedWorkerCancellation(t, goHome)
	recording := goParityFixtureDir(t) != ""
	group := "live-file"
	observations := make(map[string][]goParityHTTP)
	var setup []string
	proofs := make(map[string]any)
	if recording {
		store := openCrewThreadStore(t, goHome)
		setup = goParitySeedRows(t, store.DB, "sessions", "id,node_id,name,directory,folder_id,harness,mode,transport,started_by,state,conversation_state,account_private,archived_at")
		if err := store.Close(); err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() {
			if !t.Failed() {
				recordGoParity(t, "conversation.json", map[string]any{"sql": setup, "http": observations, "proofs": proofs})
			}
		})
	}
	binary := installBrowserParity(t, root, host, lib)
	g, r := startCrewThreadParityBinary(t, goHome, rustHome, binary)
	gw := conversationWorker(t, goHome, "", root, "opencode")
	rw := conversationWorker(t, rustHome, binary, root, "opencode")
	file := filepath.Join(root, "chat.md")
	if err := os.WriteFile(file, []byte("fixture file"), 0600); err != nil {
		t.Fatal(err)
	}
	call := func(node network.NodeRecord, id, who, method, path, body string) (int, string) {
		t.Helper()
		origin := "http://" + node.Address
		req, err := http.NewRequestWithContext(t.Context(), method, origin+"/api/sessions/"+id+path, strings.NewReader(body))
		if err != nil {
			t.Fatal(err)
		}
		req.AddCookie(&http.Cookie{Name: "agentpack_session", Value: who})
		req.Header.Set("Origin", origin)
		if path == "/conversation/prompt" || path == "/conversation/prompt/images" {
			key := "wp06-prompt-operation"
			if strings.HasSuffix(path, "/images") {
				key += "-images"
			}
			req.Header.Set("Idempotency-Key", key)
			req.Header.Set("X-Agentpack-From", `{"session":"session-spoof","task":"t_abcdefgh12345678"}`)
		}
		res, err := (&http.Client{Timeout: 4 * time.Second}).Do(req)
		if err != nil {
			t.Fatal(err)
		}
		defer res.Body.Close()
		capture := func(response string) {
			if !recording || node.Address != g.Address {
				return
			}
			headers := map[string]string{"Origin": "$ORIGIN", "Cookie": "agentpack_session=" + who}
			for _, field := range []string{"Idempotency-Key", "X-Agentpack-From"} {
				if value := req.Header.Get(field); value != "" {
					headers[field] = value
				}
			}
			replace := strings.NewReplacer(gw.ID, "$SESSION", root, "$ROOT", url.QueryEscape(root), "$QUERYROOT")
			path := "/api/sessions/" + id + path
			if strings.HasPrefix(group, "live-") {
				path = replace.Replace(path)
			} else {
				path = strings.ReplaceAll(path, root, "$ROOT")
			}
			step := goParityHTTP{Method: method, Path: path, Status: res.StatusCode, Request: headers,
				Headers: []string{res.Header.Get("Content-Type"), res.Header.Get("Content-Security-Policy"), res.Header.Get("Content-Disposition")}}
			if utf8.ValidString(body) {
				step.Input = body
			} else {
				step.InputB64 = base64.StdEncoding.EncodeToString([]byte(body))
			}
			if utf8.ValidString(response) {
				step.Body = []string{response}
			} else {
				step.BodyB64 = base64.StdEncoding.EncodeToString([]byte(response))
			}
			observations[group] = append(observations[group], step)
		}
		if strings.Contains(path, "view=html") && res.StatusCode == 200 {
			if res.Header.Get("Content-Type") != "text/html; charset=utf-8" || !strings.Contains(res.Header.Get("Content-Security-Policy"), "sandbox allow-scripts;") || res.Header.Get("Content-Disposition") != "inline" {
				t.Fatal("wrong HTML policy")
			}
		}
		if strings.Contains(path, "stream=1") && res.StatusCode == 200 {
			if res.Header.Get("Content-Type") != "text/event-stream" {
				t.Fatal("wrong SSE type")
			}
			scanner := bufio.NewScanner(res.Body)
			if !scanner.Scan() {
				t.Fatal("missing cursor")
			}
			capture(scanner.Text())
			return res.StatusCode, scanner.Text()
		}
		data, err := io.ReadAll(res.Body)
		if err != nil {
			t.Fatal(err)
		}
		capture(string(data))
		return res.StatusCode, string(data)
	}
	compare := func(who, method, path, body string, status int) string {
		t.Helper()
		s, want := call(g, gw.ID, who, method, path, body)
		code, got := call(r, rw.ID, who, method, path, body)
		var a, b any
		if s != status || code != s || got != want && (json.Unmarshal([]byte(got), &a) != nil || json.Unmarshal([]byte(want), &b) != nil || !reflect.DeepEqual(a, b)) {
			t.Errorf("%s %s: Rust %d %.150s Go %d %.150s", method, path, code, got, s, want)
		}
		return want
	}
	if compare("owner", "GET", "/conversation?stream=1&since=4", "", 200) != "id: 5" {
		t.Error("SSE cursor")
	}
	if compare("owner", "GET", "/conversation/file?path="+url.QueryEscape(file), "", 200) != "fixture file" {
		t.Error("file contents")
	}
	compare("member", "GET", "/conversation/file?path="+url.QueryEscape(file), "", 403)
	compare("owner", "GET", "/conversation/file?path="+url.QueryEscape(filepath.Join(root, ".hidden.md")), "", 404)
	group = "live-blobs"
	image := "\x89PNG\r\n\x1a\nfixture"
	sha := fmt.Sprintf("%x", sha256.Sum256([]byte(image)))
	compare("owner", "GET", "/blobs/"+sha+"/held", "", 200)
	compare("owner", "POST", "/conversation/blobs", image, 200)
	compare("owner", "GET", "/blobs/"+sha+"/held", "", 200)
	if compare("owner", "GET", "/blobs/"+sha, "", 200) != image {
		t.Error("image contents")
	}
	html := "<!doctype html>\n<html><!-- comment --><head title='>'><title>demo</title>"
	htmlSHA := fmt.Sprintf("%x", sha256.Sum256([]byte(html)))
	compare("owner", "POST", "/conversation/blobs", html, 200)
	if !strings.Contains(compare("owner", "GET", "/blobs/"+htmlSHA+"?view=html", "", 200), "<head title='>'><script>") {
		t.Fatal("missing HTML bridge")
	}
	compare("owner", "GET", "/blobs/"+sha+"?view=html", "", 415)
	group = "live-controls"
	compare("owner", "PATCH", "/conversation/queue/unknown", `{"text":"edit"}`, 404)
	compare("owner", "POST", "/conversation/queue/unknown/steer", "", 404)
	compare("owner", "POST", "/conversation/config", "{}", 400)
	compare("owner", "POST", "/conversation/message", "{}", 400)
	compare("owner", "POST", "/conversation/message", `{"kind":"status","task":"t_abcdefgh12345678","from_session":"session-sender"}`, 200)
	compare("owner", "POST", "/conversation/message", `{"kind":"cancel","task":"t_abcdefgh12345678","from_session":"session-sender"}`, 410)
	compare("owner", "POST", "/conversation/revert", "{}", 409)
	compare("owner", "POST", "/conversation/goal", "{}", 400)
	compare("owner", "PATCH", "/conversation/goal", `{"action":"pause"}`, 404)
	compare("owner", "DELETE", "/conversation/goal", "", 404)
	group = "starting"
	const starting = "session-cancel-missing"
	gw.ID, rw.ID = starting, starting
	dbs := map[string]*sql.DB{"Go": openCrewThreadStore(t, goHome).DB, "Rust": openCrewThreadStore(t, rustHome).DB}
	for _, db := range dbs {
		if _, err := db.Exec("UPDATE sessions SET conversation_state='starting',ended_at=0 WHERE id=?", starting); err != nil {
			t.Fatal(err)
		}
	}
	if compare("owner", "GET", "/blobs/"+sha, "", 200) != image {
		t.Fatal("missing local blob reuse")
	}
	if recording {
		proofs["shared_blob"] = map[string]any{"digest": sha, "data": []byte(image)}
	}
	compare("owner", "POST", "/conversation/config", `{"key":"model","value":"one"}`, 200)
	for range 2 {
		compare("owner", "POST", "/conversation/prompt", `{"text":" first   prompt "}`, 200)
	}
	compare("owner", "POST", "/conversation/prompt/images", fmt.Sprintf(`{"text":"look","images":[{"sha":%q,"name":"photo.png"}]}`, sha), 200)
	compare("owner", "DELETE", "/conversation/queue/wp06-prompt-operation", "", 404)
	ask := `{"kind":"ask","task":"t_abcdefgh12345678","from_session":"session-sender","operation":"wp06-starting-task","text":"fixture ask"}`
	compare("owner", "POST", "/conversation/message", ask, 200)
	compare("owner", "POST", "/conversation/message", ask, 200)
	cancel := `{"kind":"cancel","task":"t_abcdefgh12345678","from_session":"session-sender"}`
	compare("owner", "POST", "/conversation/message", cancel, 200)
	compare("owner", "POST", "/conversation/message", cancel, 409)
	reply := `{"kind":"reply","task":"t_wp06reply1234567","from_session":"session-sender","operation":"wp06-starting-reply","state":"completed","text":"fixture reply"}`
	compare("owner", "POST", "/conversation/message", reply, 410)
	for _, db := range dbs {
		if _, err := db.Exec(`INSERT INTO agent_tasks(id,role,from_session,to_session,state,created_at,updated_at) VALUES ('t_wp06reply1234567','out',?,'session-sender','submitted',1,1)`, starting); err != nil {
			t.Fatal(err)
		}
	}
	compare("owner", "POST", "/conversation/message", `{"kind":"status","task":"t_wp06reply1234567","from_session":"session-sender","text":"running"}`, 200)
	for range 2 {
		compare("owner", "POST", "/conversation/message", reply, 200)
	}
	for host, db := range dbs {
		var received int
		err := db.QueryRow(`SELECT count(*) FROM agent_tasks a
            JOIN conversation_events c ON c.session_id=a.from_session
            WHERE a.id='t_wp06reply1234567' AND a.state='completed' AND a.result='fixture reply'
            AND json_extract(c.body,'$.payload.from.task')=a.id AND json_extract(c.body,'$.payload.from.state')=a.state`).Scan(&received)
		if err != nil || received != 1 {
			t.Fatalf("reply metadata on %s: %d, %v", host, received, err)
		}
		if recording && host == "Go" {
			proofs["replies"] = received
		}
		var title, model string
		var seq, spoof, removed int
		err = db.QueryRow(`SELECT title,last_seq,json_extract(wanted_config,'$.model'),
            (SELECT count(*) FROM conversation_events WHERE session_id=id AND json_extract(body,'$.payload.from.session')='session-spoof'),
            (SELECT count(*) FROM conversation_events WHERE session_id=id AND kind='dequeued_prompt' AND json_extract(body,'$.payload.queueId')='wp06-starting-task')
            FROM sessions WHERE id=?`, starting).Scan(&title, &seq, &model, &spoof, &removed)
		if err != nil || title != "first prompt" || model != "one" || seq != 5 || spoof != 0 || removed != 1 {
			t.Fatalf("%s: starting prompt metadata %d events, %d forged, title=%t, config=%t, err=%v", host, seq, spoof, title == "first prompt", model == "one", err)
		}
		if recording && host == "Go" {
			proofs["starting"] = []any{title, seq, model, spoof, removed}
		}
	}
	group = "closed"
	// Retried operations on a stopped chat must not start another worker.
	for _, db := range dbs {
		if _, err := db.Exec("UPDATE sessions SET ended_at=10,closed_at=10,conversation_state='idle' WHERE id=?", starting); err != nil {
			t.Fatal(err)
		}
		if _, err := db.Exec("UPDATE agent_tasks SET state='working',result='' WHERE id='t_wp06reply1234567'"); err != nil {
			t.Fatal(err)
		}
	}
	compare("owner", "POST", "/conversation/prompt", `{"text":" first   prompt "}`, 200)
	compare("owner", "POST", "/conversation/prompt/images", fmt.Sprintf(`{"text":"look","images":[{"sha":%q,"name":"photo.png"}]}`, sha), 200)
	compare("owner", "POST", "/conversation/message", reply, 409)
	for host, db := range dbs {
		var received int
		err := db.QueryRow(`SELECT count(*) FROM agent_tasks a
            JOIN sessions s ON a.from_session=s.id
            WHERE a.id='t_wp06reply1234567' AND a.state='completed' AND a.result='fixture reply'
            AND s.ended_at<>0 AND s.closed_at<>0 AND s.last_seq=5`).Scan(&received)
		if err != nil || received != 1 {
			t.Fatalf("closed reply on %s: %v", host, err)
		}
		if recording && host == "Go" {
			proofs["closed"] = received
		}
	}
}

func checkCodexRecovery(t *testing.T, root string, worker network.WorkerRecord) {
	t.Helper()
	const thread = "01a00000-0000-7000-8000-000000000001"
	dir := filepath.Join(root, "HOME", ".codex", "sessions", "2026", "12", "17")
	if err := os.MkdirAll(dir, 0700); err != nil {
		t.Fatal(err)
	}
	name := "rollout-fixture-" + thread + ".jsonl"
	file := filepath.Join(dir, name)
	tooLong := strings.Repeat("a", 1<<20+1)
	original := []byte(fmt.Sprintf(`{"type":"response_item","payload":{"type":"function_call","arguments":%q,"id":"unchanged"}}
{"type":"compacted","payload":{"replacement_history":[{"type":"custom_tool_call","input":%q},{"type":"function_call_output","output":%q}]}}
`, tooLong, tooLong, tooLong))
	if err := os.WriteFile(file, original, 0600); err != nil {
		t.Fatal(err)
	}
	index := func(name string, statements []string) *sql.DB {
		db, err := sql.Open("sqlite3", filepath.Join(root, name+".sqlite"))
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { _ = db.Close() })
		for _, s := range statements {
			if _, err := db.ExecContext(t.Context(), s); err != nil {
				t.Fatal(err)
			}
		}
		return db
	}
	state := index("state_5", []string{"CREATE TABLE threads(id TEXT,rollout_path TEXT)", fmt.Sprintf("INSERT INTO threads VALUES ('%s','/gone/sessions/2026/12/17/%s')", thread, name)})
	projection := index("thread_history_1", []string{"CREATE TABLE thread_items(thread_id TEXT)", "CREATE TABLE thread_realtime_items(thread_id TEXT)", "CREATE TABLE thread_turns(thread_id TEXT)", "CREATE TABLE thread_history_projection_state(thread_id TEXT,next_rollout_byte_offset INTEGER)", fmt.Sprintf("INSERT INTO thread_history_projection_state VALUES ('%s',1),('other',2)", thread)})
	if status, _ := conversationCall(t, worker, "POST", "/conversation/prompt", []byte(`{"text":"crash this adapter"}`)); status != 200 {
		t.Fatal(status)
	}
	deadline := time.Now().Add(3 * time.Second)
	for {
		_, events := conversationCall(t, worker, "GET", "/conversation", nil)
		if bytes.Contains(events, []byte("Recovered Codex conversation history")) {
			break
		}
		if time.Now().After(deadline) {
			t.Fatal("missing repair notice")
		}
		time.Sleep(10 * time.Millisecond)
	}
	after, err := os.ReadFile(file)
	if err != nil || len(after) != len(original) || bytes.Count(after, []byte("Oversized tool input")) != 2 || bytes.Count(after, []byte(tooLong)) != 1 || bytes.Index(after, []byte("unchanged")) != bytes.Index(original, []byte("unchanged")) {
		t.Fatal("recovery altered offsets or outputs")
	}
	backups, err := filepath.Glob(file + ".*.jsonl-backup")
	if err != nil || len(backups) != 1 {
		t.Fatal("missing recovery backup")
	}
	if saved, err := os.ReadFile(backups[0]); err != nil || !bytes.Equal(saved, original) {
		t.Fatal("incomplete backup")
	}
	var path, remaining string
	if err := state.QueryRowContext(t.Context(), "SELECT rollout_path FROM threads").Scan(&path); err != nil || path != file {
		t.Fatalf("stale path %s: %v", path, err)
	}
	if err := projection.QueryRowContext(t.Context(), "SELECT group_concat(thread_id) FROM thread_history_projection_state").Scan(&remaining); err != nil || remaining != "other" {
		t.Fatal("wrong projection reset")
	}
}

func checkLiveAgent(t *testing.T, rec network.WorkerRecord, harness string, replay bool, label string) {
	t.Helper()
	var controls *harnessControlRecorder
	if harness != "opencode" || replay {
		controls = recordHarnessControls(t, label)
	}
	send := func(method, path, data string, want int) map[string]any {
		t.Helper()
		status, result := conversationCall(t, rec, method, "/conversation/"+path, []byte(data))
		// Go publishes turn_end before it releases the prompt lock.
		deadline := time.Now().Add(time.Second)
		for path == "revert" && status == http.StatusConflict && strings.TrimSpace(string(result)) == "a turn is running" && time.Now().Before(deadline) {
			time.Sleep(10 * time.Millisecond)
			status, result = conversationCall(t, rec, method, "/conversation/"+path, []byte(data))
		}
		if status != want {
			t.Fatalf("%s: %d want %d", path, status, want)
		}
		controls.http(t, method, "/conversation/"+path, data, status, result)
		var payload map[string]any
		if status == 200 {
			if err := json.Unmarshal(result, &payload); err != nil {
				t.Fatal(err)
			}
		}
		return payload
	}
	var through int64
	wait := func(kind string) map[string]any {
		t.Helper()
		deadline := time.Now().Add(2 * time.Second)
		for time.Now().Before(deadline) {
			_, data := conversationCall(t, rec, "GET", fmt.Sprintf("/conversation?since=%d", through), nil)
			scan := bufio.NewScanner(bytes.NewReader(data))
			for scan.Scan() {
				var e struct {
					Seq     int64
					Kind    string
					Payload map[string]any
				}
				if err := json.Unmarshal(scan.Bytes(), &e); err != nil {
					t.Fatal(err)
				}
				through = e.Seq
				if e.Kind == kind {
					controls.event(t, kind, e.Payload)
					return e.Payload
				}
			}
			time.Sleep(10 * time.Millisecond)
		}
		t.Fatalf("missing %s after %d", kind, through)
		return nil
	}
	if !replay {
		wait("turn_end")
	}
	if harness == "agy" {
		send("POST", "prompt", `{"text":"edit fixture file"}`, 200)
		wait("turn_end")
		if send("POST", "revert", `{"turn":2}`, 200)["reverted"] != float64(1) {
			t.Fatal("wrong file count")
		}
		content, err := os.ReadFile(filepath.Join(filepath.Dir(os.Getenv("HOME")), "wp06-edit"))
		if err != nil || string(content) != "original" {
			t.Fatal("revert lost the original file")
		}
		send("POST", "prompt", `{"text":"network failure fixture"}`, 200)
		if wait("notice")["description"] != "Retrying in 30s (1 of 3)." {
			t.Fatal("network retry was not scheduled")
		}
		send("POST", "goal", `{"objective":"native goal"}`, 200)
		if wait("goal_update")["engine"] != "native" {
			t.Fatal("missing AIR goal support")
		}
		wait("turn_end")
		send("PATCH", "goal", `{"action":"pause"}`, 200)
		if wait("goal_update")["state"] != "paused" {
			t.Fatal("agent did not confirm pause")
		}
		send("DELETE", "goal", "", 200)
		send("POST", "prompt", `{"text":"renewal fixture"}`, 200)
		if notice := wait("notice"); notice["code"] != "auth_required" || notice["harness"] != "agy" {
			t.Fatal("missing actionable sign-in notice")
		}
		wait("turn_end")
		status, body := conversationCall(t, rec, "POST", "/restart", nil)
		if status != 200 {
			t.Fatalf("restart: %d", status)
		}
		controls.http(t, "POST", "/restart", "", status, body)
		if text := wait("prompt")["text"].(map[string]any)["text"]; text != "Your sign-in stopped working during your last turn and has been renewed. Continue where you left off." {
			t.Fatal("renewed sign-in did not continue the failed turn")
		}
		wait("turn_end")
		send("POST", "prompt", `{"text":"lost session fixture"}`, 200)
		wait("turn_end")
		if wait("notice")["title"] != "The agent stopped unexpectedly" {
			t.Fatal("missing lost-session restart")
		}
		wait("agent_configuration")
		send("POST", "prompt", `{"text":"hold this prompt"}`, 200)
		wait("prompt")
		status, body = conversationCall(t, rec, "POST", "/restart?when=idle", nil)
		if status != 200 || !bytes.Contains(body, []byte(`"deferred":true`)) {
			t.Fatalf("restart cut off an active turn: %d", status)
		}
		controls.http(t, "POST", "/restart?when=idle", "", status, body)
		send("POST", "cancel", "", 200)
		if wait("turn_end")["stopReason"] != "cancelled" {
			t.Fatal("turn lost before deferred restart")
		}
		wait("agent_configuration")
		return
	}
	if harness == "cursor" {
		send("POST", "prompt", `{"text":"cursor form"}`, 200)
		for _, value := range []string{"a", `["b","c"]`, "Accept plan", "decline"} {
			ask := wait("elicitation")
			answer, err := json.Marshal(map[string]any{"elicitation_id": ask["elicitationId"], "value": value})
			if err != nil {
				t.Fatal(err)
			}
			send("POST", "elicitation", string(answer), 200)
		}
		if wait("turn_end")["stopReason"] != "end_turn" {
			t.Fatal("Cursor did not receive question and plan responses")
		}
		return
	}
	if harness == "claude" {
		send("POST", "prompt", `{"text":"hold this prompt"}`, 200)
		wait("prompt")
		id := send("POST", "prompt", `{"text":"steer me"}`, 200)["queued"].(string)
		send("POST", "queue/"+id+"/steer", "", 200)
		if wait("prompt")["steered"] != true {
			t.Fatal("steered prompt was not injected")
		}
		wait("turn_end")
		send("POST", "goal", `{"objective":"goal proof"}`, 200)
		if wait("goal_update")["state"] != "active" || wait("goal_update")["state"] != "met" {
			t.Fatal("goal verdict lost")
		}
		send("DELETE", "goal", "", 200)
		wait("goal_update")
		send("POST", "goal", `{"objective":"metered goal","limits":{"tokens":128}}`, 200)
		wait("goal_update")
		if wait("goal_update")["last_reason"] != "token limit reached" {
			t.Fatal("goal exceeded token limit")
		}
		send("POST", "goal", `{"objective":"hold this prompt"}`, 200)
		wait("prompt")
		send("POST", "cancel", "", 200)
		if wait("goal_update")["state"] != "paused" || wait("turn_end")["stopReason"] != "cancelled" {
			t.Fatal("goal not paused on cancellation")
		}
		return
	}
	for _, choice := range []string{"allow", "unknown"} {
		send("POST", "prompt", fmt.Sprintf(`{"text":"ask before acting %s"}`, choice), 200)
		permission := wait("permission_request")["requestId"]
		key := send("POST", "prompt", `{"text":"queue me"}`, 200)["queued"].(string)
		send("PATCH", "queue/"+key, `{"text":"edited"}`, 200)
		send("DELETE", "queue/"+key, "", 200)
		send("POST", "permission", `{"request_id":"stale","option_id":"allow"}`, 409)
		answer := fmt.Sprintf(`{"request_id":%q,"option_id":%q}`, permission, choice)
		send("POST", "permission", answer, 200)
		send("POST", "permission", answer, 409)
		question := wait("elicitation")["elicitationId"]
		reply := fmt.Sprintf(`{"elicitation_id":%q,"value":"blue"}`, question)
		send("POST", "elicitation", reply, 200)
		send("POST", "elicitation", reply, 409)
		if wait("turn_end")["stopReason"] != "end_turn" {
			t.Fatal("wrong permission result")
		}
	}
	if replay {
		return
	}
	controls = recordHarnessControls(t, "restart-controls")
	send("POST", "config", `{"key":"model","value":"one"}`, 200)
	send("POST", "prompt", `{"text":"crash this adapter"}`, 200)
	wait("agent_exit")
	config := wait("agent_configuration")
	if config["configOptions"].([]any)[0].(map[string]any)["currentValue"] != "one" {
		t.Fatal("saved model was lost on reload")
	}
	wait("queued_prompt")
	if wait("turn_end")["stopReason"] != "end_turn" {
		t.Fatal("lost turn did not resume")
	}
}

func checkDeadWorker(t *testing.T, home, binary, root string, worker network.WorkerRecord) {
	t.Helper()
	status, _ := conversationCall(t, worker, "POST", "/conversation/prompt", []byte(`{"text":"hold this prompt"}`))
	if status != 200 {
		t.Fatal(status)
	}
	store := openCrewThreadStore(t, home)
	info, err := session.StoredSession(t.Context(), store.Reader, worker.ID)
	if err != nil {
		t.Fatal(err)
	}
	var seq int64
	if err := store.Reader.QueryRowContext(t.Context(), "SELECT last_seq FROM sessions WHERE id=?", worker.ID).Scan(&seq); err != nil {
		t.Fatal(err)
	}
	if err := store.Close(); err != nil {
		t.Fatal(err)
	}
	if info.AgentSessionID != "01a00000-0000-7000-8000-000000000001" || info.ConversationState != "working" {
		t.Fatal("missing interrupted session checkpoint")
	}
	proc, err := os.FindProcess(worker.PID)
	if err != nil {
		t.Fatal(err)
	}
	defer proc.Release()
	if err := proc.Kill(); err != nil {
		t.Fatal(err)
	}
	info.ConversationState = "starting"
	launch := network.WorkerLaunch{Session: info, Transport: "acp", Directory: root, Program: filepath.Join(root, "fixture")}
	deadline := time.Now().Add(time.Second)
	for time.Now().Before(deadline) {
		if err := proc.Signal(syscall.Signal(0)); err != nil {
			break
		}
		time.Sleep(10 * time.Millisecond)
	}
	id := startParityWorker(t, home, binary, launch)
	if id != worker.ID {
		t.Fatal("resume broke session identity")
	}
	next, err := network.ReadWorkerRecord(home, id)
	if err != nil || next.PID == worker.PID {
		t.Fatal("worker was not replaced")
	}
	deadline = time.Now().Add(2 * time.Second)
	for time.Now().Before(deadline) {
		_, page := conversationCall(t, next, "GET", fmt.Sprintf("/conversation?since=%d", seq), nil)
		if bytes.Contains(page, []byte("Continue where you left off.")) && bytes.Contains(page, []byte("fixture answer")) {
			return
		}
		time.Sleep(20 * time.Millisecond)
	}
	t.Fatal("the interrupted turn never resumed")
}

func TestRustWorkerSelectedEnvironmentGoParity(t *testing.T) {
	host, db, pm := rustHost(t), os.Getenv("AGENTPACK_RUST_DB"), os.Getenv("AGENTPACK_RUST_PM")
	if runtime.GOOS == "windows" || db == "" || pm == "" {
		t.Skip("requires POSIX fake adapter and the DB and PM libraries")
	}
	root := isolatedConversationHome(t)
	binary := installBrowserParity(t, root, host, db)
	installProjectParityLibrary(t, root, "pm", pm)
	targets := []harness.Target{harness.Codex, harness.Cursor, harness.OpenCode, harness.OMP, harness.Grok, harness.Agy}
	for _, target := range append(targets, harness.Claude) {
		name := "harness_" + string(target)
		installProjectParityLibrary(t, root, name, filepath.Join(filepath.Dir(db), rustParityLibraryName(name)))
		t.Setenv("AGENTPACK_IMPL_"+strings.ToUpper(name), "go")
	}
	home := os.Getenv("AGENTPACK_HOME")
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_IMPL_PM", "go")
	t.Setenv("AGENTPACK_TEST_ACP", "")
	seedWorkerCancellation(t, home)
	seedTestAdapters(t, home)
	project, source := filepath.Join(root, "workspace"), filepath.Join(root, "skill")
	if err := os.Mkdir(project, 0700); err != nil {
		t.Fatal(err)
	}
	if err := manifest.WriteStub(project, "fixture", "1.0.0"); err != nil {
		t.Fatal(err)
	}
	writeACPFile(t, filepath.Join(project, ".agents", "AGENTS.md"), "Authored worker guidance.\n")
	writeACPFile(t, filepath.Join(project, ".agents", "hooks", "hooks.json"), `{"hooks":{"SessionEnd":[{"hooks":[{"type":"command","command":"printf authored"}]}]}}`)
	writeACPFile(t, filepath.Join(source, "skills", "fixture", "SKILL.md"), "---\nname: Fixture\ndescription: Tests the launch\n---\nBody\n")
	writeACPFile(t, filepath.Join(source, ".claude-plugin", "plugin.json"), `{"name":"fixture"}`)
	writeACPFile(t, filepath.Join(source, ".cursor-plugin", "plugin.json"), `{"name":"fixture","hooks":"cursor-hooks.json","mcpServers":"definitions/mcp.json"}`)
	writeACPFile(t, filepath.Join(source, "hooks", "hooks.json"), `{"hooks":{"PreToolUse":[{"matcher":"Read","parallel":false,"hooks":[{"type":"command","command":"printf fixture","timeout":8,"async":true}]}]}}`)
	writeACPFile(t, filepath.Join(source, "cursor-hooks.json"), `{"version":1,"hooks":{"beforeReadFile":[{"command":"printf cursor","timeout":3,"matcher":"*.md"}]}}`)
	const service = "http://127.0.0.1:17901/mcp"
	writeACPFile(t, filepath.Join(source, "definitions", "mcp.json"), `{"mcpServers":{"available":{"url":"`+service+`","type":"sse"},"unavailable":{"url":"`+service+`"}}}`)
	const index = `{"credentials":[{"id":"fixture-login","match":"` + service + `","label":"Fixture MCP login","kind":"header"}]}`
	const logins = `{"available":{"module":"local/fixture","url":"` + service + `","credential":"fixture-login"},"unavailable":{"module":"local/fixture","url":"` + service + `","credential":"missing-fixture-login"}}`
	loginPath, err := paths.ProjectMCPPluginLoginsPath(project)
	if err != nil {
		t.Fatal(err)
	}
	writeACPFile(t, loginPath, logins)
	indexPath := filepath.Join(home, "mcp-credentials.json")
	writeACPFile(t, indexPath, index)
	key, rev, _, content, err := cache.CopyPackageDirToCache(source, "fixture:wp06")
	if err != nil {
		t.Fatal(err)
	}
	lock := lockfile.EmptyForProject(project)
	lock.Packages = []lockfile.Package{{Module: "local/fixture", Kind: lockfile.PackagePlugin, Owner: "path", Repo: "fixture", URL: cache.FileURL(source), Commit: rev, CacheKey: key, ContentHash: content}}
	b, err := lock.SaveBytes(project)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(paths.LockPath(project), b, 0600); err != nil {
		t.Fatal(err)
	}
	want, items, err := packSync.SelectedEnvironment(project, project, "default", harness.Claude)
	wantItems := []string{"MCP available", "MCP available connected", "MCP unavailable", "skill fixture"}
	if err != nil || !reflect.DeepEqual(items, wantItems) {
		t.Fatalf("select Go environment: items %v, want %v, error %v", items, wantItems, err)
	}
	fake := filepath.Join(root, "node")
	t.Setenv("PATH", root+string(os.PathListSeparator)+os.Getenv("PATH"))
	for _, key := range []string{"OPENCODE_PATH", "OMP_PATH", "CURSOR_AGENT_PATH", "GROK_PATH", "AGY_PATH", "CODEX_PATH", "CLAUDE_CODE_PATH"} {
		t.Setenv(key, fake)
	}
	writeACPFile(t, filepath.Join(home, "shared", "grok", "auth.json"), "{}")
	const adapter = `#!/bin/sh
if [ "$1" = --version ]; then echo 2.0.0; exit 0; fi
while IFS= read -r line; do
 id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
 case "$line" in
 *'"method":"initialize"'*) result='{"protocolVersion":1,"agentCapabilities":{"loadSession":true},"authMethods":[{"id":"grok.com","name":"fake"}]}' ;;
 *'"method":"session/new"'*) printf '%s' "$line" > captured-session.json; result='{"sessionId":"test-claude"}' ;;
 *'"method":"session/prompt"'*) result='{"stopReason":"end_turn"}' ;;
 *'"id":'*) result='{}' ;;
 *) continue ;;
 esac
 printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$result"
done
`
	writeACPFile(t, fake, adapter)
	lock.Packages = nil
	empty, err := lock.SaveBytes(project)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(paths.LockPath(project), empty, 0600); err != nil {
		t.Fatal(err)
	}
	wantAfter, afterItems, err := packSync.SelectedEnvironment(project, project, "default", harness.Claude)
	if err != nil || len(afterItems) != 0 {
		t.Fatalf("select authored environment after removing pack: %v, %v", afterItems, err)
	}
	if goParityFixtureDir(t) != "" {
		if err := os.WriteFile(paths.LockPath(project), b, 0600); err != nil {
			t.Fatal(err)
		}
		recordFrozenInputs(t, project, home, map[string]string{key: source}, nil)
		adapters := captureStagingReplayTree(t, filepath.Join(home, "adapters"), "home/adapters", strings.NewReplacer())
		recordGoParity(t, "adapters.json", adapters)
		recordGoParity(t, "launch.json", []any{map[string]any{"adapter": adapter, "empty_lock": string(empty), "digest": want, "items": items, "mcp_index": json.RawMessage(index), "mcp_logins": json.RawMessage(logins)}})
	}
	startManagedRust(t, binary, home)
	writeACPFile(t, indexPath, index)
	for _, tc := range []struct{ name, host string }{{"Go", ""}, {"Rust", binary}} {
		t.Run(tc.name, func(t *testing.T) {
			if err := os.WriteFile(paths.LockPath(project), b, 0600); err != nil {
				t.Fatal(err)
			}
			t.Setenv("AGENTPACK_STAGING_ROOT", filepath.Join(root, tc.name+"-stage"))
			if err := os.Mkdir(os.Getenv("AGENTPACK_STAGING_ROOT"), 0700); err != nil {
				t.Fatal(err)
			}
			if err := os.Remove(filepath.Join(project, "captured-session.json")); err != nil && !os.IsNotExist(err) {
				t.Fatal(err)
			}
			owner := session.Actor{Kind: "browser", Node: "fixture-cancel-node", User: "owner@example.com", Incarnation: "owner-fixture"}
			id := startParityWorker(t, home, tc.host, network.WorkerLaunch{Program: fake, Directory: project, StageInWorker: true, Transport: "acp", Session: session.SessionInfo{Harness: "claude", Transport: "acp", Directory: project, StartedBy: &owner}})
			t.Cleanup(func() { _ = network.StopWorker(context.Background(), home, id) })
			var opening struct {
				Params struct {
					Meta struct {
						Claude struct {
							Options struct{ Plugins []struct{ Path string } }
						} `json:"claudeCode"`
					} `json:"_meta"`
				}
			}
			raw, err := os.ReadFile(filepath.Join(project, "captured-session.json"))
			if err != nil || json.Unmarshal(raw, &opening) != nil {
				t.Fatal("missing session parameters")
			}
			plugins := opening.Params.Meta.Claude.Options.Plugins
			if len(plugins) == 0 || !strings.HasPrefix(plugins[0].Path, os.Getenv("AGENTPACK_STAGING_ROOT")+string(os.PathSeparator)) {
				t.Fatal("Claude did not receive staged plugins")
			}
			if tc.name == "Go" && goParityFixtureDir(t) != "" {
				paths := make([]string, len(plugins))
				for i, plugin := range plugins {
					paths[i] = filepath.Base(plugin.Path)
				}
				recordGoParity(t, "plugins.json", paths)
			}
			path := filepath.Join(home, "network", "sessions", id, "environment")
			var env network.Environment
			deadline := time.Now().Add(time.Second)
			for time.Now().Before(deadline) {
				data, err := os.ReadFile(path)
				if err == nil && json.Unmarshal(data, &env) == nil {
					break
				}
				time.Sleep(time.Millisecond * 10)
			}
			if env.Stamp == "" || env.Digest != want || !reflect.DeepEqual(env.Items, items) {
				t.Fatalf("selected environment digest and items = %s %v, want %s %v", env.Digest, env.Items, want, items)
			}
			if err := os.WriteFile(paths.LockPath(project), empty, 0600); err != nil {
				t.Fatal(err)
			}
			rec, err := network.ReadWorkerRecord(home, id)
			if err != nil {
				t.Fatal(err)
			}
			if status, _ := conversationCall(t, rec, "POST", "/conversation/prompt", []byte(`{"text":"after pack change"}`)); status != 200 {
				t.Fatalf("prompt after change: %d", status)
			}
			var after network.Environment
			data, err := os.ReadFile(path)
			if err != nil || json.Unmarshal(data, &after) != nil || after.Stamp == "" || after.Stamp == env.Stamp || after.Digest != wantAfter || len(after.Items) != 0 {
				t.Fatal("removed skill still in selected environment")
			}
			_, history := conversationCall(t, rec, "GET", "/conversation", nil)
			if !bytes.Contains(history, []byte("Reloaded: −"+items[0])) {
				t.Fatal("missing removed skill notice")
			}
			if tc.name == "Go" {
				recordGoParity(t, "reload.json", []any{map[string]any{"digest": after.Digest, "notice": "Reloaded: −" + items[0]}})
			}
		})
	}
	if err := os.WriteFile(paths.LockPath(project), b, 0600); err != nil {
		t.Fatal(err)
	}
	for _, target := range targets {
		t.Run(string(target), func(t *testing.T) {
			digest, items, err := packSync.SelectedEnvironment(project, project, "default", target)
			if err != nil || len(items) == 0 {
				t.Fatalf("select Go environment: %v", err)
			}
			recordGoParity(t, "selected.json", []any{map[string]any{"digest": digest, "items": items, "harness": target}})
			rec := conversationWorker(t, home, binary, project, string(target))
			data, err := os.ReadFile(filepath.Join(home, "network", "sessions", rec.ID, "environment"))
			var env network.Environment
			if err != nil || json.Unmarshal(data, &env) != nil || env.Stamp == "" || env.Digest != digest || !reflect.DeepEqual(env.Items, items) {
				t.Fatal("selected environment differs from Go")
			}
		})
	}
}

func TestRustGatewayConversationSecretsGoParity(t *testing.T) {
	host, lib := rustHost(t), os.Getenv("AGENTPACK_RUST_DB")
	if lib == "" || runtime.GOOS == "windows" {
		t.Skip("requires managed Unix gateway fixture and AGENTPACK_RUST_DB")
	}
	root := isolatedConversationHome(t)
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	seedWorkerCancellation(t, goHome)
	const chat = "session-cancel-missing"
	const other = "session-cancel-private"
	const secret = "synthetic-wp06-only-value"
	const phrase = "Use my personal fixture key for wp06-unique-purpose @Taylor Swift"
	seed := openCrewThreadStore(t, goHome)
	for _, stmt := range []string{
		`UPDATE local_node SET account_email='owner@example.com' WHERE id=1`,
		`INSERT INTO crew_agents(id,account,spec) VALUES ('short','owner-fixture','{"name":"Taylor"}'),('long','owner-fixture','{"name":"Taylor Swift"}'),('hidden','member-fixture','{"name":"Taylor Swift"}')`,
		`INSERT INTO mcp_credentials(id,kind,label,account,state) VALUES ('mine','env','Fixture Key (personal)','owner@example.com','{"env":{"FIXTURE_KEY":"` + secret + `"}}'),('theirs','env','Other key','member@example.com','{"env":{"FOREIGN_KEY":"synthetic-foreign"}}')`,
	} {
		if _, err := seed.DB.Exec(stmt); err != nil {
			t.Fatal(err)
		}
	}
	recording := goParityFixtureDir(t) != ""
	observations := make(map[string][]goParityHTTP)
	proofs := make(map[string]any)
	var setup []string
	const adapter = `{"seq":1,"ts":10,"kind":"agent_message_chunk","payload":{"text":{"text":"ready"}}}`
	if recording {
		setup = append(setup, goParitySeedRows(t, seed.DB, "sessions", "id,node_id,name,directory,folder_id,harness,mode,transport,started_by,state,conversation_state,account_private,archived_at")...)
		setup = append(setup, goParitySeedRows(t, seed.DB, "crew_agents", "id,account,spec")...)
		setup = append(setup, goParitySeedRows(t, seed.DB, "mcp_credentials", "id,kind,label,account,state")...)
		t.Cleanup(func() {
			if !t.Failed() {
				recordGoParity(t, "secrets.json", map[string]any{"sql": setup, "http": observations, "proofs": proofs, "adapter": adapter})
			}
		})
	}
	if err := seed.Close(); err != nil {
		t.Fatal(err)
	}
	installed := installBrowserParity(t, root, host, lib)
	g, r := startCrewThreadParityBinary(t, goHome, rustHome, installed)
	for _, tc := range []struct {
		name, home string
		node       network.NodeRecord
	}{{"Go", goHome, g}, {"Rust", rustHome, r}} {
		t.Run(tc.name, func(t *testing.T) {
			db := openCrewThreadStore(t, tc.home)
			if _, err := db.DB.Exec(`UPDATE sessions SET conversation_state='starting',ended_at=0,code_mode=1,last_used=? WHERE id IN ('session-cancel-missing','session-cancel-private')`, time.Now().UnixNano()); err != nil {
				t.Fatal(err)
			}
			group := "starting"
			liveID := ""
			call := func(id, path, user, data string, want int) []byte {
				t.Helper()
				method := "GET"
				if data != "" {
					method = "POST"
				}
				base := "http://" + tc.node.Address
				req, err := http.NewRequestWithContext(t.Context(), method, base+"/api/sessions/"+id+path, strings.NewReader(data))
				if err != nil {
					t.Fatal(err)
				}
				if user == "" {
					req.Header.Set("Authorization", "Bearer "+tc.node.Secret)
					if data != "" {
						req.Header.Set("Idempotency-Key", "crew-synthetic-prompt-attempt")
					}
				} else {
					req.AddCookie(&http.Cookie{Name: "agentpack_session", Value: user})
					req.Header.Set("Origin", base)
				}
				req.Header.Set("Content-Type", "application/json")
				req.Header.Set("X-Agentpack-Mentions", `[{"id":"forged","name":"Taylor"}]`)
				resp, err := (&http.Client{Timeout: 2 * time.Second}).Do(req)
				if err != nil {
					t.Fatal(err)
				}
				defer resp.Body.Close()
				b, err := io.ReadAll(resp.Body)
				if err != nil || resp.StatusCode != want {
					t.Fatalf("%s: %d want %d", path, resp.StatusCode, want)
				}
				if want == 200 && strings.HasPrefix(path, "/agent-env?git=1") && resp.Header.Get("X-Agentpack-Agent-Env") != "git" {
					t.Fatal("worker would discard the command environment")
				}
				if recording && tc.name == "Go" {
					headers := map[string]string{"Content-Type": "application/json", "X-Agentpack-Mentions": req.Header.Get("X-Agentpack-Mentions")}
					if user == "" {
						headers["Authorization"] = "Bearer $NODE_TOKEN"
						if key := req.Header.Get("Idempotency-Key"); key != "" {
							headers["Idempotency-Key"] = key
						}
					} else {
						headers["Origin"] = "$ORIGIN"
						headers["Cookie"] = "agentpack_session=" + user
					}
					target := id
					if id == liveID {
						target = "$SESSION"
					}
					observations[group] = append(observations[group], goParityHTTP{Method: method, Path: "/api/sessions/" + target + path, Input: data, Request: headers, Status: resp.StatusCode,
						Headers: []string{resp.Header.Get("Content-Type"), resp.Header.Get("X-Agentpack-Agent-Env")}, Body: []string{string(b)}})
				}
				return b
			}
			env := func(id, query string, want bool) network.AgentSecrets {
				t.Helper()
				var result network.AgentSecrets
				data := call(id, "/agent-env"+query, "", "", 200)
				if json.Unmarshal(data, &result) != nil || result.Env["FOREIGN_KEY"] != "" {
					t.Fatalf("invalid or foreign command environment for %s %s", id, query)
				}
				if !want {
					if _, present := result.Env["FIXTURE_KEY"]; present || bytes.Contains(data, []byte(secret)) {
						t.Fatalf("unexpected chat grant for %s %s", id, query)
					}
				} else if result.Env["FIXTURE_KEY"] != secret || !reflect.DeepEqual(result.Masked, []string{"FIXTURE_KEY"}) || !reflect.DeepEqual(result.Credentials, []string{"mine"}) {
					t.Fatalf("masked delivery failed for %s %s", id, query)
				}
				return result
			}
			const startup = "?masked=1"
			const command = "?git=1&masked=1"
			const prompt = "/conversation/prompt"
			body := fmt.Sprintf(`{"text":%q}`, phrase)
			call(chat, prompt, "member", body, 403)
			call(chat, prompt, "", body, 200)
			call(chat, "/conversation/message", "owner", fmt.Sprintf(`{"kind":"ask","task":"t_abcdefgh12345678","from_session":"session-sender","from_agent":"claude","operation":"wp06-starting-task","text":%q}`, phrase), 200)
			if _, err := db.DB.Exec(`INSERT INTO agent_tasks(id,role,from_session,to_session,state,created_at,updated_at) VALUES ('t_wp06helper123456','out',?,'session-helper','submitted',1,1)`, chat); err != nil {
				t.Fatal(err)
			}
			call(chat, "/conversation/message", "owner", fmt.Sprintf(`{"kind":"reply","task":"t_wp06helper123456","from_session":"session-helper","operation":"wp06-helper-reply","state":"completed","text":%q}`, phrase), 200)
			env(chat, startup, false)
			env(chat, command, false)
			call(chat, prompt, "owner", `{"text":"Use the other key"}`, 200)
			call(chat, prompt, "owner", `{"text":"Use FIXTURE_KEY for this but never actually use the value"}`, 200)
			env(chat, startup, false)
			env(chat, command, false)
			call(chat, prompt, "owner", body, 200)
			env(chat, "", false)
			env(chat, "?git=1", false)
			for _, query := range []string{startup, command} {
				env(other, query, false)
				call(chat, "/agent-env"+query, "owner", "", 403)
				delivery := env(chat, query, true)
				runEnv := []string{"PATH=" + os.Getenv("PATH"), "FIXTURE_KEY=" + delivery.Env["FIXTURE_KEY"], "AGENTPACK_MASKED_ENV=" + strings.Join(delivery.Masked, ",")}
				output, err := network.RunCommand(t.Context(), root, runEnv, network.ExecRequest{Cmd: `printf %s "$FIXTURE_KEY"; printf %s "$FIXTURE_KEY" >&2`})
				if err != nil || output.Stdout != "[redacted]" || output.Stderr != "[redacted]" || strings.Contains(output.Output, secret) {
					t.Fatalf("command output was not redacted for %s", query)
				}
				if recording && tc.name == "Go" {
					proofs["redaction"] = map[string]string{"stdout": output.Stdout, "stderr": output.Stderr, "value": secret}
				}
			}
			var mentions, forged int
			err := db.DB.QueryRow(`SELECT count(*) FILTER(WHERE json_extract(body,'$.payload.mentions[0].id')='long' AND json_array_length(body,'$.payload.mentions')=1 AND json_extract(body,'$.payload.from') IS NULL),count(*) FILTER(WHERE json_extract(body,'$.payload.mentions') IS NOT NULL) FROM conversation_events WHERE session_id=?`, chat).Scan(&mentions, &forged)
			if err != nil || mentions != 1 || forged != 1 {
				t.Fatalf("owner mentions %d of %d: %v", mentions, forged, err)
			}
			if recording && tc.name == "Go" {
				proofs["mentions"] = []int{mentions, forged}
			}
			group = "live"
			fixture := filepath.Join(root, "direct.jsonl")
			writeACPFile(t, fixture, adapter)
			t.Setenv("AGENTPACK_TEST_ACP", "2")
			t.Setenv("AGENTPACK_TEST_ACP_FIXTURE", fixture)
			var binary string
			if tc.name == "Rust" {
				binary = installed
			}
			live := conversationWorker(t, tc.home, binary, root, "opencode")
			liveID = live.ID
			env(live.ID, command, false)
			call(live.ID, prompt, "owner", body, 200)
			env(live.ID, command, true)
			var mention string
			if err := db.Reader.QueryRow(`SELECT json_extract(body,'$.payload.mentions[0].id') FROM conversation_events WHERE session_id=? AND kind='prompt'`, live.ID).Scan(&mention); err != nil || mention != "long" {
				t.Fatalf("live prompt mention %q: %v", mention, err)
			}
			if recording && tc.name == "Go" {
				proofs["live_mention"] = mention
			}
			logs, err := filepath.Glob(filepath.Join(tc.home, "logs", "*"))
			if err != nil {
				t.Fatal(err)
			}
			checked := 0
			for _, p := range logs {
				if st, err := os.Stat(p); err == nil && st.Mode().IsRegular() {
					checked++
					b, err := os.ReadFile(p)
					if err != nil || bytes.Contains(b, []byte(secret)) || bytes.Contains(b, []byte("wp06-unique-purpose")) {
						t.Fatal("diagnostic content check failed")
					}
				}
			}
			if checked == 0 {
				t.Fatal("no diagnostics to inspect")
			}
		})
	}
}

func TestRustGatewayConversationResumeGoParity(t *testing.T) {
	host, lib := rustHost(t), os.Getenv("AGENTPACK_RUST_DB")
	if lib == "" || runtime.GOOS == "windows" {
		t.Skip("requires managed Unix gateway fixture and AGENTPACK_RUST_DB")
	}
	root := isolatedConversationHome(t)
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	fixture := filepath.Join(root, "reply.jsonl")
	const replay = `{"seq":1,"ts":10,"kind":"agent_message_chunk","payload":{"text":{"text":"resumed"}}}`
	writeACPFile(t, fixture, replay)
	t.Setenv("AGENTPACK_TEST_ACP", "2")
	t.Setenv("AGENTPACK_TEST_ACP_FIXTURE", fixture)
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	seedLifecycleState(t, goHome, "fixture-cancel-node")
	store := openCrewThreadStore(t, goHome)
	folder, err := network.FolderIdentity(root)
	if err != nil {
		t.Fatal(err)
	}
	actor := session.Actor{Kind: "browser", Node: "fixture-cancel-node", User: "owner@example.com", Incarnation: "owner-fixture"}
	const operation = "wp06-resume-once"
	cases := []struct{ id, path, body string }{
		{"session-reopen-text", "prompt", `{"text":"resume"}`},
		{"session-reopen-images", "prompt/images", `{"text":"resume","images":[]}`},
		{"session-reopen-ask", "message", `{"kind":"ask","task":"t_wp06abcdefgh1234","from_session":"session-sender","operation":"wp06-resume-once","text":"resume"}`},
	}
	for _, c := range cases {
		info := session.SessionInfo{ID: c.id, Directory: root, FolderID: folder, Harness: "codex", Mode: "default", Transport: "acp", StartedBy: &actor, StartedAt: time.Now(), LastUsed: time.Now()}
		if err := session.UpsertSession(t.Context(), store.DB, info); err != nil {
			t.Fatal(err)
		}
		if _, err := store.DB.Exec("UPDATE sessions SET ended_at=?, conversation_state='idle' WHERE id=?", time.Now().UnixNano(), c.id); err != nil {
			t.Fatal(err)
		}
	}
	recording := goParityFixtureDir(t) != ""
	inputs := make(map[string]string)
	if recording {
		for _, row := range goParitySeedRows(t, store.DB, "sessions", "id,node_id,name,directory,folder_id,harness,mode,transport,agent_session_id,conversation_state,state,started_by,last_seq,last_event_at,last_used,started_at,ended_at") {
			for _, c := range cases {
				if strings.Contains(row, "VALUES ('"+c.id+"',") {
					inputs[c.path] = strings.NewReplacer(root, "$ROOT", "'"+folder+"'", "'$FOLDER_ID'").Replace(row)
				}
			}
		}
	}
	if err := store.Close(); err != nil {
		t.Fatal(err)
	}
	g, r := startCrewThreadParity(t, root, goHome, rustHome, host, lib)
	for _, tc := range []struct {
		name, home string
		node       network.NodeRecord
	}{{"Go", goHome, g}, {"Rust", rustHome, r}} {
		t.Run(tc.name, func(t *testing.T) {
			db := openCrewThreadStore(t, tc.home)
			base := "http://" + tc.node.Address
			for _, c := range cases {
				t.Run(c.path, func(t *testing.T) {
					t.Cleanup(func() { _ = network.StopWorker(context.Background(), tc.home, c.id) })
					var observations []goParityHTTP
					for range 2 {
						req, err := http.NewRequestWithContext(t.Context(), "POST", base+"/api/sessions/"+c.id+"/conversation/"+c.path, strings.NewReader(c.body))
						if err != nil {
							t.Fatal(err)
						}
						req.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "owner"})
						req.Header.Set("Origin", base)
						req.Header.Set("Idempotency-Key", operation)
						res, err := (&http.Client{Timeout: 3 * time.Second}).Do(req)
						if err != nil {
							t.Fatal(err)
						}
						response, readErr := io.ReadAll(res.Body)
						res.Body.Close()
						if readErr != nil {
							t.Fatal(readErr)
						}
						if recording && tc.name == "Go" {
							observations = append(observations, goParityHTTP{Method: "POST", Path: req.URL.Path, Input: c.body, Status: res.StatusCode,
								Request: map[string]string{"Origin": "$ORIGIN", "Cookie": "agentpack_session=owner", "Idempotency-Key": operation},
								Headers: []string{res.Header.Get("Content-Type")}, Body: []string{string(response)}})
						}
						if res.StatusCode != 200 {
							t.Fatalf("submit to stopped chat: %d", res.StatusCode)
						}
					}
					deadline := time.Now().Add(3 * time.Second)
					for {
						var queued, prompts, ends int
						err := db.Reader.QueryRow(`SELECT count(*) FILTER(WHERE kind='queued_prompt' AND json_extract(body,'$.payload.queueId')=?), count(*) FILTER(WHERE kind='prompt'), count(*) FILTER(WHERE kind='turn_end') FROM conversation_events WHERE session_id=?`, operation, c.id).Scan(&queued, &prompts, &ends)
						if err != nil {
							t.Fatal(err)
						}
						if queued == 1 && prompts == 1 && ends == 1 {
							if recording && tc.name == "Go" {
								var events string
								err := db.Reader.QueryRow("SELECT json_group_array(json_object('kind',kind,'text',json_extract(body,'$.payload.text.text'),'stop',json_extract(body,'$.payload.stopReason'))) FROM (SELECT * FROM conversation_events WHERE session_id=? AND kind IN ('queued_prompt','prompt','agent_message_chunk','turn_end') ORDER BY seq)", c.id).Scan(&events)
								if err != nil {
									t.Fatal(err)
								}
								recordGoParity(t, "resume.json", map[string]any{"id": c.id, "sql": inputs[c.path], "adapter": replay, "http": observations, "events": json.RawMessage(events)})
							}
							break
						}
						if time.Now().After(deadline) {
							var state, kinds string
							_ = db.Reader.QueryRow("SELECT conversation_state, (SELECT group_concat(kind) FROM conversation_events WHERE session_id=s.id) FROM sessions s WHERE id=?", c.id).Scan(&state, &kinds)
							t.Fatalf("retry delivered %d queued, %d prompts, %d ends, state=%s kinds=%s", queued, prompts, ends, state, kinds)
						}
						time.Sleep(10 * time.Millisecond)
					}
				})
			}
		})
	}
}
