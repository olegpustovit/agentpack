package integration

import (
	"bufio"
	"context"
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"io"
	"iter"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"syscall"
	"testing"
	"time"

	"github.com/gofrs/flock"
	"github.com/olegpustovit/agentpack/internal/acp"
	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/session"
	packsync "github.com/olegpustovit/agentpack/internal/sync"
	"github.com/tmaxmax/go-sse"
)

func TestRustGatewayClaudeLaunch(t *testing.T) {
	host := rustHost(t)
	db, claude := os.Getenv("AGENTPACK_RUST_DB"), os.Getenv("AGENTPACK_RUST_CLAUDE")
	if db == "" || claude == "" {
		t.Skip("set AGENTPACK_RUST_DB and AGENTPACK_RUST_CLAUDE")
	}
	if _, err := exec.LookPath("node"); err != nil {
		t.Fatal(err)
	}
	root := t.TempDir()
	home, project, capture := filepath.Join(root, "home"), filepath.Join(root, "workspace with space"), filepath.Join(root, "capture")
	t.Setenv("AGENTPACK_STAGING_ROOT", filepath.Join(root, "staging"))
	t.Setenv("AGENTPACK_HOME", home)
	t.Setenv("HOME", filepath.Join(root, "user"))
	t.Setenv("AGENTPACK_KEEP_ATTRIBUTION", "")
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	t.Setenv("AGENTPACK_UI", "")
	t.Setenv("CLAUDE_CODE_EXECUTABLE", "/bin/true")
	t.Setenv("CLAUDE_FIXTURE_CAPTURE", capture)
	if err := os.Mkdir(project, 0700); err != nil {
		t.Fatal(err)
	}
	write := func(path, contents string) {
		t.Helper()
		if err := os.MkdirAll(filepath.Dir(path), 0700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, []byte(contents), 0600); err != nil {
			t.Fatal(err)
		}
	}
	generation, err := paths.BeginStagingGeneration(project, "default")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(generation.Abort)
	plugin := filepath.Join(generation.Root(), "plugins", "agentpack-bundle")
	settings := filepath.Join(plugin, "agentpack-settings.json")
	inventory := filepath.Join(generation.Root(), ".staged.json")
	tracked := filepath.Join(plugin, "skills", "fixture", "SKILL.md")
	write(settings, "{}")
	write(filepath.Join(plugin, ".claude-plugin", "plugin.json"), "{}")
	write(tracked, "original")
	writer := exec.CommandContext(t.Context(), host, "pm", "stage-inventory", "write", generation.Root())
	if output, err := writer.CombinedOutput(); err != nil {
		t.Fatalf("record fixture inventory: %s (%v)", output, err)
	}
	canonical, err := os.ReadFile(inventory)
	if err != nil {
		t.Fatal(err)
	}
	// Go can publish multiple targets in the same generation. Claude verifies its own bundle.
	multiTarget := strings.TrimSuffix(string(canonical), "}") + `,"codex":{}}`
	if err := os.Remove(inventory); err != nil {
		t.Fatal(err)
	}
	if err := generation.Commit(); err != nil {
		t.Fatal(err)
	}
	staging, _, err := paths.StagingProjectDir(project)
	if err != nil {
		t.Fatal(err)
	}
	if err := paths.ReleaseStagingSelections(staging); err != nil {
		t.Fatal(err)
	}

	definition, workspace := filepath.Join(root, "definition"), filepath.Join(root, "prepared workspace")
	if err := os.Mkdir(definition, 0700); err != nil {
		t.Fatal(err)
	}
	if err := lockfile.Init(definition, "prepared", "0.1.0"); err != nil {
		t.Fatal(err)
	}
	pm := os.Getenv("AGENTPACK_RUST_PM")
	if pm != "" {
		write(paths.ManifestPath(definition), "[modes.default]\nbase = 'all'\n")
	}
	workspaceConfig := filepath.Join(workspace, "CLAUDE.md")
	write(workspaceConfig, "workspace instructions")
	write(filepath.Join(workspace, ".agents", "fixture.txt"), "input")
	write(filepath.Join(workspace, ".claude", "settings.json"), "{}")
	if err := os.Symlink("settings.json", filepath.Join(workspace, ".claude", "settings.local.json")); err != nil {
		t.Fatal(err)
	}
	target := harness.Claude
	if _, _, err := packsync.NewService().SyncForLaunchOptions(t.Context(), definition, packsync.SyncOptions{Target: &target, WorkspaceRoot: workspace}); err != nil {
		t.Fatal(err)
	}
	prepared, err := paths.StagingRootForMode(definition, "default")
	if err != nil {
		t.Fatal(err)
	}
	preparedProject, _, err := paths.StagingProjectDir(definition)
	if err != nil {
		t.Fatal(err)
	}
	if err := paths.ReleaseStagingSelections(preparedProject); err != nil {
		t.Fatal(err)
	}

	seedLifecycleState(t, home, "claude-launch-node")
	store := openCrewThreadStore(t, home)
	owner := session.Actor{Kind: "browser", User: "owner@example.com", Incarnation: "owner-fixture"}
	for _, suffix := range []string{"new", "load", "remote", "archived", "other", "already", "corrupt", "stall", "drop", "hold", "permission", "elicitation", "recorded", "wrong-workspace", "cancel", "resume"} {
		info := session.SessionInfo{ID: "session-claude-" + suffix, Harness: "claude", Transport: "acp", Directory: project, DefinitionRoot: project, StartedBy: &owner, Tools: true, ReplaceShell: true}
		if suffix == "recorded" || suffix == "wrong-workspace" {
			info.DefinitionRoot = definition
		}
		if suffix == "recorded" {
			info.Directory = workspace
		}
		if suffix == "load" {
			info.AgentSessionID = "saved-fixture"
		}
		if suffix == "stall" || suffix == "drop" || suffix == "hold" || suffix == "permission" || suffix == "elicitation" || suffix == "cancel" {
			info.AgentSessionID = suffix + "-fixture"
		}
		if suffix == "other" {
			info.Harness = "codex"
		}
		if suffix == "resume" {
			info.ConversationState = "starting"
		}
		if err := session.UpsertSession(t.Context(), store.DB, info); err != nil {
			t.Fatal(err)
		}
	}
	for _, q := range []string{"UPDATE sessions SET archived_at=1 WHERE id='session-claude-archived'", "UPDATE sessions SET node_id='remote' WHERE id='session-claude-remote'", "UPDATE sessions SET last_seq=3,account_private=1 WHERE id='session-claude-load'"} {
		if _, err := store.DB.Exec(q); err != nil {
			t.Fatal(err)
		}
	}
	if _, err := store.DB.Exec("INSERT INTO conversation_events(session_id,seq,body) VALUES ('session-claude-load',3,?)", `{"seq":3,"ts":123,"kind":"agent_message_chunk","payload":{"text":{"text":"prior Go history"}}}`); err != nil {
		t.Fatal(err)
	}
	if err := store.Close(); err != nil {
		t.Fatal(err)
	}
	write(filepath.Join(home, "network", "sessions", "session-claude-already", "worker.json"), "{}")
	binary := installBrowserParity(t, root, host, db)
	if pm != "" {
		pmPath := filepath.Join(root, "agentpack-libs", "pm", "0.1.0", rustParityLibraryName("pm"))
		if err := os.MkdirAll(filepath.Dir(pmPath), 0700); err != nil {
			t.Fatal(err)
		}
		hash := sha256.Sum256(copyParityFile(t, pm, pmPath, 0700))
		manifest := filepath.Join(root, "release-manifest.json")
		data, err := os.ReadFile(manifest)
		if err != nil {
			t.Fatal(err)
		}
		write(manifest, strings.TrimSuffix(string(data), "]}")+fmt.Sprintf(
			`,{"name":"pm","version":"0.1.0","sha256":{"linux/%s":"%x"}}]}`, runtime.GOARCH, hash))
	}
	name := "harness_claude"
	dir := filepath.Join(root, "agentpack-libs", name, "1.2.3")
	if err := os.MkdirAll(dir, 0700); err != nil {
		t.Fatal(err)
	}
	checksum := sha256.Sum256(copyParityFile(t, claude, filepath.Join(dir, rustParityLibraryName(name)), 0700))
	write(filepath.Join(home, "libs.lock"), fmt.Sprintf(`{"pins":{%q:{"abi_major":1,"libraries":[{"name":%q,"version":"1.2.3","sha256":{"linux/%s":"%x"}}]}}}`, name, name, runtime.GOARCH, checksum))
	pinPath := filepath.Join(home, "agentpack-libs", name, "1.2.3", fmt.Sprintf("%x", checksum))
	if err := os.MkdirAll(pinPath, 0700); err != nil {
		t.Fatal(err)
	}
	if err := os.Rename(filepath.Join(dir, rustParityLibraryName(name)), filepath.Join(pinPath, rustParityLibraryName(name))); err != nil {
		t.Fatal(err)
	}
	cached := installClaudeLaunchFixture(home, write)
	record, _, stopped := startManagedRust(t, binary, home)
	originURL := "http://" + record.Address
	client := &http.Client{Timeout: 8 * time.Second}
	t.Cleanup(client.CloseIdleConnections)
	request := func(method, path, actor, origin, body string) *http.Request {
		t.Helper()
		req, err := http.NewRequestWithContext(t.Context(), method, originURL+path, strings.NewReader(body))
		if err != nil {
			t.Fatal(err)
		}
		if origin == "local" {
			origin = originURL
		}
		if origin != "" {
			req.Header.Set("Origin", origin)
		}
		if actor != "" {
			req.AddCookie(&http.Cookie{Name: "agentpack_session", Value: actor})
		}
		return req
	}
	check := func(req *http.Request, status int) string {
		t.Helper()
		res, err := client.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		defer res.Body.Close()
		out, err := io.ReadAll(res.Body)
		if err != nil || res.StatusCode != status {
			t.Fatalf("%s: %d %q, want %d (%v)", req.URL.Path, res.StatusCode, out, status, err)
		}
		return string(out)
	}
	conversation := func(suffix string) string { return "/api/sessions/session-claude-" + suffix + "/conversation" }
	call := func(suffix, actor, origin, query, body string, status int) string {
		t.Helper()
		return check(request(http.MethodPost, conversation(suffix)+"/launch"+query, actor, origin, body), status)
	}
	prompt := func(suffix, actor, origin, query, body string, status int) string {
		t.Helper()
		return check(request(http.MethodPost, conversation(suffix)+"/native-prompt"+query, actor, origin, body), status)
	}
	call("new", "", "local", "", "", 401)
	call("new", "owner", "", "", "", 403)
	call("new", "owner", "https://elsewhere.invalid", "", "", 403)
	call("new", "member", "local", "", "", 403)
	call("new", "owner", "local", "?node=remote", "", 400)
	call("new", "owner", "local", "", `{"executable":"/bin/false"}`, 400)
	call("remote", "owner", "local", "", "", 404)
	call("other", "owner", "local", "", "", 404)
	call("archived", "owner", "local", "", "", 409)
	call("already", "owner", "local", "", "", 409)
	write(inventory, "{")
	call("new", "owner", "local", "", "", 409)
	write(inventory, `{"codex":{}}`)
	call("new", "owner", "local", "", "", 409)
	write(inventory, multiTarget)
	write(tracked, "modified")
	call("new", "owner", "local", "", "", 409)
	write(tracked, "original")
	if err := os.Chmod(inventory, 0666); err != nil {
		t.Fatal(err)
	}
	call("new", "owner", "local", "", "", 409)
	if err := os.Remove(inventory); err != nil {
		t.Fatal(err)
	}
	failedLease := flock.New(generation.Root() + ".lease")
	if locked, err := failedLease.TryLock(); err != nil || !locked {
		t.Fatalf("refused launch retained a generation lease: %v", err)
	}
	call("new", "owner", "local", "", "", 409)
	if err := failedLease.Close(); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(capture); !os.IsNotExist(err) {
		t.Fatalf("a denied request spawned an adapter: %v", err)
	}
	for _, test := range []struct{ suffix, id string }{{"new", "new-fixture"}, {"new", "new-fixture"}, {"load", "saved-fixture"}} {
		if test.suffix == "load" {
			write(inventory, multiTarget)
		}
		started := time.Now()
		body := call(test.suffix, "owner", "local", "", "", 200)
		t.Logf("Claude %s launch %d ns", test.suffix, time.Since(started).Nanoseconds())
		var response map[string]string
		if err := json.Unmarshal([]byte(body), &response); err != nil || response["agent_session_id"] != test.id {
			t.Fatalf("invalid launch result %q", body)
		}
	}
	captured, err := os.ReadFile(capture)
	if err != nil {
		t.Fatal(err)
	}
	rows := strings.Split(strings.TrimSpace(string(captured)), "\n")
	if len(rows) != 2 {
		t.Fatalf("expected two subprocesses, got %d", len(rows))
	}
	var pids []int
	for i, method := range []string{"session/new", "session/load"} {
		var row struct {
			Method, Cwd, Settings, Workflow, Executable, NativeID string
			Tools                                                 []string
			PID                                                   int
		}
		if err := json.Unmarshal([]byte(rows[i]), &row); err != nil {
			t.Fatal(err)
		}
		executable, err := filepath.EvalSymlinks("/bin/true")
		if err != nil || row.Method != method || row.Cwd != project || row.Settings != settings || row.Workflow != "1" || row.Executable != executable || row.PID < 1 || !strings.Contains(strings.Join(row.Tools, ","), "Agent,Task,Bash") || i == 1 && row.NativeID != "saved-fixture" {
			t.Fatalf("unexpected ACP startup: %+v", row)
		}
		pids = append(pids, row.PID)
	}
	materialized, err := paths.ProjectStateFile(definition, "materialized-default-claude.json")
	if err != nil {
		t.Fatal(err)
	}
	materializedBytes, err := os.ReadFile(materialized)
	if err != nil {
		t.Fatal(err)
	}
	// The paths, digest and inventory come from the normal Go sync-for-launch path.
	call("wrong-workspace", "owner", "local", "", "", 409)
	write(workspaceConfig, "drifted instructions")
	call("recorded", "owner", "local", "", "", 409)
	write(workspaceConfig, "workspace instructions")
	lockPath := paths.LockPath(definition)
	lockBytes, err := os.ReadFile(lockPath)
	if err != nil {
		t.Fatal(err)
	}
	write(lockPath, string(lockBytes)+"\n# changed lock bytes\n")
	call("recorded", "owner", "local", "", "", 409)
	write(lockPath, string(lockBytes))
	write(materialized, "{")
	call("recorded", "owner", "local", "", "", 409)
	if err := os.Remove(materialized); err != nil {
		t.Fatal(err)
	}
	call("recorded", "owner", "local", "", "", 409)
	write(materialized, string(materializedBytes))
	preparedInventory := filepath.Join(prepared, ".staged.json")
	if err := os.Rename(preparedInventory, preparedInventory+".saved"); err != nil {
		t.Fatal(err)
	}
	call("recorded", "owner", "local", "", "", 409)
	if err := os.Rename(preparedInventory+".saved", preparedInventory); err != nil {
		t.Fatal(err)
	}
	modes := filepath.Dir(prepared)
	pointer := filepath.Join(modes, "default.current")
	pointerBytes, err := os.ReadFile(pointer)
	if err != nil {
		t.Fatal(err)
	}
	other := filepath.Join(modes, "default-g-1")
	write(other+".lease", "")
	if err := os.Rename(prepared, other); err != nil {
		t.Fatal(err)
	}
	write(pointer, filepath.Base(other))
	call("recorded", "owner", "local", "", "", 409)
	if err := os.Rename(other, prepared); err != nil {
		t.Fatal(err)
	}
	write(pointer, string(pointerBytes))
	if bytes, err := os.ReadFile(capture); err != nil || string(bytes) != string(captured) {
		t.Fatalf("refused provenance started an adapter: %v", err)
	}
	startedRecorded := time.Now()
	call("recorded", "owner", "local", "", "", 200)
	t.Logf("Claude Go-recorded launch %d ns", time.Since(startedRecorded).Nanoseconds())
	bytes, err := os.ReadFile(capture)
	if err != nil {
		t.Fatal(err)
	}
	var recorded struct {
		Cwd, Settings string
		PID           int
	}
	rows = strings.Split(strings.TrimSpace(string(bytes)), "\n")
	if len(rows) != 3 || json.Unmarshal([]byte(rows[2]), &recorded) != nil || recorded.Cwd != workspace || recorded.Settings != filepath.Join(prepared, "plugins", "agentpack-bundle", "agentpack-settings.json") || recorded.PID <= 0 {
		t.Fatalf("Go-prepared launch did not use the verified workspace and generation: %+v", recorded)
	}
	pids = append(pids, recorded.PID)

	const text = "{\"text\":\"synthetic line\\nsecond line\"}"
	prompt("new", "", "local", "", text, 401)
	prompt("new", "owner", "", "", text, 403)
	prompt("new", "owner", "https://elsewhere.invalid", "", text, 403)
	prompt("new", "member", "local", "", text, 403)
	prompt("new", "owner", "local", "?node=remote", text, 400)
	prompt("archived", "owner", "local", "", text, 409)
	prompt("remote", "owner", "local", "", text, 404)
	prompt("already", "owner", "local", "", text, 409)
	prompt("hold", "owner", "local", "", text, 409)
	prompt("new", "owner", "local", "", "{\"text\":\"no\",\"sessionId\":\"saved-fixture\"}", 400)
	prompt("new", "owner", "local", "", strings.Repeat("x", 64<<10+1), 413)
	if _, err := os.Stat(capture + ".prompts"); !os.IsNotExist(err) {
		t.Fatalf("a denied request reached the adapter: %v", err)
	}
	prompt("new", "owner", "local", "", text, 200)
	check(request(http.MethodGet, conversation("load")+"?stream=1", "", "local", ""), 401)
	check(request(http.MethodGet, conversation("load")+"?stream=1", "member", "local", ""), 404)
	check(request(http.MethodGet, conversation("load")+"?stream=1", "owner", "https://elsewhere.invalid", ""), 403)
	check(request(http.MethodGet, conversation("load")+"?stream=1&node=remote", "owner", "local", ""), 400)
	openStream := func(req *http.Request) (*http.Response, *bufio.Reader) {
		t.Helper()
		req.Header.Set("Accept", "text/event-stream")
		res, err := client.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { _ = res.Body.Close() })
		if res.StatusCode != 200 || res.Header.Get("Content-Type") != "text/event-stream" || res.Header.Get("Cache-Control") != "no-store" {
			t.Fatalf("invalid SSE response: %v %v", res.Status, res.Header)
		}
		return res, bufio.NewReader(res.Body)
	}
	const browserChat = "/api/events?session=session-claude-load&owner=local&since=3"
	check(request(http.MethodGet, "/api/events", "", "local", ""), 401)
	check(request(http.MethodGet, "/api/events", "owner", "https://elsewhere.invalid", ""), 403)
	check(request(http.MethodPost, "/api/events", "owner", "local", ""), 405)
	browserStream := func(req *http.Request) (func(string, string) sse.Event, func()) {
		t.Helper()
		res, stream := openStream(req)
		next, stop := iter.Pull2(sse.Read(stream, nil))
		close := func() { _ = res.Body.Close(); stop() }
		t.Cleanup(close)
		return func(kind, id string) sse.Event {
			t.Helper()
			event, err, ok := next()
			if !ok || err != nil || string(event.Type) != kind || (id != "" && event.LastEventID != id) {
				t.Fatalf("wanted browser event %q %q, got %+v (%v)", kind, id, event, err)
			}
			return event
		}, close
	}
	stateFrame := func(event sse.Event) {
		t.Helper()
		var message struct {
			Topic, Node string
			Tables      []string
		}
		if err := json.Unmarshal([]byte(event.Data), &message); err != nil || message.Topic != "state" || message.Node != "" || strings.Join(message.Tables, ",") != "sessions,conversation_events" {
			t.Fatalf("invalid state message %q (%v)", event.Data, err)
		}
	}
	plain, closePlain := browserStream(request(http.MethodGet, "/api/events", "owner", "", ""))
	browser, closeBrowser := browserStream(request(http.MethodGet, browserChat, "owner", "", ""))
	member, closeMember := browserStream(request(http.MethodGet, browserChat, "member", "", ""))
	if event := member("conversation_fallback", ""); event.Data != "{}" {
		t.Fatalf("unexpected private-session fallback data %q", event.Data)
	}
	original, live := openStream(request(http.MethodGet, conversation("load")+"?since=3", "owner", "local", ""))
	pending := make(chan error, 1)
	req := request(http.MethodPost, conversation("load")+"/native-prompt", "owner", "local", text)
	go func() {
		res, err := client.Do(req)
		if err == nil {
			defer res.Body.Close()
			var reply struct{ StopReason string }
			err = json.NewDecoder(res.Body).Decode(&reply)
			if err == nil && (res.StatusCode != 200 || reply.StopReason != "end_turn") {
				err = fmt.Errorf("loaded prompt status %d, stop reason %q", res.StatusCode, reply.StopReason)
			}
		}
		pending <- err
	}()
	promptEvent := readClaudeEvent(t, live, 4, "prompt")
	firstChunk := readClaudeEvent(t, live, 5, "agent_message_chunk")
	if !strings.Contains(string(firstChunk.Payload), "fixture reply: ") {
		t.Fatalf("first live chunk was %s", firstChunk.Payload)
	}
	stateFrame(plain("", ""))
	stateFrame(browser("", ""))
	stateFrame(member("", ""))
	for _, entry := range []acp.LogEntry{promptEvent, firstChunk} {
		frame := browser("conversation", fmt.Sprintf("session-claude-load:%d", entry.Seq))
		var wire acp.LogEntry
		if err := json.Unmarshal([]byte(frame.Data), &wire); err != nil || wire.Seq != entry.Seq || wire.Kind != entry.Kind || string(wire.Payload) != string(entry.Payload) {
			t.Fatalf("browser SSE and session SSE disagree at seq %d", entry.Seq)
		}
	}
	closeBrowser()
	closeMember()
	select {
	case err := <-pending:
		t.Fatalf("prompt returned before release: %v", err)
	default:
	}
	_ = original.Body.Close()
	write(capture+".release", "")
	if err := <-pending; err != nil {
		t.Fatal(err)
	}
	stateFrame(plain("", ""))
	closePlain()
	browserResume := request(http.MethodGet, browserChat, "owner", "", "")
	browserResume.Header.Set("Last-Event-ID", "session-claude-load:5")
	browser, closeBrowser = browserStream(browserResume)
	browser("conversation", "session-claude-load:6")
	browser("conversation", "session-claude-load:7")
	closeBrowser()
	reconnect := request(http.MethodGet, conversation("load")+"?stream=1&since=4", "owner", "local", "")
	reconnect.Header.Set("Last-Event-ID", "5")
	resumed, replay := openStream(reconnect)
	secondChunk := readClaudeEvent(t, replay, 6, "agent_message_chunk")
	stopEvent := readClaudeEvent(t, replay, 7, "turn_end")
	_ = resumed.Body.Close()
	prompt("new", "owner", "local", "", text, 200)
	var stored []acp.LogEntry
	saved := check(request(http.MethodGet, conversation("load"), "owner", "local", ""), 200)
	decoder := json.NewDecoder(strings.NewReader(saved))
	for decoder.More() {
		var entry acp.LogEntry
		if err := decoder.Decode(&entry); err != nil {
			t.Fatal(err)
		}
		stored = append(stored, entry)
	}
	if len(stored) != 5 || stored[0].Seq != 3 || !strings.Contains(string(stored[0].Payload), "prior Go history") || acp.ReduceLog(stored).Working {
		t.Fatalf("incompatible saved transcript: %s", saved)
	}
	for i, delivered := range []acp.LogEntry{promptEvent, firstChunk, secondChunk, stopEvent} {
		durable := stored[i+1]
		if durable.Seq != delivered.Seq || durable.TS != delivered.TS || durable.Kind != delivered.Kind || string(durable.Payload) != string(delivered.Payload) {
			t.Fatalf("SSE and NDJSON disagree at sequence %d", delivered.Seq)
		}
	}
	written, err := os.ReadFile(capture + ".prompts")
	if err != nil || string(written) != "new-fixture\tsynthetic line\nsecond line\nsaved-fixture\tsynthetic line\nsecond line\nnew-fixture\tsynthetic line\nsecond line\n" {
		t.Fatalf("unexpected wire prompt capture %q (%v)", written, err)
	}
	call("permission", "owner", "local", "", "", 200)
	permissionStream, asks := openStream(request(http.MethodGet, conversation("permission"), "owner", "", ""))
	clicked := func(actor, origin, id, option string, status int) {
		t.Helper()
		body, err := json.Marshal(map[string]string{"request_id": id, "option_id": option})
		if err != nil {
			t.Fatal(err)
		}
		response := check(request(http.MethodPost, conversation("permission")+"/permission", actor, origin, string(body)), status)
		if status == 200 && strings.TrimSpace(response) != "{\"accepted\":true}" {
			t.Fatalf("answer response: %q", response)
		}
	}
	permissionDone := make(chan error, 1)
	askPrompt := request(http.MethodPost, conversation("permission")+"/native-prompt", "owner", "local", text)
	go func() {
		resp, err := client.Do(askPrompt)
		if err == nil {
			defer resp.Body.Close()
			if resp.StatusCode != 200 {
				err = fmt.Errorf("permission turn status %d", resp.StatusCode)
			}
		}
		permissionDone <- err
	}()
	readRequest := func(seq int64) string {
		t.Helper()
		entry := readClaudeEvent(t, asks, seq, "permission_request")
		var payload struct {
			RequestID  string
			ToolCallID string
			Tool       string
			Summary    string
			Options    []struct{ ID, Label, Kind string }
		}
		if err := json.Unmarshal(entry.Payload, &payload); err != nil || !strings.HasPrefix(payload.RequestID, "permission-") ||
			payload.ToolCallID != "synthetic-tool" || payload.Tool != "read" || payload.Summary != "Read synthetic input" ||
			len(payload.Options) != 2 || payload.Options[0].ID != "allow-read" || payload.Options[1].Kind != "reject_once" {
			t.Fatalf("invalid permission card payload: %s (%v)", entry.Payload, err)
		}
		return payload.RequestID
	}
	readAnswer := func(seq int64, id, option string) {
		t.Helper()
		entry := readClaudeEvent(t, asks, seq, "permission_result")
		var payload struct{ RequestID, OptionID string }
		if err := json.Unmarshal(entry.Payload, &payload); err != nil || payload.RequestID != id || payload.OptionID != option {
			t.Fatalf("invalid permission result: %s (%v)", entry.Payload, err)
		}
	}
	readClaudeEvent(t, asks, 1, "prompt")
	firstRequest := readRequest(2)
	clicked("", "local", firstRequest, "allow-read", 401)
	clicked("owner", "https://elsewhere.invalid", firstRequest, "allow-read", 403)
	clicked("member", "local", firstRequest, "allow-read", 403)
	clicked("owner", "local", firstRequest, "invented", 400)
	clicked("owner", "local", "stale-id", "allow-read", 409)
	clicked("owner", "local", firstRequest, "allow-read", 200)
	readAnswer(3, firstRequest, "allow-read")
	secondRequest := readRequest(4)
	if firstRequest == secondRequest {
		t.Fatal("reused a browser permission ID")
	}
	clicked("owner", "local", firstRequest, "deny-read", 409)
	clicked("owner", "local", secondRequest, "deny-read", 200)
	readAnswer(5, secondRequest, "deny-read")
	readClaudeEvent(t, asks, 6, "turn_end")
	if err := <-permissionDone; err != nil {
		t.Fatal(err)
	}
	clicked("owner", "local", secondRequest, "deny-read", 409)
	_ = permissionStream.Body.Close()
	call("elicitation", "owner", "local", "", "", 200)
	formPID, err := os.ReadFile(capture + ".elicitation-pid")
	var formProcess int
	if err != nil {
		t.Fatal(err)
	}
	if _, err := fmt.Sscanf(string(formPID), "%d", &formProcess); err != nil || formProcess <= 0 {
		t.Fatalf("invalid elicitation fixture PID: %q (%v)", formPID, err)
	}
	pids = append(pids, formProcess)
	formStream, forms := openStream(request(http.MethodGet, conversation("elicitation"), "owner", "", ""))
	formPrompt := func(status int) <-chan error {
		done := make(chan error, 1)
		req := request(http.MethodPost, conversation("elicitation")+"/native-prompt", "owner", "local", text)
		go func() {
			resp, err := client.Do(req)
			if err == nil {
				_ = resp.Body.Close()
				if resp.StatusCode != status {
					err = fmt.Errorf("elicitation turn status %d, want %d", resp.StatusCode, status)
				}
			}
			done <- err
		}()
		return done
	}
	readForm := func(seq int64) string {
		t.Helper()
		entry := readClaudeEvent(t, forms, seq, "elicitation")
		var card struct {
			ElicitationID string
			Prompt        string
			Fields        []struct {
				Key, Title string
				Multiple   bool
				Options    []struct{ Value, Label, Description string }
			}
		}
		if err := json.Unmarshal(entry.Payload, &card); err != nil || !strings.HasPrefix(card.ElicitationID, "elicitation-") ||
			card.Prompt != "Please answer the following questions." || len(card.Fields) != 3 ||
			card.Fields[0].Key != "question_0" || len(card.Fields[0].Options) != 1 ||
			card.Fields[0].Options[0].Label != "Direct" || card.Fields[0].Options[0].Description != "No indirection" ||
			card.Fields[1].Key != "question_0_custom" || card.Fields[1].Title != "Other" || len(card.Fields[1].Options) != 0 ||
			card.Fields[2].Key != "question_1" || !card.Fields[2].Multiple || len(card.Fields[2].Options) != 2 {
			t.Fatalf("invalid elicitation card: %s (%v)", entry.Payload, err)
		}
		return card.ElicitationID
	}
	answerForm := func(actor, origin, id, value string, status int) {
		t.Helper()
		body, err := json.Marshal(map[string]string{"elicitation_id": id, "value": value})
		if err != nil {
			t.Fatal(err)
		}
		response := check(request(http.MethodPost, conversation("elicitation")+"/elicitation", actor, origin, string(body)), status)
		if status == 200 && strings.TrimSpace(response) != `{"accepted":true}` {
			t.Fatalf("elicitation response: %q", response)
		}
	}
	formDone := formPrompt(200)
	readClaudeEvent(t, forms, 1, "prompt")
	firstForm := readForm(2)
	browserForm, closeBrowserForm := browserStream(request(http.MethodGet, "/api/events?session=session-claude-elicitation&owner=local&since=1", "owner", "", ""))
	if event := browserForm("conversation", "session-claude-elicitation:2"); !strings.Contains(event.Data, firstForm) {
		t.Fatalf("browser replay lost the pending elicitation: %s", event.Data)
	}
	closeBrowserForm()
	const formValue = `{"question_0":"direct","question_0_custom":"A synthetic note","question_1":["a","b"]}`
	answerForm("", "local", firstForm, formValue, 401)
	answerForm("owner", "https://elsewhere.invalid", firstForm, formValue, 403)
	answerForm("member", "local", firstForm, formValue, 403)
	answerForm("owner", "local", firstForm, "{", 400)
	answerForm("owner", "local", firstForm, `{"question_0":"unknown"}`, 400)
	answerForm("owner", "local", firstForm, `{"question_1":"a"}`, 400)
	check(request(http.MethodPost, conversation("elicitation")+"/elicitation", "owner", "local", `{"elicitation_id":"irrelevant","value":false}`), 400)
	answerForm("owner", "local", "stale-form", formValue, 409)
	wrongRoute := fmt.Sprintf(`{"request_id":%q,"option_id":"direct"}`, firstForm)
	check(request(http.MethodPost, conversation("elicitation")+"/permission", "owner", "local", wrongRoute), 409)
	select {
	case err := <-formDone:
		t.Fatalf("turn finished before the authorized answer: %v", err)
	default:
	}
	answerForm("owner", "local", firstForm, formValue, 200)
	readFormResult := func(seq int64, id, value string) {
		t.Helper()
		entry := readClaudeEvent(t, forms, seq, "elicitation_result")
		var result struct{ ElicitationID, Value string }
		if err := json.Unmarshal(entry.Payload, &result); err != nil || result.ElicitationID != id || result.Value != value {
			t.Fatalf("invalid elicitation result: %s (%v)", entry.Payload, err)
		}
	}
	readFormResult(3, firstForm, formValue)
	secondForm := readForm(4)
	if firstForm == secondForm {
		t.Fatal("reused a browser elicitation ID")
	}
	answerForm("owner", "local", firstForm, "{}", 409)
	answerForm("owner", "local", secondForm, "{}", 200)
	readFormResult(5, secondForm, "{}")
	readClaudeEvent(t, forms, 6, "turn_end")
	if err := <-formDone; err != nil {
		t.Fatal(err)
	}
	answerForm("owner", "local", secondForm, "{}", 409)
	_ = formStream.Body.Close()
	call("cancel", "owner", "local", "", "", 200)
	cancelStream, cancelEvents := openStream(request(http.MethodGet, conversation("cancel"), "owner", "", ""))
	var committed []acp.LogEntry
	readCancelEvent := func(kind string) acp.LogEntry {
		t.Helper()
		entry := readClaudeEvent(t, cancelEvents, int64(len(committed)+1), kind)
		committed = append(committed, entry)
		return entry
	}
	readTurnID := func(raw []byte) string {
		t.Helper()
		var payload struct{ PreparedTurnID string }
		if err := json.Unmarshal(raw, &payload); err != nil || len(payload.PreparedTurnID) != 32 {
			t.Fatalf("missing prepared turn ID: %s (%v)", raw, err)
		}
		return payload.PreparedTurnID
	}
	startCancelPrompt := func(reason string) <-chan error {
		done := make(chan error, 1)
		req := request(http.MethodPost, conversation("cancel")+"/native-prompt", "owner", "local", text)
		go func() {
			resp, err := client.Do(req)
			if err == nil {
				defer resp.Body.Close()
				var reply struct{ StopReason string }
				err = json.NewDecoder(resp.Body).Decode(&reply)
				if err == nil && (resp.StatusCode != 200 || reply.StopReason != reason) {
					err = fmt.Errorf("cancel fixture status %d, stop reason %q, want %q", resp.StatusCode, reply.StopReason, reason)
				}
			}
			done <- err
		}()
		return done
	}
	stopTurn := func(actor, origin, query, key, body string, status int) {
		t.Helper()
		req := request(http.MethodPost, conversation("cancel")+"/cancel"+query, actor, origin, body)
		req.Header.Set("Idempotency-Key", key)
		if reply := check(req, status); status == 200 && strings.TrimSpace(reply) != `{"cancelled":true}` {
			t.Fatalf("unexpected cancellation response: %q", reply)
		}
	}
	firstCancel := startCancelPrompt("cancelled")
	firstTurn := readTurnID(readCancelEvent("prompt").Payload)
	firstTarget := "?prepared_turn=" + firstTurn
	readCancelEvent("agent_message_chunk")
	var cancelForm struct{ ElicitationID string }
	if err := json.Unmarshal(readCancelEvent("elicitation").Payload, &cancelForm); err != nil || cancelForm.ElicitationID == "" {
		t.Fatalf("no pending form to cancel: %v", err)
	}
	resumeCancel, closeCancelReplay := browserStream(request(http.MethodGet, "/api/events?session=session-claude-cancel&owner=local", "owner", "", ""))
	replayFrame := resumeCancel("conversation", "session-claude-cancel:1")
	var replayed acp.LogEntry
	if err := json.Unmarshal([]byte(replayFrame.Data), &replayed); err != nil || readTurnID(replayed.Payload) != firstTurn {
		t.Fatalf("browser replay changed the Stop target: %s (%v)", replayFrame.Data, err)
	}
	closeCancelReplay()
	stopTurn("", "local", firstTarget, "missing-cookie", "", 401)
	stopTurn("member", "local", firstTarget, "other-account", "", 403)
	stopTurn("owner", "https://elsewhere.invalid", firstTarget, "other-origin", "", 403)
	stopTurn("owner", "local", firstTarget+"&node=remote", "wrong-node", "", 400)
	stopTurn("owner", "local", "", "unscoped", "", 400)
	stopTurn("owner", "local", firstTarget+"&prepared_turn="+firstTurn, "ambiguous", "", 400)
	stopTurn("owner", "local", firstTarget, "wrong-kind", `{"subagent":"other"}`, 400)
	stopTurn("owner", "local", firstTarget, "first-stop", "", 200)
	var formWithdrawal struct {
		ElicitationID string
		Cancelled     bool
	}
	if err := json.Unmarshal(readCancelEvent("elicitation_result").Payload, &formWithdrawal); err != nil ||
		formWithdrawal.ElicitationID != cancelForm.ElicitationID || !formWithdrawal.Cancelled {
		t.Fatalf("Stop did not withdraw the pending form: %+v (%v)", formWithdrawal, err)
	}
	readCancelEvent("turn_end")
	if err := <-firstCancel; err != nil {
		t.Fatal(err)
	}
	lateForm := fmt.Sprintf(`{"elicitation_id":%q,"value":"{}"}`, cancelForm.ElicitationID)
	check(request(http.MethodPost, conversation("cancel")+"/elicitation", "owner", "local", lateForm), 409)
	secondCancel := startCancelPrompt("end_turn")
	secondTurn := readTurnID(readCancelEvent("prompt").Payload)
	readCancelEvent("agent_message_chunk")
	if firstTurn == secondTurn {
		t.Fatal("successor reused the preceding turn's Stop target")
	}
	stopTurn("owner", "local", firstTarget, "first-stop", "", 409) // Retry after the successor started.
	stopTurn("owner", "local", firstTarget, "late-new-stop", "", 409)
	write(capture+".cancel-release", "")
	readCancelEvent("turn_end")
	if err := <-secondCancel; err != nil {
		t.Fatal(err)
	}
	thirdCancel := startCancelPrompt("cancelled")
	thirdTurn := readTurnID(readCancelEvent("prompt").Payload)
	readCancelEvent("agent_message_chunk")
	stopTurn("owner", "local", "?prepared_turn="+thirdTurn, "third-stop", "", 200)
	readCancelEvent("turn_end")
	if err := <-thirdCancel; err != nil {
		t.Fatal(err)
	}
	_ = cancelStream.Body.Close()
	wireStops, err := os.ReadFile(capture + ".cancels")
	if err != nil || string(wireStops) != "1\n3\n" {
		t.Fatalf("wrong wire cancellation targets: %q (%v)", wireStops, err)
	}
	var cancelPID int
	if raw, err := os.ReadFile(capture + ".cancel-pid"); err != nil {
		t.Fatal(err)
	} else if _, err := fmt.Sscanf(string(raw), "%d", &cancelPID); err != nil || syscall.Kill(cancelPID, 0) != syscall.ESRCH {
		t.Fatalf("adapter survived unconfirmed cancellation: %q (%v)", raw, err)
	}
	worker := startFixtureConversationWorker(t, strings.Repeat("d", 64), nil)
	worker.record.ID = "session-claude-cancel"
	putFixtureWorker(t, home, "session-claude-cancel", worker.record)
	check(request(http.MethodDelete, conversation("cancel")+"/queue/"+cancelQueueID, "owner", "local", ""), 200)
	stopTurn("owner", "local", firstTarget, "first-stop", "", 409)
	if worker.requests.Load() != 1 || worker.cancels.Load() != 0 {
		t.Fatal("prepared stop reached the successor worker")
	}
	stopTurn("owner", "local", "", "cancel-fixture-request", "{}", 200)
	if worker.cancels.Load() != 1 {
		t.Fatal("existing worker Stop did not reach the worker")
	}
	call("drop", "owner", "local", "", "", 200)
	prompt("drop", "owner", "local", "", text, 502)
	prompt("drop", "owner", "local", "", text, 409)
	started := time.Now()
	call("stall", "owner", "local", "", "", 502)
	if elapsed := time.Since(started); elapsed < 4*time.Second || elapsed > 7*time.Second {
		t.Fatalf("startup deadline took %s", elapsed)
	}
	lease := flock.New(generation.Root() + ".lease")
	defer lease.Close()
	if locked, err := lease.TryLock(); err != nil || locked {
		t.Fatalf("running adapter did not keep its generation lease: %v", err)
	}
	call("hold", "owner", "local", "", "", 200)
	heldStream, heldEvents := openStream(request(http.MethodGet, conversation("hold"), "owner", "local", ""))
	holdRequest := request(http.MethodPost, conversation("hold")+"/native-prompt", "owner", "local", text)
	held := make(chan error, 1)
	go func() {
		res, err := client.Do(holdRequest)
		if err == nil {
			_ = res.Body.Close()
			if res.StatusCode != 502 {
				err = fmt.Errorf("held turn ended with %d, want 502", res.StatusCode)
			}
		}
		held <- err
	}()
	readClaudeEvent(t, heldEvents, 1, "prompt")
	readClaudeEvent(t, heldEvents, 2, "permission_request")
	timeout := time.Now().Add(4 * time.Second)
	var adapterPID, descendant int
	for {
		if raw, err := os.ReadFile(capture + ".hold"); err == nil {
			if _, err := fmt.Sscanf(string(raw), "%d %d", &adapterPID, &descendant); err == nil {
				break
			}
		}
		if time.Now().After(timeout) {
			t.Fatal("adapter did not receive the held prompt")
		}
		time.Sleep(10 * time.Millisecond)
	}
	pids = append(pids, adapterPID)
	if syscall.Kill(descendant, 0) != nil {
		t.Fatal("synthetic descendant failed to start")
	}
	const resumeID = "session-claude-resume"
	checkResume := func(nativeID, state string) {
		t.Helper()
		response := check(request(http.MethodGet, "/api/sessions/"+resumeID, "owner", "", ""), 200)
		var info session.SessionInfo
		if err := json.Unmarshal([]byte(response), &info); err != nil || info.AgentSessionID != nativeID || info.ConversationState != state {
			t.Fatalf("saved resume state: %s (%v)", response, err)
		}
	}
	goStore := openCrewThreadStore(t, home)
	defer goStore.Close()
	checkpointFailure := func(enabled bool) {
		t.Helper()
		query := "DROP TRIGGER reject_resume_checkpoint"
		if enabled {
			query = `CREATE TRIGGER reject_resume_checkpoint BEFORE UPDATE OF agent_session_id ON sessions
				WHEN OLD.id='session-claude-resume' BEGIN SELECT RAISE(ABORT,'fixture checkpoint failure'); END `
		}
		if _, err := goStore.DB.Exec(query); err != nil {
			t.Fatal(err)
		}
	}
	latestLaunch := func(method, id string) int {
		t.Helper()
		raw, err := os.ReadFile(capture)
		if err != nil {
			t.Fatal(err)
		}
		lines := strings.Split(strings.TrimSpace(string(raw)), "\n")
		var row struct {
			Method, NativeID string
			PID              int
		}
		if err := json.Unmarshal([]byte(lines[len(lines)-1]), &row); err != nil || row.Method != method || row.NativeID != id || row.PID < 1 {
			t.Fatalf("unexpected resumed ACP handshake: %+v (%v)", row, err)
		}
		return row.PID
	}
	write(capture+".fail-initialize", "")
	call("resume", "owner", "local", "", "", 502)
	checkResume("", "starting")
	prompt("resume", "owner", "local", "", text, 409)
	if err := os.Remove(capture + ".fail-initialize"); err != nil {
		t.Fatal(err)
	}
	checkpointFailure(true)
	call("resume", "owner", "local", "", "", 500)
	if pid := latestLaunch("session/new", ""); syscall.Kill(pid, 0) != syscall.ESRCH {
		t.Fatalf("failed checkpoint left adapter %d alive", pid)
	}
	checkResume("", "starting")
	prompt("resume", "owner", "local", "", text, 409)
	checkpointFailure(false)
	call("resume", "owner", "local", "", "", 200)
	checkResume("new-fixture", "idle")
	pids = append(pids, latestLaunch("session/new", ""))
	if tail := check(request(http.MethodGet, conversation("resume"), "owner", "", ""), 200); strings.TrimSpace(tail) != "" {
		t.Fatalf("launch before the first prompt wrote a transcript: %s", tail)
	}
	check(request(http.MethodGet, "/healthz", "", "", ""), 200)
	prompt("hold", "owner", "local", "", text, 409)
	adapterBytes, err := os.ReadFile(cached)
	if err != nil {
		t.Fatal(err)
	}
	write(cached, "corrupt")
	call("corrupt", "owner", "local", "", "", 502)
	formStream, forms = openStream(request(http.MethodGet, conversation("elicitation")+"?since=6", "owner", "", ""))
	heldForm := formPrompt(502)
	readClaudeEvent(t, forms, 7, "prompt")
	thirdForm := readForm(8)
	stopGateway := func(done <-chan error) {
		t.Helper()
		ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
		defer cancel()
		stop := exec.CommandContext(ctx, binary, "gateway", "stop")
		stop.Env = append(os.Environ(), "AGENTPACK_HOME="+home)
		if output, err := stop.CombinedOutput(); err != nil {
			t.Fatalf("stop gateway: %s (%v)", output, err)
		}
		select {
		case err := <-done:
			if err != nil {
				t.Fatal(err)
			}
		case <-ctx.Done():
			t.Fatal(ctx.Err())
		}
	}
	stopGateway(stopped)
	// Shutdown closes the live connection even with a prompt still awaiting its adapter.
	if _, err := io.ReadAll(heldEvents); err != nil && err != io.ErrUnexpectedEOF {
		t.Fatalf("reading stream through shutdown: %v", err)
	}
	_ = heldStream.Body.Close()
	if err := <-held; err != nil {
		t.Fatal(err)
	}
	_ = formStream.Body.Close()
	if err := <-heldForm; err != nil {
		t.Fatal(err)
	}
	if raw, err := os.ReadFile(fmt.Sprintf("/proc/%d/stat", descendant)); err == nil && !strings.Contains(string(raw), ") Z ") {
		t.Fatalf("adapter process group left descendant %d running", descendant)
	}
	stoppedLog, _, stoppedTruncated, err := network.StoredConversationTail(t.Context(), goStore.DB, "session-claude-cancel", 0)
	if err != nil || stoppedTruncated || len(stoppedLog) != len(committed) || acp.ReduceLog(stoppedLog).NeedsYou {
		t.Fatalf("cancellation lost or left open committed history: %+v (%v)", stoppedLog, err)
	}
	for i, row := range stoppedLog {
		if want := committed[i]; row.Seq != want.Seq || row.TS != want.TS || row.Kind != want.Kind || string(row.Payload) != string(want.Payload) {
			t.Fatalf("cancellation changed committed event %d", row.Seq)
		}
	}
	entries, last, truncated, err := network.StoredConversationTail(t.Context(), goStore.DB, "session-claude-load", 3)
	if err != nil || last != 7 || truncated || len(entries) != 4 {
		t.Fatalf("Go saved-history reader returned %d entries at %d, truncated=%t (%v)", len(entries), last, truncated, err)
	}
	for i, entry := range entries {
		if entry.Kind != stored[i+1].Kind || entry.Seq != stored[i+1].Seq || string(entry.Payload) != string(stored[i+1].Payload) {
			t.Fatalf("Go and Rust read different saved event %d", entry.Seq)
		}
	}
	var savedID string
	if err := goStore.DB.QueryRow("SELECT agent_session_id FROM sessions WHERE id='session-claude-new'").Scan(&savedID); err != nil || savedID != "new-fixture" {
		t.Fatalf("new native ID was not recorded: %q (%v)", savedID, err)
	}
	drop, last, _, err := network.StoredConversationTail(t.Context(), goStore.DB, "session-claude-drop", 0)
	if err != nil || last != 2 || len(drop) != 2 || drop[0].Kind != "prompt" || drop[1].Kind != "turn_end" || !strings.Contains(string(drop[1].Payload), "error") {
		t.Fatalf("missing failure transcript: %+v (%v)", drop, err)
	}
	heldLog, _, _, err := network.StoredConversationTail(t.Context(), goStore.DB, "session-claude-hold", 0)
	if err != nil || len(heldLog) != 4 || heldLog[2].Kind != "permission_result" ||
		!strings.Contains(string(heldLog[2].Payload), "cancelled") || heldLog[3].Kind != "turn_end" || acp.ReduceLog(heldLog).NeedsYou {
		t.Fatalf("shutdown did not withdraw the pending permission: %+v (%v)", heldLog, err)
	}
	formLog, _, _, err := network.StoredConversationTail(t.Context(), goStore.DB, "session-claude-elicitation", 0)
	if err != nil || len(formLog) != 10 || formLog[8].Kind != "elicitation_result" || formLog[9].Kind != "turn_end" || acp.ReduceLog(formLog).NeedsYou {
		t.Fatalf("shutdown did not withdraw the pending form: %+v (%v)", formLog, err)
	}
	var withdrawn struct {
		ElicitationID string
		Cancelled     bool
	}
	if err := json.Unmarshal(formLog[8].Payload, &withdrawn); err != nil || withdrawn.ElicitationID != thirdForm || !withdrawn.Cancelled {
		t.Fatalf("wrong elicitation withdrawn: %+v (%v)", withdrawn, err)
	}
	for _, pid := range pids {
		if err := syscall.Kill(pid, 0); err != syscall.ESRCH {
			t.Fatalf("adapter process was not reaped: %d (%v)", pid, err)
		}
	}
	if locked, err := lease.TryLock(); err != nil || !locked {
		t.Fatalf("gateway did not release its generation lease: %v", err)
	}
	if err := lease.Unlock(); err != nil {
		t.Fatal(err)
	}
	write(cached, string(adapterBytes))
	record, gatewayProcess, stopped := startManagedRust(t, binary, home)
	originURL = "http://" + record.Address
	call("resume", "member", "local", "", "", 403)
	call("resume", "owner", "local", "", "", 200)
	resumePID := latestLaunch("session/load", "new-fixture")
	checkResume("new-fixture", "idle")
	stream, interruptedEvents := openStream(request(http.MethodGet, conversation("resume"), "owner", "", ""))
	interruptedRequest := request(http.MethodPost, conversation("resume")+"/native-prompt", "owner", "local", `{"text":"interrupt this turn"}`)
	interrupted := make(chan *http.Response, 1)
	go func() {
		res, _ := client.Do(interruptedRequest)
		if res != nil {
			_ = res.Body.Close()
		}
		interrupted <- res
	}()
	interruptedRows := []acp.LogEntry{
		readClaudeEvent(t, interruptedEvents, 1, "prompt"),
		readClaudeEvent(t, interruptedEvents, 2, "agent_message_chunk"),
	}
	checkResume("new-fixture", "working")
	write(capture+".interrupt-question", "")
	interruptedRows = append(interruptedRows, readClaudeEvent(t, interruptedEvents, 3, "elicitation"))
	checkResume("new-fixture", "needs_you")
	if err := gatewayProcess.Kill(); err != nil {
		t.Fatal(err)
	}
	if err := <-stopped; err == nil {
		t.Fatal("expected the interrupted gateway to be killed")
	}
	_ = stream.Body.Close()
	if res := <-interrupted; res != nil {
		t.Fatalf("interrupted prompt got HTTP %d", res.StatusCode)
	}
	deadline := time.Now().Add(2 * time.Second)
	for syscall.Kill(resumePID, 0) == nil {
		if raw, err := os.ReadFile(fmt.Sprintf("/proc/%d/stat", resumePID)); err == nil && strings.Contains(string(raw), ") Z ") {
			break
		}
		if time.Now().After(deadline) {
			t.Fatalf("interrupted adapter %d is still live", resumePID)
		}
		time.Sleep(10 * time.Millisecond)
	}
	record, _, stopped = startManagedRust(t, binary, home)
	originURL = "http://" + record.Address
	checkResume("new-fixture", "needs_you")
	call("resume", "owner", "https://elsewhere.invalid", "", "", 403)
	call("resume", "member", "local", "", "", 403)
	checkpointFailure(true)
	call("resume", "owner", "local", "", "", 500)
	if pid := latestLaunch("session/load", "new-fixture"); syscall.Kill(pid, 0) != syscall.ESRCH {
		t.Fatalf("failed resume checkpoint left adapter %d alive", pid)
	}
	checkResume("new-fixture", "needs_you")
	beforeResume, last, _, err := network.StoredConversationTail(t.Context(), goStore.DB, resumeID, 0)
	if err != nil || last != 3 || len(beforeResume) != 3 {
		t.Fatalf("failed checkpoint changed the interrupted transcript: %+v (%v)", beforeResume, err)
	}
	checkpointFailure(false)
	call("resume", "owner", "local", "", "", 200)
	resumedPID := latestLaunch("session/load", "new-fixture")
	call("resume", "owner", "local", "", "", 200)
	if pid := latestLaunch("session/load", "new-fixture"); pid != resumedPID {
		t.Fatalf("idempotent resume spawned a second adapter: %d and %d", resumedPID, pid)
	}
	checkResume("new-fixture", "idle")
	resumedLog, last, _, err := network.StoredConversationTail(t.Context(), goStore.DB, resumeID, 0)
	if err != nil || last != 4 || len(resumedLog) != 4 || resumedLog[3].Kind != "turn_end" ||
		string(resumedLog[3].Payload) != `{"stopReason":"error"}` || acp.ReduceLog(resumedLog).NeedsYou || acp.ReduceLog(resumedLog).Working {
		t.Fatalf("resume did not settle the interrupted turn: %+v (%v)", resumedLog, err)
	}
	for i, original := range interruptedRows {
		row := resumedLog[i]
		if row.Seq != original.Seq || row.TS != original.TS || row.Kind != original.Kind || string(row.Payload) != string(original.Payload) {
			t.Fatalf("resuming changed committed event %d", row.Seq)
		}
	}
	prompt("resume", "owner", "local", "", text, 200)
	checkResume("new-fixture", "idle")
	stopGateway(stopped)
	if err := syscall.Kill(resumedPID, 0); err != syscall.ESRCH {
		t.Fatalf("resumed adapter was not reaped: %d (%v)", resumedPID, err)
	}
}

