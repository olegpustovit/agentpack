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
	git := func(args ...string) {
		t.Helper()
		prefix := []string{"-C", main, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.com"}
		if out, err := exec.Command("git", append(prefix, args...)...).CombinedOutput(); err != nil {
			t.Fatalf("git %v: %v %s", args, err, out)
		}
	}
	git("init", "-q", "-b", "main")
	git("add", ".")
	git("commit", "-qm", "fixture")
	workspaces := filepath.Join(root, "workspace")
	hash := sha256.Sum256([]byte(main))
	checkout := filepath.Join(workspaces, "worktrees", fmt.Sprintf("%x", hash[:8]), "selected")
	git("worktree", "add", "-qb", "ap/selected", checkout)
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
		startChat := func(body string, status int) string {
			t.Helper()
			origin := "http://" + record.Address
			req, err := http.NewRequestWithContext(t.Context(), "POST", origin+"/api/sessions", strings.NewReader(body))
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
		if invalid := startChat(payload(main, ""), 422); !strings.Contains(invalid, `"field":"worktree"`) {
			t.Fatalf("expected a field error, got %s", invalid)
		}
		startChat(payload(checkout, "native-source"), 400)
		stopAtCleanup(t, []string{home}, id)
		body := startChat(payload(checkout, ""), 200)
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
		check(store.Close())
	}
}
