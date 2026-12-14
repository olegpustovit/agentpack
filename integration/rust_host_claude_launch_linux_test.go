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
	"github.com/olegpustovit/agentpack/internal/mcp"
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
	write(settings, "{}")
	write(filepath.Join(plugin, ".claude-plugin", "plugin.json"), "{}")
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
	for _, suffix := range []string{"new", "load", "remote", "archived", "other", "already", "corrupt", "stall"} {
		info := session.SessionInfo{ID: "session-claude-" + suffix, Harness: "claude", Transport: "acp", Directory: project, DefinitionRoot: project, StartedBy: &owner, Tools: true, ReplaceShell: true}
		if suffix == "load" {
			info.AgentSessionID = "saved-fixture"
		}
		if suffix == "stall" {
			info.AgentSessionID = "stall-fixture"
		}
		if suffix == "other" {
			info.Harness = "codex"
		}
		if err := session.UpsertSession(t.Context(), store.DB, info); err != nil {
			t.Fatal(err)
		}
	}
	for _, q := range []string{"UPDATE sessions SET archived_at=1 WHERE id='session-claude-archived'", "UPDATE sessions SET node_id='remote' WHERE id='session-claude-remote'"} {
		if _, err := store.DB.Exec(q); err != nil {
			t.Fatal(err)
		}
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
	call := func(suffix, actor, origin, query, body string, status int) string {
		t.Helper()
		req, err := http.NewRequestWithContext(t.Context(), http.MethodPost, originURL+"/api/sessions/session-claude-"+suffix+"/conversation/launch"+query, strings.NewReader(body))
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
		res, err := client.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		defer res.Body.Close()
		out, err := io.ReadAll(res.Body)
		if err != nil || res.StatusCode != status {
			t.Fatalf("%s: %d %q, want %d (%v)", suffix, res.StatusCode, out, status, err)
		}
		return string(out)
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
	if _, err := os.Stat(capture); !os.IsNotExist(err) {
		t.Fatalf("a denied request spawned an adapter: %v", err)
	}
	for _, test := range []struct{ suffix, id string }{{"new", "new-fixture"}, {"new", "new-fixture"}, {"load", "saved-fixture"}} {
		body := call(test.suffix, "owner", "local", "", "", 200)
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
require('node:readline').createInterface({input:process.stdin}).on('line',line=>{
  const req = JSON.parse(line);
  let result = {};
  if (req.method === 'initialize') result = {protocolVersion:1,agentCapabilities:{loadSession:true}};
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