func readClaudeEvent(t *testing.T, stream *bufio.Reader, seq int64, kind string) acp.LogEntry {
	t.Helper()
	id, err := stream.ReadString('\n')
	if err != nil || id != fmt.Sprintf("id: %d\n", seq) {
		t.Fatalf("SSE wanted ID %d, got %q (%v)", seq, id, err)
	}
	payload, err := stream.ReadString('\n')
	var entry acp.LogEntry
	if err != nil || !strings.HasPrefix(payload, "data: ") || json.Unmarshal([]byte(strings.TrimPrefix(payload, "data: ")), &entry) != nil || entry.Seq != seq || entry.Kind != kind {
		t.Fatalf("invalid SSE event %q (%v)", payload, err)
	}
	if line, err := stream.ReadString('\n'); err != nil || line != "\n" {
		t.Fatalf("invalid SSE frame terminator %q (%v)", line, err)
	}
	return entry
}

func installClaudeLaunchFixture(home string, write func(string, string)) string {
	const name = "@agentclientprotocol/claude-agent-acp"
	const version = "0.100.0"
	const bin = "index.cjs"
	const script = `const fs = require('node:fs');
let lastId = 0;
let promptId, answered = 0, formAnswered = 0, forms = false;
let unsupportedFormChecked = false;
let cancelTurn = 0, cancelPrompt, pendingFormCancelled = false;
const send = (frame) => console.log(JSON.stringify({jsonrpc:'2.0',...frame}));
const ask = (sessionId) => send({id:'reused-permission-id',method:'session/request_permission',params:{
  sessionId, toolCall:{toolCallId:'synthetic-tool',kind:'read',title:'Read synthetic input'},
  options:[{optionId:'allow-read',name:'Allow read',kind:'allow_once'},{optionId:'deny-read',name:'Deny read',kind:'reject_once'}],
}});
const askForm = (sessionId, id = 'reused-form-id') => send({id,method:'elicitation/create',params:{
  sessionId, mode:'form', message:'Please answer the following questions.', requestedSchema:{type:'object',properties:{
    question_1:{type:'array',items:{anyOf:[{const:'a',title:'a'},{const:'b',title:'b'}]}},
    question_0_custom:{type:'string',title:'Other'},
    question_0:{type:'string',oneOf:[{const:'direct',title:'Direct',description:'No indirection'}]},
  }},
}});
require('node:readline').createInterface({input:process.stdin}).on('line',line=>{
  const req = JSON.parse(line);
  if (req.method === 'session/cancel') {
    if ('id' in req || req.params.sessionId !== 'cancel-fixture' || ![1,3].includes(cancelTurn)) process.exit(8);
    fs.appendFileSync(process.env.CLAUDE_FIXTURE_CAPTURE+'.cancels',cancelTurn+'\n');
    if (cancelTurn === 1) pendingFormCancelled = true;
    // The third turn deliberately fails to confirm the cancel. The gateway must discard this adapter.
    else send({id:cancelPrompt,result:{stopReason:'end_turn'}});
    return;
  }
  if (req.id === 'cancel-form') {
    if (!pendingFormCancelled || req.result?.action !== 'cancel') process.exit(9);
    send({id:cancelPrompt,result:{stopReason:'cancelled'}});
    return;
  }
  if (req.id === 'unsupported-url') {
    if (req.result?.action !== 'cancel') process.exit(7);
    unsupportedFormChecked = true;
    askForm('elicitation-fixture');
    return;
  }
  if (req.id === 'reused-form-id') {
    const expected = [{question_0:'direct',question_0_custom:'A synthetic note',question_1:['a','b']},{}][formAnswered];
    if (req.result?.action !== 'accept' || JSON.stringify(req.result.content) !== JSON.stringify(expected)) process.exit(5);
    if (++formAnswered === 1) askForm('elicitation-fixture');
    else send({id:promptId,result:{stopReason:'end_turn'}});
    return;
  }
  if (req.id === 'reused-permission-id') {
    const outcome = req.result?.outcome;
    if (outcome?.outcome !== 'selected' || outcome.optionId !== ['allow-read','deny-read'][answered]) process.exit(4);
    if (++answered === 1) ask('permission-fixture');
    else send({id:promptId,result:{stopReason:'end_turn'}});
    return;
  }
  if (req.id !== ++lastId) process.exit(1);
  let result = {};
  if (req.method === 'initialize') {
    if (fs.existsSync(process.env.CLAUDE_FIXTURE_CAPTURE+'.fail-initialize')) process.exit(10);
    forms = !!req.params.clientCapabilities?.elicitation?.form && !req.params.clientCapabilities?.elicitation?.url;
    result = {protocolVersion:1,agentCapabilities:{loadSession:true}};
  }
  else if (req.method === 'session/prompt') {
    const {sessionId,prompt} = req.params;
    if (!['new-fixture','saved-fixture','drop-fixture','hold-fixture','permission-fixture','elicitation-fixture','cancel-fixture'].includes(sessionId) || prompt.length !== 1 || prompt[0].type !== 'text') process.exit(1);
    fs.appendFileSync(process.env.CLAUDE_FIXTURE_CAPTURE+'.prompts',sessionId+'\t'+prompt[0].text+'\n');
    if (sessionId === 'drop-fixture') process.exit(2);
    if (sessionId === 'permission-fixture') {
      promptId = req.id;
      ask(sessionId);
      return;
    }
    if (sessionId === 'elicitation-fixture') {
      if (!forms) process.exit(6);
      promptId = req.id;
      if (unsupportedFormChecked) askForm(sessionId);
      else send({id:'unsupported-url',method:'elicitation/create',params:{
        sessionId,mode:'url',message:'Unsupported URL',url:'https://example.invalid/',elicitationId:'unsupported-url',
      }});
      return;
    }
    if (sessionId === 'hold-fixture') {
      const child = require('node:child_process').spawn(process.execPath,['-e','setTimeout(()=>{},60000)'],{stdio:'ignore'});
      fs.writeFileSync(process.env.CLAUDE_FIXTURE_CAPTURE+'.hold',process.pid+' '+child.pid);
      ask(sessionId);
      return;
    }
    const chunk = (id,text) => console.log(JSON.stringify({jsonrpc:'2.0',method:'session/update',params:{sessionId:id,update:{sessionUpdate:'agent_message_chunk',content:{type:'text',text}}}}));
    if (sessionId === 'new-fixture' && prompt[0].text === 'interrupt this turn') {
      chunk(sessionId,'committed before interruption');
      const timer = setInterval(() => {
        if (!fs.existsSync(process.env.CLAUDE_FIXTURE_CAPTURE+'.interrupt-question')) return;
        clearInterval(timer);
        askForm(sessionId);
      },10);
      return;
    }
    if (sessionId === 'cancel-fixture') {
      cancelTurn++;
      cancelPrompt = req.id;
      chunk(sessionId,'saved text from turn '+cancelTurn);
      if (cancelTurn === 1) askForm(sessionId, 'cancel-form');
      if (cancelTurn === 2) {
        const timer = setInterval(() => {
          if (!fs.existsSync(process.env.CLAUDE_FIXTURE_CAPTURE+'.cancel-release')) return;
          clearInterval(timer);
          send({id:req.id,result:{stopReason:'end_turn'}});
        },10);
      }
      return;
    }
    chunk('unrelated-fixture','unrelated reply');
    chunk(sessionId,'fixture reply: ');
    if (sessionId === 'saved-fixture') {
      const deadline = Date.now()+6000;
      const timer = setInterval(() => {
        if (Date.now() > deadline) process.exit(3);
        if (!fs.existsSync(process.env.CLAUDE_FIXTURE_CAPTURE+'.release')) return;
        clearInterval(timer);
        chunk(sessionId,sessionId);
        console.log(JSON.stringify({jsonrpc:'2.0',id:req.id,result:{stopReason:'end_turn'}}));
      },10);
      return;
    }
    chunk(sessionId,sessionId);
    result = {stopReason:'end_turn'};
  }
  else {
    if (req.params.sessionId === 'stall-fixture') return;
    if (req.params.sessionId === 'elicitation-fixture') fs.writeFileSync(process.env.CLAUDE_FIXTURE_CAPTURE+'.elicitation-pid',String(process.pid));
    if (req.params.sessionId === 'cancel-fixture') fs.writeFileSync(process.env.CLAUDE_FIXTURE_CAPTURE+'.cancel-pid',String(process.pid));
    const options = req.params._meta.claudeCode.options;
    if (!Array.isArray(req.params.mcpServers) || options.plugins.length !== 1) process.exit(1);
    fs.appendFileSync(process.env.CLAUDE_FIXTURE_CAPTURE,JSON.stringify({method:req.method,cwd:process.cwd(),settings:options.settings,workflow:process.env.CLAUDE_CODE_DISABLE_WORKFLOWS,executable:process.env.CLAUDE_CODE_EXECUTABLE,nativeID:req.params.sessionId,tools:options.disallowedTools,pid:process.pid})+'\n');
    if (req.method === 'session/new') result.sessionId = 'new-fixture';
    if (req.method === 'session/load' && req.params.sessionId === 'new-fixture') {
      send({method:'session/update',params:{sessionId:'new-fixture',update:{sessionUpdate:'agent_message_chunk',content:{type:'text',text:'adapter load replay'}}}});
    }
  }
  console.log(JSON.stringify({jsonrpc:'2.0',id:req.id,result}));
});
`
	relative := "node_modules/" + name
	tree := []mcp.NPMTreeEntry{{Path: relative, Version: version, Integrity: "sha512-fixture"}}
	spec := mcp.TreeSpec{Server: name + "@" + version, Package: name, Version: version, Registry: "https://registry.npmjs.org", Bin: bin, Tree: tree, TreeDigest: mcp.TreeDigest(tree)}
	slot := filepath.Join(home, "adapters", "_agentclientprotocol_claude-agent-acp@"+version)
	key := strings.TrimPrefix(spec.TreeDigest, mcp.TreeDigestPrefix)
	install := filepath.Join(slot, key)
	write(filepath.Join(slot, key+".lock"), "")
	path := filepath.Join(install, relative, bin)
	write(path, script)
	digest := sha256.Sum256([]byte(fmt.Sprintf("%s/%s\x00false\x00%x\n", relative, bin, sha256.Sum256([]byte(script)))))
	write(filepath.Join(install, ".agentpack-tree-complete"), fmt.Sprintf("%s\nfiles-sha256:%x\n", spec.TreeDigest, digest))
	payload, _ := json.Marshal(spec)
	write(filepath.Join(slot, "adapter.json"), string(payload))
	return path
}
