//go:build linux || darwin

package integration

import (
	"bytes"
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/gorilla/websocket"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/session"
)

type openCodeLane struct {
	home   string
	record network.NodeRecord
}

func startOpenCodeParity(t *testing.T, script string) (string, [2]openCodeLane) {
	t.Helper()
	host := rustHost(t)
	db, pm, harness := os.Getenv("AGENTPACK_RUST_DB"), os.Getenv("AGENTPACK_RUST_PM"), os.Getenv("AGENTPACK_RUST_OPENCODE")
	if db == "" || pm == "" || harness == "" {
		t.Skip("set AGENTPACK_RUST_DB, AGENTPACK_RUST_PM and AGENTPACK_RUST_OPENCODE to the candidate libraries")
	}
	check := func(err error) {
		t.Helper()
		if err != nil {
			t.Fatal(err)
		}
	}
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	t.Setenv("AGENTPACK_STAGING_ROOT", t.TempDir())
	root, err := filepath.EvalSymlinks(t.TempDir())
	check(err)
	project := filepath.Join(root, "project")
	check(os.Mkdir(project, 0700))
	check(manifest.WriteStub(project, "fixture", "1.0.0"))
	lock, err := lockfile.EmptyForProject(project).SaveBytes(project)
	check(err)
	check(os.WriteFile(paths.LockPath(project), lock, 0600))
	agent := filepath.Join(root, "opencode")
	check(os.WriteFile(agent, []byte(script), 0700))
	t.Setenv("OPENCODE_PATH", agent)
	binary := installFrozenHost(t, host, pm)
	appendLaunchLibrary(t, binary, "db", db)
	appendLaunchLibrary(t, binary, "harness_opencode", harness)
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	const node = "fixture-opencode-start-node"
	seedLifecycleState(t, goHome, node)
	store := openCrewThreadStore(t, goHome)
	_, err = store.DB.Exec("INSERT INTO node_settings(node_id,key,value) VALUES(?,'sharing','{\"enabled\":false}')", node)
	check(err)
	check(store.Close())
	goRecord, rustRecord := startCrewThreadParityBinary(t, goHome, rustHome, binary)
	return project, [2]openCodeLane{{goHome, goRecord}, {rustHome, rustRecord}}
}

