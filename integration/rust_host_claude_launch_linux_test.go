package integration

import (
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
	"syscall"
	"testing"
	"time"

	"github.com/gofrs/flock"
	"github.com/olegpustovit/agentpack/internal/acp"
	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/session"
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

	seedLifecycleState(t, home, "claude-launch-node")
	store := openCrewThreadStore(t, home)
	owner := session.Actor{Kind: "browser", User: "owner@example.com", Incarnation: "owner-fixture"}
	for _, suffix := range []string{"new", "load", "remote", "archived", "other", "already", "corrupt", "stall", "drop", "hold"} {
		info := session.SessionInfo{ID: "session-claude-" + suffix, Harness: "claude", Transport: "acp", Directory: project, DefinitionRoot: project, StartedBy: &owner, Tools: true, ReplaceShell: true}
		if suffix == "load" {
			info.AgentSessionID = "saved-fixture"
		}
		if suffix == "stall" || suffix == "drop" || suffix == "hold" {
			info.AgentSessionID = suffix + "-fixture"
		}
		if suffix == "other" {
			info.Harness = "codex"
		}
		if err := session.UpsertSession(t.Context(), store.DB, info); err != nil {
			t.Fatal(err)
		}
	}
	for _, q := range []string{"UPDATE sessions SET archived_at=1 WHERE id='session-claude-archived'", "UPDATE sessions SET node_id='remote' WHERE id='session-claude-remote'", "UPDATE sessions SET last_seq=3 WHERE id='session-claude-load'"} {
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
	for _, suffix := range []string{"new", "load"} {
		body := prompt(suffix, "owner", "local", "", text, 200)
		if strings.TrimSpace(body) != "{\"stopReason\":\"end_turn\"}" {
			t.Fatalf("unexpected stop response: %q", body)
		}
	}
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
	if len(stored) != 4 || stored[0].Seq != 3 || stored[1].Seq != 4 || stored[3].Seq != 6 ||
		stored[0].Kind != "agent_message_chunk" || stored[1].Kind != "prompt" || stored[2].Kind != "agent_message_chunk" || stored[3].Kind != "turn_end" ||
		!strings.Contains(string(stored[0].Payload), "prior Go history") || !strings.Contains(string(stored[1].Payload), "synthetic line\\nsecond line") ||
		string(stored[2].Payload) != `{"text":{"text":"fixture reply: saved-fixture"}}` || !strings.Contains(string(stored[3].Payload), "end_turn") || acp.ReduceLog(stored).Working {
		t.Fatalf("incompatible saved transcript: %s", saved)
	}
	written, err := os.ReadFile(capture + ".prompts")
	if err != nil || string(written) != "new-fixture\tsynthetic line\nsecond line\nsaved-fixture\tsynthetic line\nsecond line\nnew-fixture\tsynthetic line\nsecond line\n" {
		t.Fatalf("unexpected wire prompt capture %q (%v)", written, err)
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
	check(request(http.MethodGet, "/healthz", "", "", ""), 200)
	prompt("hold", "owner", "local", "", text, 409)
	write(cached, "corrupt")
	call("corrupt", "owner", "local", "", "", 502)
	ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
	defer cancel()
	stop := exec.CommandContext(ctx, binary, "gateway", "stop")
	stop.Env = append(os.Environ(), "AGENTPACK_HOME="+home)
	if output, err := stop.CombinedOutput(); err != nil {
		t.Fatalf("stop gateway: %s (%v)", output, err)
	}
	select {
	case err := <-stopped:
		if err != nil {
			t.Fatal(err)
		}
	case <-ctx.Done():
		t.Fatal(ctx.Err())
	}
	if err := <-held; err != nil {
		t.Fatal(err)
	}
	if raw, err := os.ReadFile(fmt.Sprintf("/proc/%d/stat", descendant)); err == nil && !strings.Contains(string(raw), ") Z ") {
		t.Fatalf("adapter process group left descendant %d running", descendant)
	}
	goStore := openCrewThreadStore(t, home)
	defer goStore.Close()
	entries, last, truncated, err := network.StoredConversationTail(t.Context(), goStore.DB, "session-claude-load", 3)
	if err != nil || last != 6 || truncated || len(entries) != 3 {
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
	for _, pid := range pids {
		if err := syscall.Kill(pid, 0); err != syscall.ESRCH {
			t.Fatalf("adapter process was not reaped: %d (%v)", pid, err)
		}
	}
	if locked, err := lease.TryLock(); err != nil || !locked {
		t.Fatalf("gateway did not release its generation lease: %v", err)
	}
}

func installClaudeLaunchFixture(home string, write func(string, string)) string {
	const name = "@agentclientprotocol/claude-agent-acp"
	const version = "0.100.0"
	const bin = "index.cjs"
	const script = `const fs = require('node:fs');
let lastId = 0;
require('node:readline').createInterface({input:process.stdin}).on('line',line=>{
  const req = JSON.parse(line);
  if (req.id !== ++lastId) process.exit(1);
  let result = {};
  if (req.method === 'initialize') result = {protocolVersion:1,agentCapabilities:{loadSession:true}};
  else if (req.method === 'session/prompt') {
    const {sessionId,prompt} = req.params;
    if (!['new-fixture','saved-fixture','drop-fixture','hold-fixture'].includes(sessionId) || prompt.length !== 1 || prompt[0].type !== 'text') process.exit(1);
    fs.appendFileSync(process.env.CLAUDE_FIXTURE_CAPTURE+'.prompts',sessionId+'\t'+prompt[0].text+'\n');
    if (sessionId === 'drop-fixture') process.exit(2);
    if (sessionId === 'hold-fixture') {
      const child = require('node:child_process').spawn(process.execPath,['-e','setTimeout(()=>{},60000)'],{stdio:'ignore'});
      fs.writeFileSync(process.env.CLAUDE_FIXTURE_CAPTURE+'.hold',process.pid+' '+child.pid);
      return;
    }
    const chunk = (id,text) => console.log(JSON.stringify({jsonrpc:'2.0',method:'session/update',params:{sessionId:id,update:{sessionUpdate:'agent_message_chunk',content:{type:'text',text}}}}));
    chunk('unrelated-fixture','unrelated reply');
    chunk(sessionId,'fixture reply: ');
    chunk(sessionId,sessionId);
    result = {stopReason:'end_turn'};
  }
  else {
    if (req.params.sessionId === 'stall-fixture') return;
    const options = req.params._meta.claudeCode.options;
    if (!Array.isArray(req.params.mcpServers) || options.plugins.length !== 1) process.exit(1);
    fs.appendFileSync(process.env.CLAUDE_FIXTURE_CAPTURE,JSON.stringify({method:req.method,cwd:process.cwd(),settings:options.settings,workflow:process.env.CLAUDE_CODE_DISABLE_WORKFLOWS,executable:process.env.CLAUDE_CODE_EXECUTABLE,nativeID:req.params.sessionId,tools:options.disallowedTools,pid:process.pid})+'\n');
    if (req.method === 'session/new') result.sessionId = 'new-fixture';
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
