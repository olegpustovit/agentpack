package integration

import (
	"encoding/json"
	"io"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
)

func TestRustShellStartGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" || runtime.GOOS == "windows" {
		t.Skip("requires pinned DB and a POSIX login shell fixture")
	}
	check := func(err error) {
		t.Helper()
		if err != nil {
			t.Fatal(err)
		}
	}
	root, err := filepath.EvalSymlinks(t.TempDir())
	check(err)
	shell := filepath.Join(root, "shell")
	const script = "#!/bin/sh\n[ \"$1\" = -l ] || exit 1\nexec /bin/sh -i\n"
	check(os.WriteFile(shell, []byte(script), 0700))
	t.Setenv("SHELL", shell)
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	home := filepath.Join(root, "user")
	check(os.Mkdir(home, 0700))
	t.Setenv("HOME", home)
	t.Setenv("USERPROFILE", home)
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	const node, chat = "fixture-shell-node", "session-shell-parent"
	seedLifecycleState(t, goHome, node)
	store := openCrewThreadStore(t, goHome)
	identity, err := network.FolderIdentity(root)
	check(err)
	owner := session.BrowserActor("owner@example.com")
	owner.Incarnation = "owner-fixture"
	check(session.UpsertSession(t.Context(), store.DB, session.SessionInfo{
		ID: chat, Directory: root, FolderID: identity, Harness: "codex", Mode: "default",
		Transport: "acp", StartedBy: &owner,
	}))
	_, err = store.DB.Exec("INSERT INTO node_settings(node_id,key,value) VALUES(?,'sharing','{\"enabled\":false}')", node)
	check(err)
	recording := goParityFixtureDir(t) != ""
	var seed []string
	if recording {
		seed = goParitySeedRows(t, store.DB, "sessions", "id,node_id,directory,folder_id,harness,mode,transport,started_by")
		seed[0] = strings.NewReplacer("'"+root+"'", "'$WORKSPACE'", "'"+identity+"'", "'$FOLDER'").Replace(seed[0])
		seed = append(seed, goParitySeedRows(t, store.DB, "node_settings", "node_id,key,value")...)
	}
	check(store.Close())
	goRecord, rustRecord := startCrewThreadParity(t, root, goHome, rustHome, host, library)
	client := &http.Client{Timeout: 5 * time.Second, Transport: &http.Transport{}}
	t.Cleanup(client.CloseIdleConnections)
	type shellRun struct {
		Start    goParityHTTP      `json:"start"`
		Related  *goParityHTTP     `json:"related,omitempty"`
		Input    goParityHTTP      `json:"input"`
		Fields   map[string]string `json:"fields"`
		Attached string            `json:"attached"`
	}
	var denials []goParityHTTP
	var runs []shellRun
	for i, record := range []network.NodeRecord{goRecord, rustRecord} {
		var last goParityHTTP
		gatewayHome := []string{goHome, rustHome}[i]
		call := func(method, path, body, cookie string, want int) string {
			t.Helper()
			origin := "http://" + record.Address
			req, err := http.NewRequestWithContext(t.Context(), method, origin+path, strings.NewReader(body))
			check(err)
			req.Header.Set("Origin", origin)
			req.AddCookie(&http.Cookie{Name: "agentpack_session", Value: cookie})
			res, err := client.Do(req)
			check(err)
			defer res.Body.Close()
			data, err := io.ReadAll(res.Body)
			check(err)
			if res.StatusCode != want {
				t.Fatalf("%s %s %s: %d %s, want %d", record.Address, method, path, res.StatusCode, data, want)
			}
			if recording && i == 0 {
				last = goParityHTTP{Method: method, Path: path, Input: body, Status: res.StatusCode,
					Request: map[string]string{"Origin": "$ORIGIN", "Cookie": "agentpack_session=" + cookie},
					Headers: []string{res.Header.Get("Content-Type")}}
				if res.StatusCode >= 400 {
					last.Body = []string{string(data)}
					denials = append(denials, last)
				}
			}
			return string(data)
		}
		const path = "/api/sessions"
		call("POST", path, `{"transport":"shell","github":{"owner":"fixture","name":"repo"}}`, "owner", 400)
		call("POST", path, `{"transport":"shell","directory":"relative"}`, "owner", 400)
		call("POST", path, `{"transport":"shell","place":"home"}`, "member", 403)
		call("POST", path, `{"transport":"shell","parent_id":"session-shell-parent","place":"other"}`, "owner", 400)
		call("POST", path, `{"transport":"shell","parent_id":"session-shell-parent"}`, "member", 403)
		for _, spec := range []struct{ body, dir, parent string }{
			{`{"transport":"shell","parent_id":"session-shell-parent","name":"Shell"}`, root, chat},
			{`{"transport":"shell","place":"home"}`, home, ""},
		} {
			body := call("POST", path, spec.body, "owner", 200)
			var info session.SessionInfo
			check(json.Unmarshal([]byte(body), &info))
			if info.ID != "" {
				stopAtCleanup(t, []string{gatewayHome}, info.ID)
			}
			if info.ID == "" || info.Directory != spec.dir || info.Transport != "shell" || info.Harness != "shell" || info.ParentID != spec.parent || info.StartedBy == nil || info.StartedBy.User != owner.User {
				t.Fatalf("%s shell start returned %s", record.Address, body)
			}
			run := shellRun{Start: last}
			if recording && i == 0 {
				dir := "$WORKSPACE"
				if info.Directory == home {
					dir = "$HOME"
				}
				run.Fields = map[string]string{"directory": dir, "transport": info.Transport, "harness": info.Harness, "parent_id": info.ParentID, "user": info.StartedBy.User}
			}
			if spec.parent != "" {
				related := call("GET", path+"/"+spec.parent+"/shells", "", "owner", 200)
				step := last
				run.Related = &step
				if !strings.Contains(related, info.ID) {
					t.Fatalf("shell missing from the chat: %s", related)
				}
			}
			endpoint, err := network.ReadWorkerRecord(gatewayHome, info.ID)
			check(err)
			_, state := conversationCall(t, endpoint, "GET", "/state", nil)
			if !strings.Contains(string(state), `"running":true`) {
				t.Fatalf("shell did not start: %s", state)
			}
			if spec.parent == "" {
				var rows []session.SessionInfo
				check(json.Unmarshal([]byte(call("GET", path+"?directory="+url.QueryEscape(spec.dir), "", "owner", 200)), &rows))
				if !slices.ContainsFunc(rows, func(row session.SessionInfo) bool { return row.ID == info.ID && row.State.Running }) {
					t.Fatalf("live shell missing from the directory listing: %+v", rows)
				}
			}
			conn, err := network.AttachWorker(t.Context(), endpoint, true, 0)
			check(err)
			t.Cleanup(func() { conn.Close() })
			check(conn.SetReadDeadline(time.Now().Add(2 * time.Second)))
			var attached network.TerminalNotice
			check(conn.ReadJSON(&attached))
			if attached.Type != "attached" {
				t.Fatalf("expected attachment, got %+v", attached)
			}
			call("POST", path+"/"+info.ID+"/input", "exit\n", "owner", 200)
			check(conn.Close())
			waitWorkerGone(t, gatewayHome, info.ID)
			if recording && i == 0 {
				last.Path = strings.ReplaceAll(last.Path, info.ID, "$SESSION")
				run.Input = last
				run.Attached = attached.Type
				runs = append(runs, run)
			}
		}
	}
	recordGoParity(t, "shell.json", map[string]any{"sql": seed, "node": node, "script": script, "denials": denials, "runs": runs})
}