func TestRustTerminalStartGoParity(t *testing.T) {
	check := func(err error) {
		t.Helper()
		if err != nil {
			t.Fatal(err)
		}
	}
	const adapter = `#!/bin/sh
if [ "$1" = --version ]; then echo 1.0.0; exit; fi
echo test-terminal-ready
while IFS= read -r line; do [ "$line" = exit ] && exit 0; done
`
	project, lanes := startOpenCodeParity(t, adapter)
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git is required")
	}
	for _, args := range [][]string{{"init", "-q", "-b", "main"}, {"add", "."}, {"commit", "-qm", "fixture"}} {
		command := append([]string{"-C", project, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.com"}, args...)
		if out, err := exec.Command("git", command...).CombinedOutput(); err != nil {
			t.Fatalf("git %v: %v %s", args, err, out)
		}
	}
	client := &http.Client{Timeout: 10 * time.Second, Transport: &http.Transport{}}
	t.Cleanup(client.CloseIdleConnections)
	const id = "session-0123456789abcdef0123456789abcdef"
	body := fmt.Sprintf("{\"id\":%q,\"directory\":%q,\"harness\":\"opencode\",\"mode\":\"default\",\"transport\":\"terminal\",\"name\":\"Terminal <one>\"}", id, project)
	var fingerprints [][]byte
	recording := goParityFixtureDir(t) != ""
	observations := make(map[string][]goParityHTTP)
	files := make(map[string]string)
	var prior []string
	gitFiles := make(map[string][]byte)
	if recording {
		gitDir := filepath.Join(project, ".git")
		check(filepath.WalkDir(gitDir, func(path string, entry os.DirEntry, err error) error {
			if err != nil {
				return err
			}
			if entry.IsDir() {
				if entry.Name() == "hooks" || entry.Name() == "logs" {
					return filepath.SkipDir
				}
				return nil
			}
			relative, err := filepath.Rel(gitDir, path)
			if err != nil {
				return err
			}
			gitFiles[relative], err = os.ReadFile(path)
			return err
		}))
		for _, name := range []string{"agentpack.toml", "pack.lock"} {
			data, err := os.ReadFile(filepath.Join(project, name))
			check(err)
			files[name] = string(data)
		}
	}
	for index, lane := range lanes {
		home, record := lane.home, lane.record
		group := "browser"
		var marker string
		capture := func(method, path, input string, headers map[string]string, status int, mime, body string) {
			if recording && index == 0 {
				key := sha256.Sum256([]byte(project))
				worktree := filepath.Join(home, "worktrees", fmt.Sprintf("%x", key[:8]), "fixture-terminal-go")
				substitute := strings.NewReplacer(project, "$PROJECT", worktree, "$WORKTREE", "Fixture Terminal go", "Fixture Terminal lane")
				observations[group] = append(observations[group], goParityHTTP{Method: method, Path: path, Request: headers, Input: substitute.Replace(input), Status: status, Headers: []string{mime}, Body: []string{substitute.Replace(body)}})
			}
		}
		call := func(path, body, cookie string, want int) string {
			t.Helper()
			origin := "http://" + record.Address
			req, err := http.NewRequestWithContext(t.Context(), "POST", origin+path, strings.NewReader(body))
			check(err)
			if cookie == "" {
				req.Header.Set("Authorization", "Bearer "+record.Secret)
			} else {
				req.Header.Set("Origin", origin)
				req.AddCookie(&http.Cookie{Name: "agentpack_session", Value: cookie})
			}
			res, err := client.Do(req)
			check(err)
			defer res.Body.Close()
			data, err := io.ReadAll(res.Body)
			check(err)
			if res.StatusCode != want {
				t.Fatalf("%s %s: %d %s, want %d", filepath.Base(home), path, res.StatusCode, data, want)
			}
			if !recording || index != 0 {
				return string(data)
			}
			headers := map[string]string{}
			if cookie == "" {
				headers["Authorization"] = "Bearer $SECRET"
			} else {
				headers["Origin"] = "$ORIGIN"
				headers["Cookie"] = "agentpack_session=" + cookie
			}
			if strings.HasSuffix(path, "/input") {
				path = "/api/sessions/$SESSION/input"
			}
			expected := string(data)
			if want == 200 && !strings.HasSuffix(path, "/input") {
				var info session.SessionInfo
				check(json.Unmarshal(data, &info))
				description := map[string]any{"id": info.ID, "directory": info.Directory, "name": info.Name, "harness": info.Harness, "transport": info.Transport, "reachable": info.Reachable, "interactive": info.State.Interactive, "worktree_of": info.WorktreeOf, "definition_root": info.DefinitionRoot, "actor": info.StartedBy.Kind, "account": info.StartedBy.Account, "incarnation": info.StartedBy.Incarnation}
				if group == "legacy" {
					description["id"] = "$SESSION"
				}
				encoded, err := json.Marshal(description)
				check(err)
				expected = string(encoded)
			}
			capture("POST", path, body, headers, res.StatusCode, res.Header.Get("Content-Type"), expected)
			return string(data)
		}
		const path = "/api/sessions"
		call(path, strings.Replace(body, id, "session-ineligible", 1), "owner", 400)
		missing := strings.Replace(strings.Replace(body, id, "session-1123456789abcdef0123456789abcdef", 1), project, project+"/missing", 1)
		call(path, missing, "owner", 400)
		call(path, missing, "owner", 503)
		call(path, strings.Replace(missing, project+"/missing", project, 1), "owner", 409)
		stopAtCleanup(t, []string{home}, id)
		started := call(path, body, "owner", 200)
		var info session.SessionInfo
		check(json.Unmarshal([]byte(started), &info))
		if info.ID != id || info.Directory != project || info.Transport != "terminal" || info.Harness != "opencode" || info.Name != "Terminal <one>" || !info.Reachable || !info.State.Interactive || info.StartedBy == nil || info.StartedBy.Incarnation != "owner-fixture" {
			t.Fatalf("terminal start returned %s", started)
		}
		endpoint, err := network.ReadWorkerRecord(home, info.ID)
		check(err)
		call(path, body, "owner", 200)
		again, err := network.ReadWorkerRecord(home, info.ID)
		check(err)
		if again.PID != endpoint.PID || again.Address != endpoint.Address {
			t.Fatalf("replay started a second worker: %d and %d", endpoint.PID, again.PID)
		}
		call(path, strings.Replace(body, "one", "two", 1), "owner", 409)
		call(path, body, "member", 409)
		store := openCrewThreadStore(t, home)
		var fingerprint []byte
		check(store.Reader.QueryRow("SELECT fingerprint FROM session_start_requests WHERE session_id=?", id).Scan(&fingerprint))
		fingerprints = append(fingerprints, fingerprint)
		const oauthToken = "fixture-terminal-oauth"
		origin := "http://" + record.Address
		_, err = store.DB.Exec("INSERT INTO oauth_tokens(secret_hash,kind,expires_at,resource,email) VALUES(?,'access',?,?,?)",
			fmt.Sprintf("%x", sha256.Sum256([]byte(oauthToken))), time.Now().Add(time.Minute).UnixMilli(), origin+"/mcp", "owner@example.com")
		check(err)
		check(store.Close())
		finish := func(endpoint network.WorkerRecord) {
			conn, err := network.AttachWorker(t.Context(), endpoint, true, 0)
			check(err)
			t.Cleanup(func() { conn.Close() })
			check(conn.SetReadDeadline(time.Now().Add(4 * time.Second)))
			var output []byte
			for !bytes.Contains(output, []byte("test-terminal-ready")) {
				kind, data, err := conn.ReadMessage()
				check(err)
				if kind == websocket.BinaryMessage {
					output = append(output, data...)
				}
			}
			marker = "test-terminal-ready"
			call(path+"/"+endpoint.ID+"/input", "exit\n", "owner", 200)
			check(conn.Close())
			waitWorkerGone(t, home, endpoint.ID)
		}
		finish(endpoint)

		if recording && index == 0 {
			store := openCrewThreadStore(t, home)
			var folder string
			check(store.Reader.QueryRow("SELECT folder_id FROM sessions WHERE id=?", id).Scan(&folder))
			if folder == "" {
				t.Fatal("terminal prerequisite has no folder identity")
			}
			for _, row := range goParitySeedRows(t, store.DB, "sessions", "id,node_id,name,directory,folder_id,harness,mode,transport,state,started_by,last_used,started_at,ended_at") {
				if strings.Contains(row, "VALUES ('"+id+"',") {
					prior = append(prior, strings.NewReplacer(project, "$PROJECT", "'"+folder+"'", "'$FOLDER_ID'").Replace(row))
				}
			}
			check(store.Close())
		}
		group = "mcp"
		mcpBody := fmt.Sprintf(`{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"start_session","arguments":{"directory":%q,"agent":"opencode","mode":"default","name":"MCP terminal","terminal":true}}}`, project)
		req, err := http.NewRequestWithContext(t.Context(), "POST", origin+"/mcp", strings.NewReader(mcpBody))
		check(err)
		req.Header.Set("Content-Type", "application/json")
		req.Header.Set("Accept", "application/json, text/event-stream")
		req.Header.Set("Authorization", "Bearer "+oauthToken)
		res, err := client.Do(req)
		check(err)
		var reply struct {
			Result struct {
				IsError           bool
				StructuredContent struct {
					ID, Agent, Name, Directory string
					Chat                       *bool
					Reachable                  bool
				}
			}
		}
		decodeErr := json.NewDecoder(res.Body).Decode(&reply)
		res.Body.Close()
		check(decodeErr)
		terminal := reply.Result.StructuredContent
		if terminal.ID != "" {
			stopAtCleanup(t, []string{home}, terminal.ID)
		}
		if res.StatusCode != 200 || reply.Result.IsError || terminal.ID == "" || terminal.Chat == nil || *terminal.Chat || terminal.Agent != "opencode" || terminal.Name != "MCP terminal" || terminal.Directory != project || !terminal.Reachable {
			t.Fatalf("%s MCP terminal: %d %+v", filepath.Base(home), res.StatusCode, reply.Result)
		}
		content, err := json.Marshal(map[string]any{"id": "$SESSION", "agent": terminal.Agent, "name": terminal.Name, "directory": terminal.Directory, "chat": terminal.Chat, "reachable": terminal.Reachable})
		check(err)
		capture("POST", "/mcp", mcpBody, map[string]string{"Content-Type": "application/json", "Accept": "application/json, text/event-stream", "Authorization": "Bearer " + oauthToken}, res.StatusCode, res.Header.Get("Content-Type"), string(content))
		endpoint, err = network.ReadWorkerRecord(home, terminal.ID)
		check(err)
		finish(endpoint)

		// Loopback callers keep their local actor and may omit both transport and client ID.
		group = "legacy"
		legacy := strings.Replace(strings.Replace(body, `"id":"`+id+`",`, "", 1), `"transport":"terminal",`, "", 1)
		info = session.SessionInfo{}
		check(json.Unmarshal([]byte(call(path, legacy, "", 200)), &info))
		if info.ID == "" || info.ID == id || info.StartedBy == nil || info.StartedBy.Kind != "local" || !info.StartedBy.Account || info.StartedBy.Incarnation != "owner-fixture" {
			t.Fatalf("expected a generated terminal ID and the bound local actor, got %+v", info)
		}
		stopAtCleanup(t, []string{home}, info.ID)
		endpoint, err = network.ReadWorkerRecord(home, info.ID)
		check(err)
		finish(endpoint)

		group = "worktree"
		const newID = "session-2123456789abcdef0123456789abcdef"
		newName := "Fixture Terminal " + filepath.Base(home)
		newBody := strings.Replace(strings.Replace(body, id, newID, 1), "}", fmt.Sprintf(",\"worktree\":\"new\",\"worktree_name\":%q}", newName), 1)
		stopAtCleanup(t, []string{home}, newID)
		info = session.SessionInfo{}
		check(json.Unmarshal([]byte(call(path, newBody, "owner", 200)), &info))
		endpoint, err = network.ReadWorkerRecord(home, newID)
		check(err)
		finish(endpoint)
		if info.ID != newID || info.WorktreeOf != project || info.DefinitionRoot != info.Directory || filepath.Base(info.Directory) != "fixture-terminal-"+filepath.Base(home) {
			t.Fatalf("new terminal worktree start: %+v", info)
		}
		if recording && index == 0 {
			t.Cleanup(func() {
				if !t.Failed() {
					recordGoParity(t, "terminal-start.json", map[string]any{"adapter": adapter, "files": files, "marker": marker, "http": observations, "prior": prior, "git": gitFiles})
				}
			})
		}
	}
	if !bytes.Equal(fingerprints[0], fingerprints[1]) {
		t.Fatal("start fingerprints differ between Go and Rust")
	}
}
