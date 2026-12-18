package integration

import (
	"database/sql"
	"encoding/json"
	"io"
	"net/http"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"runtime"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
)

func TestRustSessionLifecycleGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_DB to the real DB dylib")
	}
	if runtime.GOOS == "windows" {
		t.Skip("shared managed gateway fixture checks Unix file modes")
	}
	root, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	userHome := filepath.Join(root, "user")
	discovered := filepath.Join(userHome, "projects", "a-discovered-project")
	if err := os.MkdirAll(discovered, 0700); err != nil {
		t.Fatal(err)
	}
	if out, err := exec.Command("git", "-C", discovered, "init", "-q", "-b", "trunk").CombinedOutput(); err != nil {
		t.Fatalf("git init: %v %s", err, out)
	}
	t.Setenv("HOME", userHome)
	t.Setenv("USERPROFILE", userHome)
	fixture := filepath.Join(root, "replay.jsonl")
	const adapterEvents = "{\"seq\":1,\"ts\":1000,\"kind\":\"agent_message_chunk\",\"payload\":{\"text\":{\"text\":\"reply\"}}}\n"
	if err := os.WriteFile(fixture, []byte(adapterEvents), 0600); err != nil {
		t.Fatal(err)
	}
	t.Setenv("AGENTPACK_TEST_ACP", "2")
	t.Setenv("AGENTPACK_TEST_ACP_FIXTURE", fixture)
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	seedWorkerCancellation(t, goHome)
	folders := seedRecentFolders(t, root, goHome)
	goRecord, rustRecord := startCrewThreadParity(t, root, goHome, rustHome, host, library)
	goStore, rustStore := openCrewThreadStore(t, goHome), openCrewThreadStore(t, rustHome)
	recording := goParityFixtureDir(t) != ""
	group := "navigation"
	observations := make(map[string][]goParityHTTP)
	var seed, snapshots []string
	normalize := strings.NewReplacer(goHome, "$HOME", root, "$ROOT", url.QueryEscape(root), "$QUERYROOT")
	if recording {
		identity, err := network.FolderIdentity(folders.available)
		if err != nil {
			t.Fatal(err)
		}
		for _, row := range goParitySeedRows(t, goStore.DB, "sessions", "id,node_id,name,directory,folder_id,harness,mode,transport,started_by,account_private,hidden,last_used,archived_at") {
			seed = append(seed, normalize.Replace(strings.ReplaceAll(row, "'"+identity+"'", "'$FOLDER_ID'")))
		}
		t.Cleanup(func() {
			if !t.Failed() {
				recordGoParity(t, "lifecycle.json", map[string]any{"sql": seed, "snapshots": snapshots, "http": observations, "events": adapterEvents})
			}
		})
	}

	client := &http.Client{Timeout: 5 * time.Second, Transport: &http.Transport{DisableCompression: true}}
	t.Cleanup(client.CloseIdleConnections)
	type reply struct {
		status     int
		body, mime string
		err        error
	}
	call := func(record network.NodeRecord, method, path, body, who, key string) reply {
		t.Helper()
		origin := "http://" + record.Address
		r, err := http.NewRequestWithContext(t.Context(), method, origin+path, strings.NewReader(body))
		if err != nil {
			return reply{err: err}
		}
		r.Header.Set("Origin", origin)
		if who != "" {
			r.AddCookie(&http.Cookie{Name: "agentpack_session", Value: who})
		}
		if key != "" {
			r.Header.Set("Idempotency-Key", key)
		}
		response, err := client.Do(r)
		if err != nil {
			return reply{err: err}
		}
		defer response.Body.Close()
		data, err := io.ReadAll(response.Body)
		if err != nil {
			return reply{err: err}
		}
		return reply{status: response.StatusCode, body: string(data), mime: response.Header.Get("Content-Type")}
	}
	capture := func(method, path, input, who, key string, want reply) {
		if !recording {
			return
		}
		header := map[string]string{"Origin": "$ORIGIN"}
		if who != "" {
			header["Cookie"] = "agentpack_session=" + who
		}
		if key != "" {
			header["Idempotency-Key"] = key
		}
		output := normalize.Replace(want.body)
		for dir, token := range map[string]string{folders.available: "$FOLDER_ID", filepath.Join(root, "browse"): "$BROWSE_ID", discovered: "$DISCOVERED_ID"} {
			if identity, err := network.FolderIdentity(dir); err == nil {
				output = strings.ReplaceAll(output, "\"folder_id\":\""+identity+"\"", "\"folder_id\":\""+token+"\"")
			}
		}
		observations[group] = append(observations[group], goParityHTTP{Method: method, Path: normalize.Replace(path), Input: normalize.Replace(input), Request: header,
			Status: want.status, Headers: []string{want.mime}, Body: []string{output}})
	}
	both := func(method, path, body, who, key string) (reply, reply) {
		t.Helper()
		want, got := parityReplies(
			func() reply { return call(goRecord, method, path, body, who, key) },
			func() reply { return call(rustRecord, method, path, body, who, key) },
		)
		if want.err != nil || got.err != nil {
			t.Fatalf("%s %s: Go %v, Rust %v", method, path, want.err, got.err)
		}
		capture(method, path, body, who, key, want)
		return want, got
	}
	compare := func(method, path, body, who, key string, status int) string {
		t.Helper()
		want, got := both(method, path, body, who, key)
		if want.status != status || got != want {
			t.Fatalf("%s %s %s: expected %d, Go %d %q, Rust %d %q", method, path, body, status, want.status, want.body, got.status, got.body)
		}
		return got.body
	}
	const chat = "/api/sessions/" + cancelFixtureID

	// Recent folders: availability, account visibility, and forgetting.
	compare("GET", "/api/recent", "", "", "", 401)
	recent := compare("GET", "/api/recent", "", "owner", "", 200)
	for _, want := range []string{folders.available, "Folder is missing or inaccessible", "Folder changed since its last local launch", "Machine is offline"} {
		if !strings.Contains(recent, want) {
			t.Fatalf("recent folders lack %q: %s", want, recent)
		}
	}
	if strings.Contains(recent, "member-only") || strings.Contains(recent, "hidden-folder") {
		t.Fatalf("recent folders leaked a private or hidden launch: %s", recent)
	}
	if !strings.Contains(compare("GET", "/api/recent", "", "member", "", 200), "member-only") {
		t.Fatal("member's private folder is missing")
	}
	compare("GET", "/api/recent?node=foreign-fixture", "", "owner", "", 502)
	compare("DELETE", "/api/recent", "{\"directory\":1}", "owner", "", 400)
	compare("DELETE", "/api/recent", "{\"folder\":\"x\"}", "owner", "", 400)
	compare("DELETE", "/api/recent", "{}{}", "owner", "", 400)
	compare("DELETE", "/api/recent", "{\"directory\":\""+folders.available+"/./\",\"harness\":\"codex\"}", "owner", "", 200)
	if after := compare("GET", "/api/recent", "", "owner", "", 200); strings.Contains(after, "\""+folders.available+"\",\"harness\":\"codex\"") || !strings.Contains(after, "\""+folders.available+"\",\"harness\":\"claude\"") {
		t.Fatalf("forgotten folder is still listed: %s", after)
	}

	group = "folders"
	// Folder creation for the New session sheet.
	for i, record := range []network.NodeRecord{goRecord, rustRecord} {
		parent := filepath.Join(root, "new", []string{"go", "rust"}[i])
		if err := os.MkdirAll(filepath.Join(parent, "taken"), 0700); err != nil {
			t.Fatal(err)
		}
		for _, c := range []struct {
			body   string
			status int
			want   string
		}{
			{"{\"parent\":\"relative\",\"name\":\"x\"}", 400, "folder path must be absolute\n"},
			{"{\"parent\":\"" + parent + "\",\"name\":\"..\"}", 400, "Enter a single folder name.\n"},
			{"{\"parent\":\"" + parent + "\",\"name\":\"a/b\"}", 400, "Enter a single folder name.\n"},
			{"{\"parent\":\"" + parent + "\",\"name\":\" \"}", 400, "Enter a single folder name.\n"},
			{"{\"parent\":\"" + parent + "\",\"name\":\"taken\"}", 409, "That name is already in use.\n"},
			{"{\"parent\":\"" + parent + "/missing\",\"name\":\"x\"}", 404, "Parent folder not found.\n"},
			{"{\"parent\":\"" + parent + "/\",\"name\":\"made <x>\"}", 200, "{\"path\":\"" + parent + "/made \\u003cx\\u003e\"}\n"},
		} {
			got := call(record, "POST", "/api/folders", c.body, "owner", "")
			if got.status != c.status || got.body != c.want {
				t.Fatalf("%s POST /api/folders %s: got %+v, want %d %q", record.Address, c.body, got, c.status, c.want)
			}
			if i == 0 {
				capture("POST", "/api/folders", c.body, "owner", "", got)
			}
		}
		if info, err := os.Stat(filepath.Join(parent, "made <x>")); err != nil || info.Mode().Perm() != 0700 {
			t.Fatalf("created folder: %v %v", info, err)
		}
	}

	// Browsing folders: subfolders, markers and the folder's own project row.
	browse := filepath.Join(root, "browse")
	for _, dir := range []string{"repo", "pack", ".hidden", "plain"} {
		if err := os.MkdirAll(filepath.Join(browse, dir), 0700); err != nil {
			t.Fatal(err)
		}
	}
	if err := os.WriteFile(filepath.Join(browse, "pack", "agentpack.toml"), nil, 0600); err != nil {
		t.Fatal(err)
	}
	if out, err := exec.Command("git", "-C", filepath.Join(browse, "repo"), "init", "-q", "-b", "trunk").CombinedOutput(); err != nil {
		t.Fatalf("git init: %v %s", err, out)
	}
	if err := os.WriteFile(filepath.Join(browse, "file.txt"), nil, 0600); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(filepath.Join(browse, "plain"), filepath.Join(browse, "link")); err != nil {
		t.Fatal(err)
	}
	same := func(path string, status int) string {
		t.Helper()
		want, got := both("GET", path, "", "owner", "")
		var wantJSON, gotJSON any
		_ = json.Unmarshal([]byte(want.body), &wantJSON)
		_ = json.Unmarshal([]byte(got.body), &gotJSON)
		equal := want.body == got.body || wantJSON != nil && reflect.DeepEqual(wantJSON, gotJSON)
		if want.status != status || got.status != want.status || !equal {
			t.Fatalf("GET %s: expected %d, Go %d %s, Rust %d %s", path, status, want.status, want.body, got.status, got.body)
		}
		return got.body
	}
	same("/api/folders?path="+url.QueryEscape(browse), 200)
	same("/api/folders?path="+url.QueryEscape(folders.available), 200)
	same("/api/folders?path=relative", 400)
	same("/api/folders?path="+url.QueryEscape(filepath.Join(browse, "missing")), 404)
	same("/api/folders?path="+url.QueryEscape(filepath.Join(browse, "file.txt")), 404)
	found := same("/api/folders/found", 200)
	if !strings.Contains(found, "a-discovered-project") {
		t.Fatalf("discovery missed the fixture project: %s", found)
	}
	later := filepath.Join(userHome, "projects", "a-later-project")
	if err := os.Mkdir(later, 0700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(later, "agentpack.toml"), nil, 0600); err != nil {
		t.Fatal(err)
	}
	if after := same("/api/folders/found", 200); after != found {
		t.Fatalf("discovery did not reuse its cached rows: %s", after)
	}

	group = "snapshots"
	// Agent snapshots and resumable agent sessions from replicated rows.
	for _, db := range []*sql.DB{goStore.DB, rustStore.DB} {
		for _, row := range [][]any{
			{"fixture-cancel-node", "codex", "/p", "default", "1", "{ \"commands\": [\"<a>\"] }", 2},
			{"fixture-cancel-node", "codex", "/other", "default", "1", "{\"config\":{\"configOptions\":[{\"id\":\"model\"}]}}", 1},
		} {
			if _, err := db.Exec("INSERT INTO agent_snapshots(node_id,harness,definition_root,mode,agent_version,snapshot,updated_at) VALUES(?,?,?,?,?,?,?)", row...); err != nil {
				t.Fatal(err)
			}
		}
		if _, err := db.Exec("UPDATE sessions SET agent_session_id='native-1',name='Named' WHERE id IN ('session-recent-app','session-recent-app-old','session-recent-remote')"); err != nil {
			t.Fatal(err)
		}
	}
	if recording {
		snapshots = goParitySeedRows(t, goStore.DB, "agent_snapshots", "node_id,harness,definition_root,mode,agent_version,snapshot,updated_at")
		snapshots = append(snapshots, "UPDATE sessions SET agent_session_id='native-1',name='Named' WHERE id IN ('session-recent-app','session-recent-app-old','session-recent-remote')")
	}
	readPaths := []string{
		"/api/agent-snapshot?harness=codex&definition_root=/p",
		"/api/agent-snapshot?harness=codex&definition_root=/p&model_fallback=1",
		"/api/agent-snapshot?harness=codex&definition_root=/none",
		"/api/agent-snapshot?owner=local&harness=codex&definition_root=/other&mode=default",
		"/api/agent-sessions",
		"/api/agent-sessions?harness=claude",
	}
	if runtime.GOOS == "darwin" {
		readPaths = append(readPaths, "/api/agent-sessions?harness=codex&directory="+folders.available+"/.")
	}
	for _, path := range readPaths {
		compare("GET", path, "", "owner", "", 200)
	}

	group = "worktree"
	// Worktree settings: the default workspace is each gateway's home.
	for i, record := range []network.NodeRecord{goRecord, rustRecord} {
		home := []string{goHome, rustHome}[i]
		want := "{\"clean_after\":\"7d\",\"folder\":\"" + home + "\"}\n"
		got := call(record, "GET", "/api/worktrees/settings", "", "member", "")
		if got.status != 200 || got.body != want {
			t.Fatalf("%s worktree settings: %+v, want %q", record.Address, got, want)
		}
		if i == 0 {
			capture("GET", "/api/worktrees/settings", "", "member", "", got)
		}
	}
	compare("PUT", "/api/worktrees/settings", "{\"clean_after\":\"3d\"}", "member", "", 403)
	compare("PUT", "/api/worktrees/settings", "{\"folder\":\"relative\"}", "owner", "", 400)
	compare("PUT", "/api/worktrees/settings", "{\"clean_after\":\"2d\"}", "owner", "", 400)
	compare("PUT", "/api/worktrees/settings", "{\"colour\":\"x\"}", "owner", "", 400)
	blocked := filepath.Join(root, "blocked-file")
	if err := os.WriteFile(blocked, nil, 0600); err != nil {
		t.Fatal(err)
	}
	compare("PUT", "/api/worktrees/settings", "{\"folder\":\""+blocked+"\"}", "owner", "", 400)
	compare("PUT", "/api/worktrees/settings", "{\"folder\":\" "+root+"/ws/ \",\"clean_after\":\"never\"}", "owner", "", 200)
	compare("GET", "/api/worktrees/settings", "", "owner", "", 200)
	if info, err := os.Stat(filepath.Join(root, "ws", "worktrees")); err != nil || !info.IsDir() {
		t.Fatalf("workspace worktrees folder: %v", err)
	}
	same("/api/github/checkout?owner=-bad&name=app", 400)
	projects := filepath.Join(root, "ws", "projects")
	claim := "/api/github/checkout?owner=fixture&name=current"
	if got := same(claim, 200); !strings.Contains(got, filepath.Join(projects, "current")) {
		t.Fatalf("checkout preview selected the wrong folder: %s", got)
	}
	if err := os.MkdirAll(filepath.Join(projects, "current"), 0700); err != nil {
		t.Fatal(err)
	}
	if got := same(claim, 200); !strings.Contains(got, filepath.Join(projects, "current-2")) {
		t.Fatalf("checkout preview missed a folder collision: %s", got)
	}
	if out, err := exec.Command("git", "-C", discovered, "remote", "add", "origin", "https://github.com/fixture/current.git").CombinedOutput(); err != nil {
		t.Fatalf("git remote add: %v %s", err, out)
	}
	if got := same(claim, 200); !strings.Contains(got, discovered) || !strings.Contains(got, "\"reuse\":true") {
		t.Fatalf("checkout preview missed the matching checkout: %s", got)
	}

	group = "rename"
	// PATCH validation, authority and rename.
	compare("PATCH", chat, "{\"name\":\"x\"}", "", "", 401)
	compare("PATCH", chat, "not json", "owner", "", 400)
	compare("PATCH", chat, "{\"name\":\"x\"}{}", "owner", "", 400)
	compare("PATCH", chat, "{\"title\":\"x\"}", "owner", "", 400)
	compare("PATCH", chat, "{}", "owner", "", 400)
	compare("PATCH", chat, "{\"name\":\""+strings.Repeat("é", 81)+"\"}", "owner", "", 400)
	compare("PATCH", chat, "{\"name\":\"bad\\u0007\"}", "owner", "", 400)
	compare("PATCH", chat, "{\"name\":\"x\"}", "member", "", 403)
	compare("PATCH", "/api/sessions/session-cancel-private", "{\"name\":\"x\"}", "member", "", 404)
	compare("PATCH", "/api/sessions/session-cancel-archived", "{\"name\":\"x\"}", "owner", "", 409)
	compare("PATCH", "/api/sessions/session-unknown", "{\"name\":\"x\"}", "owner", "", 404)
	renamed := compare("PATCH", chat, "{\"name\":\"  Renamed <chat>  \"}", "owner", "", 200)
	if !strings.Contains(renamed, "\"name\":\"Renamed \\u003cchat\\u003e\"") {
		t.Fatalf("rename reply: %s", renamed)
	}

	// Close and reopen record closed_at; closing twice keeps the first stamp.
	closedAt := func(db *sql.DB) int64 {
		t.Helper()
		var stamp int64
		if err := db.QueryRow("SELECT closed_at FROM sessions WHERE id=?", cancelFixtureID).Scan(&stamp); err != nil {
			t.Fatal(err)
		}
		return stamp
	}
	compare("PATCH", chat, "{\"closed\":true}", "owner", "", 200)
	first := []int64{closedAt(goStore.Reader), closedAt(rustStore.Reader)}
	if first[0] == 0 || first[1] == 0 {
		t.Fatalf("close did not record closed_at: %v", first)
	}
	compare("PATCH", chat, "{\"closed\":true}", "owner", "", 200)
	if again := []int64{closedAt(goStore.Reader), closedAt(rustStore.Reader)}; again[0] != first[0] || again[1] != first[1] {
		t.Fatalf("second close moved closed_at: %v then %v", first, again)
	}
	compare("PATCH", chat, "{\"closed\":false}", "owner", "", 200)
	if closedAt(goStore.Reader) != 0 || closedAt(rustStore.Reader) != 0 {
		t.Fatal("reopen kept closed_at")
	}

	group = "stop"
	// Stop: validation, a missing worker, and a live worker stopped once per request ID.
	compare("POST", chat+"/stop", "", "owner", "short", 400)
	compare("POST", chat+"/stop", "", "member", "", 403)
	compare("POST", chat+"/stop", "", "owner", "", 200)
	const live = "session-lifecycle-live"
	startWorkers := func(id string) []func() {
		t.Helper()
		seedLiveChat(t, goStore.DB, id)
		seedLiveChat(t, rustStore.DB, id)
		return startReplayWorkers(t, id, goHome, rustHome)
	}
	stopped := startWorkers(live)
	const stopKey = "fixture-stop-request-001"
	endpoints := make(map[string][]byte, 2)
	for _, home := range []string{goHome, rustHome} {
		path := filepath.Join(home, "network", "sessions", live, "worker.json")
		data, err := os.ReadFile(path)
		if err != nil {
			t.Fatal(err)
		}
		endpoints[path] = data
	}
	compare("POST", "/api/sessions/"+live+"/stop", "", "owner", stopKey, 200)
	// Recreate the window after the listener closes and before worker.json is removed.
	for _, wait := range stopped {
		wait()
	}
	for path, data := range endpoints {
		if _, err := os.Stat(path); !os.IsNotExist(err) {
			t.Fatalf("worker kept its endpoint at %s: %v", path, err)
		}
		if err := os.WriteFile(path, data, 0600); err != nil {
			t.Fatal(err)
		}
	}
	compare("POST", "/api/sessions/"+live+"/stop", "", "owner", stopKey, 200)
	for path := range endpoints {
		if err := os.Remove(path); err != nil {
			t.Fatal(err)
		}
	}

	group = "close-live"
	// Closing a chat with a live worker stops it in the background.
	const closing = "session-lifecycle-close"
	stopped = startWorkers(closing)
	compare("PATCH", "/api/sessions/"+closing, "{\"closed\":true}", "owner", "", 200)
	for _, wait := range stopped {
		wait()
	}

	group = "stop-all"
	// Stop all agents skips the chats the caller cannot write.
	const agent = "session-lifecycle-agents"
	stopped = startWorkers(agent)
	if body := compare("POST", "/api/node/stop-agents", "", "member", "", 200); body != "{\"skipped\":1,\"stopped\":true}\n" {
		t.Fatalf("member stop-agents: %q", body)
	}
	for _, target := range []struct{ binary, home string }{{CompiledGoCLI(t), goHome}, {host, rustHome}} {
		command := exec.CommandContext(t.Context(), target.binary, "gateway", "stop-agents")
		command.Env = append(os.Environ(), "AGENTPACK_HOME="+target.home)
		if out, err := command.CombinedOutput(); err != nil || strings.TrimSpace(string(out)) != `{"skipped":0,"stopped":true}` {
			t.Fatalf("%s stop-agents: %v %q", target.binary, err, out)
		}
	}
	for _, wait := range stopped {
		wait()
	}
}

