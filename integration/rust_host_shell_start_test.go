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
	check(os.WriteFile(shell, []byte("#!/bin/sh\n[ \"$1\" = -l ] || exit 1\nexec /bin/sh -i\n"), 0700))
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
	check(store.Close())
	goRecord, rustRecord := startCrewThreadParity(t, root, goHome, rustHome, host, library)
	client := &http.Client{Timeout: 5 * time.Second, Transport: &http.Transport{}}
	t.Cleanup(client.CloseIdleConnections)
	for i, record := range []network.NodeRecord{goRecord, rustRecord} {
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
			if spec.parent != "" {
				related := call("GET", path+"/"+spec.parent+"/shells", "", "owner", 200)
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
		}
	}
}
