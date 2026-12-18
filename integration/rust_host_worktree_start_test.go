package integration

import (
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
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
)

func TestRustWorktreeStartGoParity(t *testing.T) {
	host := rustHost(t)
	db := os.Getenv("AGENTPACK_RUST_DB")
	if db == "" || runtime.GOOS == "windows" {
		t.Skip("requires the candidate DB library and the Unix managed gateway fixture")
	}
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git is required")
	}
	check := func(err error) {
		t.Helper()
		if err != nil {
			t.Fatal(err)
		}
	}
	root, err := filepath.EvalSymlinks(t.TempDir())
	check(err)
	main := filepath.Join(root, "repo")
	sub := filepath.Join(main, "subfolder")
	check(os.MkdirAll(sub, 0700))
	check(os.WriteFile(filepath.Join(sub, "README"), []byte("fixture\n"), 0600))
	gitAt := func(dir string, args ...string) string {
		t.Helper()
		prefix := []string{"-C", dir, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.com"}
		out, err := exec.Command("git", append(prefix, args...)...).CombinedOutput()
		if err != nil {
			t.Fatalf("git %v: %v %s", args, err, out)
		}
		return strings.TrimSpace(string(out))
	}
	git := func(args ...string) { t.Helper(); gitAt(main, args...) }
	check(os.WriteFile(filepath.Join(main, ".gitignore"), []byte(".env\ncache/\n"), 0600))
	check(os.WriteFile(filepath.Join(main, ".worktreeinclude"), []byte("cache/\n"), 0600))
	git("init", "-q", "-b", "main")
	git("config", "user.name", "Fixture")
	git("config", "user.email", "fixture@example.com")
	git("add", ".")
	git("commit", "-qm", "fixture")
	workspaces := filepath.Join(root, "workspace")
	hash := sha256.Sum256([]byte(main))
	checkout := filepath.Join(workspaces, "worktrees", fmt.Sprintf("%x", hash[:8]), "selected")
	git("worktree", "add", "-qb", "ap/selected", checkout)
	check(os.WriteFile(filepath.Join(sub, "README"), []byte("carried fixture\n"), 0600))
	check(os.WriteFile(filepath.Join(main, ".env"), []byte("SYNTHETIC=fixture\n"), 0600))
	check(os.Mkdir(filepath.Join(main, "cache"), 0700))
	check(os.WriteFile(filepath.Join(main, "cache", "inside"), []byte("included fixture\n"), 0600))
	check(os.WriteFile(filepath.Join(root, "outside"), []byte("outside fixture\n"), 0600))
	check(os.Symlink("inside", filepath.Join(main, "cache", "local-link")))
	check(os.Symlink(filepath.Join(root, "outside"), filepath.Join(main, "cache", "outside-link")))
	fixture := filepath.Join(root, "replay.jsonl")
	check(os.WriteFile(fixture, []byte("{\"seq\":1,\"ts\":1000,\"kind\":\"agent_message_chunk\",\"payload\":{\"text\":{\"text\":\"fixture\"}}}\n"), 0600))
	t.Setenv("AGENTPACK_TEST_ACP", "2")
	t.Setenv("AGENTPACK_TEST_ACP_FIXTURE", fixture)
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	const node = "worktree-start-fixture"
	seedLifecycleState(t, goHome, node)
	store := openCrewThreadStore(t, goHome)
	mainID, err := network.FolderIdentity(sub)
	check(err)
	owner := session.BrowserActor("owner@example.com")
	owner.Incarnation = "owner-fixture"
	check(session.UpsertSession(t.Context(), store.DB, session.SessionInfo{
		ID: "session-worktree-main", Directory: sub, FolderID: mainID, Harness: "codex", Mode: "default",
		Transport: "acp", StartedBy: &owner, LastUsed: time.Now(), EndedAt: time.Now(),
	}))
	_, err = store.DB.Exec("INSERT INTO node_settings(node_id,key,value) VALUES(?,'sharing','{\"enabled\":false}'),(?,'workspace_folder',?)", node, node, workspaces)
	check(err)
	check(store.Close())
	goRecord, rustRecord := startCrewThreadParity(t, root, goHome, rustHome, host, db)
	client := &http.Client{Timeout: 5 * time.Second, Transport: &http.Transport{}}
	t.Cleanup(client.CloseIdleConnections)
	const id = "session-0123456789abcdef0123456789abcdef"
	payload := func(worktree, resume string) string {
		body, err := json.Marshal(map[string]string{"id": id, "directory": sub, "harness": "codex", "mode": "default", "transport": "acp", "worktree": worktree, "resume": resume})
		check(err)
		return string(body)
	}
	for i, record := range []network.NodeRecord{goRecord, rustRecord} {
		home := []string{goHome, rustHome}[i]
		startChat := func(query, body string, status int) string {
			t.Helper()
			origin := "http://" + record.Address
			req, err := http.NewRequestWithContext(t.Context(), "POST", origin+"/api/sessions"+query, strings.NewReader(body))
			check(err)
			req.Header.Set("Origin", origin)
			req.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "owner"})
			res, err := client.Do(req)
			check(err)
			defer res.Body.Close()
			data, err := io.ReadAll(res.Body)
			check(err)
			if res.StatusCode != status {
				t.Fatalf("%s start: %d %s, want %d", filepath.Base(home), res.StatusCode, data, status)
			}
			return string(data)
		}
		if invalid := startChat("", payload(main, ""), 422); !strings.Contains(invalid, `"field":"worktree"`) {
			t.Fatalf("expected a field error, got %s", invalid)
		}
		startChat("", payload(checkout, "native-source"), 400)
		stopAtCleanup(t, []string{home}, id)
		body := startChat("", payload(checkout, ""), 200)
		var info session.SessionInfo
		check(json.Unmarshal([]byte(body), &info))
		if info.ID != id || info.Directory != "" || info.FolderID != "" || info.WorktreeOf != sub || info.ConversationState != "starting" || info.ProjectKey == "" {
			t.Fatalf("%s start did not publish the pending worktree: %s", filepath.Base(home), body)
		}
		store := openCrewThreadStore(t, home)
		awaitStart(t, store.Reader, id, 0)
		saved, err := session.StoredSession(t.Context(), store.Reader, id)
		check(err)
		expected := filepath.Join(checkout, "subfolder")
		identity, err := network.FolderIdentity(expected)
		check(err)
		if saved.Directory != expected || saved.FolderID != identity || saved.WorktreeOf != sub || saved.DefinitionRoot != sub || saved.ProjectKey != info.ProjectKey {
			t.Fatalf("%s did not publish the selected checkout: %+v", filepath.Base(home), saved)
		}
		const newID = "session-1123456789abcdef0123456789abcdef"
		newName := "Fixture New " + filepath.Base(home)
		newRequest, err := json.Marshal(map[string]any{"id": newID, "directory": sub, "harness": "codex", "mode": "default", "transport": "acp", "worktree": "new", "worktree_name": newName, "carry": true})
		check(err)
		stopAtCleanup(t, []string{home}, newID)
		var pending session.SessionInfo
		check(json.Unmarshal([]byte(startChat("", string(newRequest), 200)), &pending))
		if pending.ConversationState != "starting" || pending.Directory != "" || pending.WorktreeOf != sub {
			t.Fatalf("new worktree start should return its pending row, got %+v", pending)
		}
		t.Cleanup(func() {
			if t.Failed() {
				var notice string
				if store.Reader.QueryRow("SELECT body FROM conversation_events WHERE session_id=? AND kind='notice' ORDER BY seq DESC LIMIT 1", newID).Scan(&notice) == nil {
					t.Logf("%s new-worktree notice: %s", filepath.Base(home), notice)
				}
			}
		})
		awaitStart(t, store.Reader, newID, 0)
		created, err := session.StoredSession(t.Context(), store.Reader, newID)
		check(err)
		newRoot := filepath.Join(filepath.Dir(checkout), "fixture-new-"+filepath.Base(home))
		if created.Directory != filepath.Join(newRoot, "subfolder") || created.DefinitionRoot != sub || created.ProjectKey != info.ProjectKey {
			t.Fatalf("start selected the wrong new checkout: %+v", created)
		}
		for file, want := range map[string]string{"subfolder/README": "carried fixture\n", ".env": "SYNTHETIC=fixture\n", "cache/local-link": "included fixture\n"} {
			data, err := os.ReadFile(filepath.Join(newRoot, file))
			check(err)
			if string(data) != want {
				t.Fatalf("%s is %q, want %q", file, data, want)
			}
		}
		if _, err := os.Lstat(filepath.Join(newRoot, "cache", "outside-link")); !os.IsNotExist(err) {
			t.Fatalf("included a link outside the checkout: %v", err)
		}
		if out, err := exec.Command("git", "-C", main, "stash", "list").CombinedOutput(); err != nil || len(out) != 0 {
			t.Fatalf("carry changed the stash: %v %q", err, out)
		}
		if out, err := exec.Command("git", "-C", newRoot, "branch", "--show-current").CombinedOutput(); err != nil || strings.TrimSpace(string(out)) != "ap/"+filepath.Base(newRoot) {
			t.Fatalf("new worktree branch: %v %q", err, out)
		}

		// Model an interrupted preparation as the reaper records it, with its original claim and notice.
		check(network.StopWorker(t.Context(), home, id))
		waitWorkerGone(t, home, id)
		tx, err := store.DB.Begin()
		check(err)
		defer tx.Rollback()
		var seq int64
		now := time.Now()
		check(tx.QueryRow("UPDATE sessions SET directory='',folder_id='',ended_at=?,last_seq=last_seq+1 WHERE id=? RETURNING last_seq", session.SessionTimestamp(now), id).Scan(&seq))
		notice := fmt.Sprintf("{\"seq\":%d,\"ts\":%d,\"kind\":\"notice\",\"payload\":{\"code\":\"start_preparation_failed\",\"trace_id\":\"fixture-trace\",\"severity\":\"error\"}}", seq, now.UnixMilli())
		_, err = tx.Exec("INSERT INTO conversation_events(session_id,seq,body) VALUES(?,?,?)", id, seq, notice)
		check(err)
		check(tx.Commit())
		retryBody := fmt.Sprintf("{\"id\":%q}", id)
		startChat("?retry_start=wrong-trace", retryBody, 409)
		pending = session.SessionInfo{}
		check(json.Unmarshal([]byte(startChat("?retry_start=fixture-trace", retryBody, 200)), &pending))
		if pending.ID != id || pending.ConversationState != "starting" || !pending.EndedAt.IsZero() {
			t.Fatalf("retry did not reset the failed preparation: %+v", pending)
		}
		awaitStart(t, store.Reader, id, 0)
		var restarted network.WorkerRecord
		for deadline := time.Now().Add(5 * time.Second); ; {
			restarted, err = network.ReadWorkerRecord(home, id)
			if err == nil {
				break
			}
			if !os.IsNotExist(err) || time.Now().After(deadline) {
				check(err)
			}
			time.Sleep(10 * time.Millisecond)
		}
		startChat("?retry_start=fixture-trace", retryBody, 200)
		afterReplay, err := network.ReadWorkerRecord(home, id)
		check(err)
		if afterReplay.PID != restarted.PID || afterReplay.Address != restarted.Address {
			t.Fatal("retry replay started a second worker")
		}

		// Model Go's parked state using an ordinary snapshot commit and the same ref name and parent.
		check(network.StopWorker(t.Context(), home, id))
		waitWorkerGone(t, home, id)
		base := gitAt(checkout, "rev-parse", "HEAD")
		parked := filepath.Join(checkout, "subfolder", "parked.txt")
		check(os.WriteFile(parked, []byte("restore this fixture\n"), 0600))
		gitAt(checkout, "add", "subfolder/parked.txt")
		gitAt(checkout, "commit", "-qm", "agentpack ap/selected")
		snapshot := gitAt(checkout, "rev-parse", "HEAD")
		git("update-ref", "refs/agentpack/park/selected", snapshot)
		gitAt(checkout, "reset", "--hard", base)
		git("worktree", "remove", "--force", checkout)
		resumed := startChat("/"+id+"/resume", "{}", 200)
		var resumedInfo session.SessionInfo
		check(json.Unmarshal([]byte(resumed), &resumedInfo))
		if resumedInfo.ID != id || resumedInfo.Directory != expected || resumedInfo.ConversationState != "starting" {
			t.Fatalf("resume of a parked worktree returned %s", resumed)
		}
		if home == rustHome {
			awaitStart(t, store.Reader, id, 0)
			saved, err := session.StoredSession(t.Context(), store.Reader, id)
			check(err)
			identity, err := network.FolderIdentity(expected)
			check(err)
			if saved.FolderID != identity {
				t.Fatalf("resumed worker has stale folder identity %s, expected %s", saved.FolderID, identity)
			}
		}
		// Go restores the checkout before replying, but its worker guard still compares the old
		// inode. Rust records the restored folder identity before launching the new worker.
		data, err := os.ReadFile(parked)
		check(err)
		if string(data) != "restore this fixture\n" || gitAt(checkout, "rev-parse", "HEAD") != base {
			t.Fatalf("restored checkout lost its changes or branch: %q", data)
		}
		if ref := gitAt(main, "for-each-ref", "--format=%(refname)", "refs/agentpack/park/selected"); ref != "" {
			t.Fatalf("park ref remained after successful restore: %s", ref)
		}
		check(os.Remove(parked))
		check(store.Close())
	}
}