type recentFixture struct{ available string }

func seedRecentFolders(t *testing.T, root, home string) recentFixture {
	t.Helper()
	store := openCrewThreadStore(t, home)
	// The offline branch must not depend on retries in the Tailscale client.
	if _, err := store.DB.Exec("INSERT INTO node_settings(node_id,key,value) VALUES('fixture-cancel-node','sharing','{\"enabled\":false}')"); err != nil {
		t.Fatal(err)
	}
	available := filepath.Join(root, "projects", "app")
	changed := filepath.Join(root, "projects", "changed")
	for _, dir := range []string{available, changed} {
		if err := os.MkdirAll(dir, 0700); err != nil {
			t.Fatal(err)
		}
	}
	identity, err := network.FolderIdentity(available)
	if err != nil {
		t.Fatal(err)
	}
	owner := session.Actor{Kind: "browser", User: "owner@example.com", Incarnation: "owner-fixture"}
	member := session.Actor{Kind: "browser", User: "member@example.com", Incarnation: "member-fixture"}
	for i, row := range []struct {
		id, directory, folder, harness, transport string
		actor                                     session.Actor
		private                                   bool
	}{
		{"session-recent-app", available, identity, "codex", "acp", owner, false},
		{"session-recent-app-old", available, identity, "codex", "acp", owner, false},
		{"session-recent-app-claude", available, identity, "claude", "acp", owner, false},
		{"session-recent-missing", filepath.Join(root, "projects", "gone"), "1", "codex", "acp", owner, false},
		{"session-recent-changed", changed, "not-the-inode", "codex", "acp", owner, false},
		{"session-recent-remote", "/srv/remote <x>", "2", "codex", "acp", owner, false},
		{"session-recent-member", filepath.Join(root, "member-only"), "3", "codex", "acp", member, true},
		{"session-recent-hidden", filepath.Join(root, "hidden-folder"), "4", "codex", "acp", owner, false},
		{"session-recent-shell", filepath.Join(root, "shell-only"), "5", "codex", "shell", owner, false},
	} {
		actor := row.actor
		info := session.SessionInfo{ID: row.id, Directory: row.directory, FolderID: row.folder, Harness: row.harness, Mode: "default", Transport: row.transport, StartedBy: &actor, AccountPrivate: row.private, LastUsed: time.Unix(1700000000+int64(i), 0)}
		if err := session.UpsertSession(t.Context(), store.DB, info); err != nil {
			t.Fatal(err)
		}
	}
	for _, stmt := range []string{
		"UPDATE sessions SET node_id='foreign-fixture' WHERE id='session-recent-remote'",
		"UPDATE sessions SET hidden=1 WHERE id='session-recent-hidden'",
	} {
		if _, err := store.DB.Exec(stmt); err != nil {
			t.Fatal(err)
		}
	}
	if err := store.Close(); err != nil {
		t.Fatal(err)
	}
	return recentFixture{available: available}
}

func seedLiveChat(t *testing.T, db *sql.DB, id string) {
	t.Helper()
	owner := session.Actor{Kind: "browser", User: "owner@example.com", Incarnation: "owner-fixture"}
	if err := session.UpsertSession(t.Context(), db, session.SessionInfo{ID: id, Transport: "acp", Harness: "codex", Mode: "default", StartedBy: &owner}); err != nil {
		t.Fatal(err)
	}
}

func waitWorkerGone(t *testing.T, home, id string) {
	t.Helper()
	deadline := time.Now().Add(5 * time.Second)
	for {
		record, err := network.ReadWorkerRecord(home, id)
		if err != nil {
			return
		}
		response, err := network.WorkerRequest(t.Context(), record, "GET", "/state", "")
		if err != nil {
			return
		}
		var state session.TerminalState
		_ = json.NewDecoder(response.Body).Decode(&state)
		response.Body.Close()
		if time.Now().After(deadline) {
			t.Fatalf("worker %s in %s still answers: %+v", id, home, state)
		}
		time.Sleep(50 * time.Millisecond)
	}
}
