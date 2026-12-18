//go:build darwin || linux

package gateway

import (
	"bufio"
	"context"
	"encoding/base64"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestRustReplicationGoParity(t *testing.T) {
	release := make(chan struct{})
	var once sync.Once
	ready := func() { once.Do(func() { close(release) }) }
	goNode, rustNode, _, base, addr := rustMeshPairObserved(t, false, func(w http.ResponseWriter, r *http.Request, next http.Handler) {
		if r.URL.Path == "/api/sync/log" {
			select {
			case <-release:
			case <-r.Context().Done():
				return
			}
		}
		next.ServeHTTP(w, r)
	})
	t.Cleanup(ready)
	ctx := t.Context()
	client := &http.Client{Timeout: time.Second}
	defer client.CloseIdleConnections()
	check := func(err error) {
		t.Helper()
		if err != nil {
			t.Fatal(err)
		}
	}
	request := func(method, path, body string, want int) string {
		t.Helper()
		req, err := http.NewRequestWithContext(ctx, method, base+path, strings.NewReader(body))
		check(err)
		req.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "viewer"})
		req.Header.Set("Origin", base)
		resp, err := client.Do(req)
		check(err)
		defer resp.Body.Close()
		data, err := io.ReadAll(resp.Body)
		check(err)
		if resp.StatusCode != want {
			t.Fatalf("%s: %d %s", path, resp.StatusCode, data)
		}
		return string(data)
	}
	target, err := url.Parse("http://" + addr)
	check(err)
	request("GET", "/api/sync/log?schema=0", "", 403)
	eventCtx, cancelEvents := context.WithTimeout(ctx, 4*time.Second)
	defer cancelEvents()
	eventRequest, err := http.NewRequestWithContext(eventCtx, http.MethodGet, base+"/api/events", nil)
	check(err)
	eventRequest.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "viewer"})
	stream, err := http.DefaultClient.Do(eventRequest)
	check(err)
	defer stream.Body.Close()
	if stream.StatusCode != 200 {
		t.Fatalf("subscribe to replication effects: %s", stream.Status)
	}
	goWrite := func(sql string) { t.Helper(); _, err := goNode.store.DB.Exec(sql); check(err) }
	rustWrite := func(sql string) { t.Helper(); _, err := rustNode.store.DB.Exec(sql); check(err) }
	goWrite("INSERT INTO sessions(id,node_id,name) VALUES ('replicated','go-node','go')")
	goWrite("INSERT INTO agent_credentials(key,value) VALUES ('fixture',json_object('rev',3))")
	recordOrigin(t, goNode, "origin.json", func(c state.Change) bool {
		return (c.Table == "sessions" && strings.Contains(string(c.PK), "replicated")) ||
			(c.Table == "agent_credentials" && strings.Contains(string(c.PK), "fixture"))
	})
	rustWrite("INSERT INTO agent_credentials(key,value) VALUES ('fixture',json_object('rev',2))")
	rustWrite("INSERT INTO mesh_settings(key,value) VALUES ('from-rust','ok')")
	// The first pull also enrolls the caller at the verified peer boundary.
	pull := func(g *Gateway) { t.Helper(); _, _, err := pullState(ctx, g.store, client, target, nil); check(err) }
	pull(goNode)
	ready()
	request("POST", "/api/library/replication/sync", `{"peer":"go-node"}`, 200)
	scanner := bufio.NewScanner(stream.Body)
	notified := false
	for scanner.Scan() {
		if strings.Contains(scanner.Text(), `"topic":"replication"`) {
			notified = true
			break
		}
	}
	if !notified {
		t.Fatalf("replication contact did not notify browser: %v", scanner.Err())
	}
	cancelEvents()
	deadline := time.Now().Add(time.Second)
	for {
		var count int
		check(rustNode.store.Reader.QueryRow("SELECT count(*) FROM sessions WHERE id='replicated' AND name='go'").Scan(&count))
		if count == 1 {
			break
		}
		if time.Now().After(deadline) {
			t.Fatal(request("GET", "/api/library/replication/peers", "", 200))
		}
		runtime.Gosched()
	}
	rustWrite("UPDATE sessions SET name='shared' WHERE id='replicated'")
	pull(goNode)
	relay, err := state.Open(t.TempDir())
	check(err)
	defer relay.Close()
	third := &Gateway{store: relay}
	pull(third)
	pull(third)
	for _, g := range []*Gateway{rustNode, goNode, third} {
		var name, setting string
		var rev int
		check(g.store.Reader.QueryRow("SELECT name,(SELECT value FROM mesh_settings WHERE key='from-rust'),(SELECT json_extract(value,'$.rev') FROM agent_credentials WHERE key='fixture') FROM sessions WHERE id='replicated'").Scan(&name, &setting, &rev))
		if g == goNode {
			recordGoParity(t, "state.json", []any{name, setting, rev})
		}
		if name != "shared" || setting != "ok" || rev != 3 {
			t.Fatalf("convergence: name=%s setting=%s rev=%d", name, setting, rev)
		}
	}
	if os.Getenv("AGENTPACK_RECORD_PARITY") != "" {
		recordRelay(t, client, target)
	}
	site, err := rustNode.store.SiteID(ctx)
	check(err)
	response, err := client.Get(fmt.Sprintf("%s/api/sync/log?schema=%d&origin=%x&after=0&max_bytes=2", target, replicationVersion, site))
	check(err)
	defer response.Body.Close()
	var page stateChangePage
	check(json.NewDecoder(response.Body).Decode(&page))
	if page.Transfer == nil {
		t.Fatal("expected oversized transaction")
	}
	changes, err := fetchStateTransfer(ctx, client, target, page)
	check(err)
	if len(changes) == 0 {
		t.Fatal("empty state transfer")
	}
	events, err := client.Get(target.String() + "/api/sync/events")
	check(err)
	event, err := bufio.NewReader(events.Body).ReadString('\n')
	events.Body.Close()
	check(err)
	recordGoParity(t, "sse.json", []string{event, events.Header.Get("Content-Type")})
	if event != "event: state\n" || events.Header.Get("Content-Type") != "text/event-stream" {
		t.Fatal("missing state SSE")
	}
	if list := request("GET", "/api/library/replication/peers", "", 200); !strings.Contains(list, "go-node") {
		t.Fatal(list)
	}
	request("DELETE", "/api/library/replication/peers/go-node", "", 200)
	request("POST", "/api/library/replication/sync", `{"peer":"go-node"}`, 400)
	request("POST", "/api/library/replication/peers", `{"peer":"go-node"}`, 200)
	rustWrite("INSERT INTO mesh_settings(key,value) SELECT 'main_node',node_id FROM local_node UNION ALL SELECT 'main_epoch','7'")
	for _, tc := range []struct {
		body   string
		status int
	}{{"{}", 400}, {`{"epoch":6}`, 409}, {`{"epoch":7}`, 200}} {
		resp, err := client.Post(target.String()+"/api/sync/main/release", "application/json", strings.NewReader(tc.body))
		check(err)
		data, err := io.ReadAll(resp.Body)
		resp.Body.Close()
		check(err)
		if resp.StatusCode != tc.status {
			t.Fatalf("release %d %s", resp.StatusCode, data)
		}
	}
	var released int
	check(rustNode.store.Reader.QueryRow("SELECT count(*) FROM main_release WHERE epoch=7").Scan(&released))
	if released != 1 {
		t.Fatal("wrong epoch released")
	}
}

func TestRustAutoResumeFromMainGoParity(t *testing.T) {
	root := t.TempDir()
	fixture := filepath.Join(root, "replay.jsonl")
	check := func(err error) {
		t.Helper()
		if err != nil {
			t.Fatal(err)
		}
	}
	check(os.WriteFile(fixture, []byte("{\"seq\":1,\"ts\":1000,\"kind\":\"agent_message_chunk\",\"payload\":{\"text\":{\"text\":\"reply\"}}}\n"), 0600))
	t.Setenv("AGENTPACK_TEST_ACP", "2")
	t.Setenv("AGENTPACK_TEST_ACP_FIXTURE", fixture)
	const id = "session-77777777777777777777777777777777"
	goNode, rustNode, _, base, _ := rustMeshPair(t, false, func(g *Gateway) {
		check(g.store.BindNode(t.Context(), "rust-node"))
		_, err := g.store.DB.Exec("INSERT INTO registry_peers(node_id,mesh,removed) VALUES ('go-node',1,0)")
		check(err)
		_, err = g.store.DB.Exec("INSERT INTO mesh_settings(key,value) VALUES ('main_node','offline-main')")
		check(err)
		identity, err := network.FolderIdentity(root)
		check(err)
		owner := session.BrowserActor(testBrowserEmail)
		owner.Incarnation = "mesh-owner"
		check(session.UpsertSession(t.Context(), g.store.DB, session.SessionInfo{
			ID: id, Directory: root, FolderID: identity, Harness: "codex", Mode: "default",
			Transport: "acp", AgentSessionID: "test-session", ConversationState: "working", StartedBy: &owner,
		}))
		_, err = g.store.DB.Exec("UPDATE sessions SET ended_at=? WHERE id=?", time.Now().UnixNano(), id)
		check(err)
		appendStoredEvent(t, g, id, "prompt", json.RawMessage(`{"text":{"text":"Interrupted"}}`))
	})
	t.Cleanup(func() {
		ctx, cancel := context.WithTimeout(context.Background(), 2*time.Second)
		defer cancel()
		if err := network.StopWorker(ctx, rustNode.options.Home, id); err != nil {
			t.Error(err)
		}
	})
	client := &http.Client{Timeout: 3 * time.Second, Transport: &http.Transport{}}
	t.Cleanup(client.CloseIdleConnections)
	request := func(method, path, body string) string {
		t.Helper()
		req, err := http.NewRequestWithContext(t.Context(), method, base+path, strings.NewReader(body))
		check(err)
		req.Header.Set("Origin", base)
		req.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "viewer"})
		resp, err := client.Do(req)
		check(err)
		defer resp.Body.Close()
		data, err := io.ReadAll(resp.Body)
		check(err)
		if resp.StatusCode != 200 {
			t.Fatalf("%s %s: %d %s", method, path, resp.StatusCode, data)
		}
		return string(data)
	}

	_, err := goNode.store.DB.Exec("INSERT INTO mesh_settings(key,value) VALUES ('fixture-auto-resume-pull','ready')")
	check(err)
	recordOrigin(t, goNode, "origin.json", func(c state.Change) bool {
		return c.Table == "mesh_settings" && strings.Contains(string(c.PK), "fixture-auto-resume-pull")
	})
	request("POST", "/api/library/replication/sync", `{"peer":"go-node"}`)
	ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
	defer cancel()
	tick := time.NewTicker(10 * time.Millisecond)
	defer tick.Stop()
	await := func(label string, ready func() bool) {
		t.Helper()
		for !ready() {
			select {
			case <-ctx.Done():
				t.Fatalf("%s: %s\n%s", label, request("GET", "/api/sessions/"+id, ""),
					request("GET", "/api/sessions/"+id+"/conversation", ""))
			case <-tick.C:
			}
		}
	}
	await("Go peer never replicated to Rust", func() bool {
		var received bool
		check(rustNode.store.Reader.QueryRow("SELECT EXISTS(SELECT 1 FROM mesh_settings WHERE key='fixture-auto-resume-pull')").Scan(&received))
		return received
	})
	if row := request("GET", "/api/sessions/"+id, ""); !strings.Contains(row, `"resume_pending":true`) {
		t.Fatalf("a pull from a non-Main gateway advanced the resume: %s", row)
	}
	_, err = rustNode.store.DB.Exec("UPDATE mesh_settings SET value='go-node' WHERE key='main_node'")
	check(err)
	await("chat did not resume after catching up to Main", func() bool {
		var resumed bool
		check(rustNode.store.Reader.QueryRow(`SELECT ended_at=0 AND conversation_state='idle'
 FROM sessions WHERE id=?`, id).Scan(&resumed))
		return resumed
	})
	recordGoParity(t, "resume.json", []any{true, 0, "idle"})
}

func rustMoveRepo(t *testing.T) string {
	t.Helper()
	if os.Getenv("AGENTPACK_RUST_HOST") == "" || os.Getenv("AGENTPACK_RUST_DB") == "" {
		t.Skip("requires Rust host and DB")
	}
	t.Setenv("GIT_AUTHOR_DATE", "2025-01-01T00:00:00Z")
	t.Setenv("GIT_COMMITTER_DATE", "2025-01-01T00:00:00Z")
	repo := gitRepo(t)
	if t.Name() == "TestRustMoveSourceGoParity" {
		recordMoveCheckout(t, repo)
	}
	write(t, filepath.Join(repo, "pending"), "uncommitted")

	write(t, filepath.Join(repo, ".env"), "included")
	return repo
}

func TestRustMoveGoParity(t *testing.T) {
	const fixtureOrigin = "https://move-fixture.invalid/"
	rustMoveDestination(t, false, false, fixtureOrigin)
	t.Run("clones_before_requesting_full_history", func(t *testing.T) {
		rustMoveDestination(t, true, false, fixtureOrigin)
	})
	if os.Getenv("AGENTPACK_RECORD_PARITY") == "" {
		t.Run("clones_ssh_before_requesting_full_history", func(t *testing.T) {
			rustMoveDestination(t, true, false, "git@move-fixture.invalid:")
		})
		t.Run("clones_with_the_organizations_identity", func(t *testing.T) {
			rustMoveDestination(t, true, false, "https://github.com/")
		})
	}
	t.Run("carries_lfs_objects", func(t *testing.T) {
		if _, err := exec.LookPath("git-lfs"); err != nil {
			if os.Getenv("AGENTPACK_RECORD_PARITY") != "" {
				t.Fatal("git lfs is required to record the LFS move")
			}
			t.Skip("git lfs is not installed")
		}
		rustMoveDestination(t, false, true, fixtureOrigin)
	})
}

func rustMoveDestination(t *testing.T, clone, lfs bool, originPrefix string) {
	t.Helper()
	repo := rustMoveRepo(t)
	t.Setenv("GIT_SSH_COMMAND", "false")
	t.Setenv("GIT_ALLOW_PROTOCOL", "file")
	const orgToken = "fixture-org-token"
	const defaultToken = "fixture-default-token"
	var githubAPI *httptest.Server
	var probes atomic.Int32
	path := os.Getenv("PATH")
	if originPrefix == "https://github.com/" {
		githubAPI = httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if r.URL.Path != "/user/orgs" {
				http.NotFound(w, r)
				return
			}
			probes.Add(1)
			switch r.Header.Get("Authorization") {
			case "Bearer " + orgToken:
				fmt.Fprint(w, `[{"login":"OWNER"}]`)
			case "Bearer " + defaultToken:
				fmt.Fprint(w, `[]`)
			default:
				t.Error("organization discovery used an unexpected credential")
				w.WriteHeader(http.StatusUnauthorized)
			}
		}))
		t.Cleanup(githubAPI.Close)
		t.Setenv("AGENTPACK_GITHUB_API_URL", githubAPI.URL)
		exe, err := exec.LookPath("git")
		if err != nil {
			t.Fatal(err)
		}
		shim := filepath.Join(t.TempDir(), "git")
		write(t, shim, `#!/bin/sh
if [ "$7" = "https://github.com/owner/repo.git" ]; then
  [ "$GIT_CONFIG_KEY_1" = "http.https://github.com/.extraHeader" ] || exit 1
  [ "$GIT_CONFIG_VALUE_1" = "$AP_MOVE_FIXTURE_HEADER" ] || exit 1
fi
exec "$AP_MOVE_FIXTURE_GIT" "$@"
`)
		if err := os.Chmod(shim, 0700); err != nil {
			t.Fatal(err)
		}
		t.Setenv("AP_MOVE_FIXTURE_GIT", exe)
		t.Setenv("AP_MOVE_FIXTURE_HEADER", "Authorization: Basic "+base64.StdEncoding.EncodeToString([]byte("x-access-token:"+orgToken)))
		t.Setenv("PATH", filepath.Dir(shim)+string(os.PathListSeparator)+path)
	}
	seedGitIdentities := func(target *Gateway) {
		if githubAPI == nil {
			return
		}
		creds := target.store.Credentials()
		for id, token := range map[string]string{"personal": defaultToken, "work": orgToken} {
			identity := state.GitIdentity{ID: id, Account: testBrowserEmail, Name: id, Email: id + "@example.invalid",
				Secret: native.GitIdentitySecret{GHLogin: id, GHToken: native.NewGitHubToken(token)}}
			if err := creds.InsertGitIdentity(t.Context(), identity); err != nil {
				t.Fatal(err)
			}
		}
		if err := creds.SetGitIdentityDefault(t.Context(), testBrowserEmail, "personal"); err != nil {
			t.Fatal(err)
		}
	}
	origin := originPrefix + "owner/repo.git"
	upstream := t.TempDir()
	if clone {
		owner := filepath.Join(upstream, "owner")
		if err := os.Mkdir(owner, 0700); err != nil {
			t.Fatal(err)
		}
		bare := filepath.Join(owner, "repo.git")
		git(t, repo, "clone", "--bare", "--template=", "-q", repo, bare)
		git(t, bare, "remote", "remove", "origin")
		recordMoveCheckout(t, bare)
	}
	config := filepath.Join(t.TempDir(), "gitconfig")
	git(t, repo, "config", "--file", config, "url.file://"+filepath.ToSlash(upstream)+"/.insteadOf", originPrefix)
	t.Setenv("GIT_CONFIG_GLOBAL", config)
	if lfs {
		git(t, repo, "lfs", "install", "--skip-repo")
		if os.Getenv("AGENTPACK_RECORD_PARITY") != "" {
			data, err := os.ReadFile(config)
			if err != nil {
				t.Fatal(err)
			}
			settings := strings.ReplaceAll(string(data), "file://"+filepath.ToSlash(upstream), "$UPSTREAM")
			recordGoParity(t, "lfs-config.json", []string{settings})
		}
		git(t, repo, "config", "lfs.storage", filepath.Join(t.TempDir(), "lfs-cache"))
		git(t, repo, "lfs", "track", "*.bin")
		write(t, filepath.Join(repo, "data.bin"), "committed large-object content\n")
		git(t, repo, "add", "--", ".gitattributes", "data.bin")
		git(t, repo, "commit", "-qm", "LFS fixture")
		if pointer := git(t, repo, "show", "HEAD:data.bin"); !strings.Contains(pointer, "oid sha256:") {
			t.Fatalf("expected a Git LFS pointer")
		}
		write(t, filepath.Join(repo, "data.bin"), "edited large-object content\n")
	}
	git(t, repo, "remote", "add", "origin", origin)
	git(t, repo, "update-ref", "refs/remotes/origin/main", "HEAD")
	var tape moveTape
	var thin, full atomic.Bool
	peer := tape.peer(t)
	goNode, rustNode, _, _, addr := rustMeshPairObserved(t, false, func(w http.ResponseWriter, r *http.Request, next http.Handler) {
		if strings.HasSuffix(r.URL.Path, "/bundle") {
			if r.URL.RawQuery == "" {
				thin.Store(true)
			} else if r.URL.Query().Get("full") == "1" && thin.Load() {
				full.Store(true)
			}
		}
		peer(w, r, next)
	}, func(target *Gateway) {
		if err := target.setNodeSetting(t.Context(), settingWorkspaceFolder, t.TempDir()); err != nil {
			t.Fatal(err)
		}
		seedGitIdentities(target)
	})
	if githubAPI != nil {
		t.Setenv("PATH", path)
	}
	target, err := url.Parse("http://" + addr)
	if err != nil {
		t.Fatal(err)
	}
	target = tape.proxy(t, target)
	pair := &movePair{a: goNode, b: rustNode, bID: "rust-node"}
	if err := goNode.options.Library.Store.EnrollPeer(pair.bID); err != nil {
		t.Fatal(err)
	}
	goNode.moveTarget = func(_ context.Context, node string) (*url.URL, error) { return pick(node, pair.bID, target) }
	const id = "session-move1"
	pair.chat(t, id, repo, "")
	if err := goNode.startMove(t.Context(), id, pair.bID, testBrowserEmail); err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithTimeout(t.Context(), 8*time.Second)
	defer cancel()
	select {
	case <-tape.finished:
	case <-ctx.Done():
		codes, last := pair.notices(t, id)
		t.Fatalf("destination did not finish the move: %v %v", codes, last)
	}
	row := pair.row(t, id)
	if row.NodeID != pair.bID || row.AgentSessionID != "" || row.WorktreeOf == "" || row.FolderID == "" {
		codes, last := pair.notices(t, id)
		t.Fatal("incomplete handover", codes, last)
	}
	fileIs(t, filepath.Join(row.Directory, "pending"), "uncommitted")
	fileIs(t, filepath.Join(row.Directory, ".env"), "included")
	if lfs {
		payloads := []struct{ root, expected string }{
			{row.WorktreeOf, "committed large-object content\n"},
			{row.Directory, "edited large-object content\n"},
			{repo, "edited large-object content\n"},
		}
		var observed []string
		for _, payload := range payloads {
			path := filepath.Join(payload.root, "data.bin")
			fileIs(t, path, payload.expected)
			if os.Getenv("AGENTPACK_RECORD_PARITY") != "" {
				data, err := os.ReadFile(path)
				if err != nil {
					t.Fatal(err)
				}
				observed = append(observed, string(data))
			}
		}
		recordGoParity(t, "lfs.json", observed)
	}
	if !thin.Load() || full.Load() == clone {
		t.Fatalf("bundle negotiation: asked for thin=%t full=%t with clone=%t", thin.Load(), full.Load(), clone)
	}
	if githubAPI != nil {
		if probes.Load() != 2 {
			t.Fatalf("Rust move probed %d GitHub identities, want 2", probes.Load())
		}
		seedGitIdentities(goNode)
		goNode.gitHubAPIBase = githubAPI.URL
		token, err := goNode.moveGitHubToken(t.Context(), pair.bID, testBrowserEmail, moveOffer{Origin: origin})
		if err != nil || token.Digest() != native.NewGitHubToken(orgToken).Digest() || probes.Load() != 4 {
			t.Fatalf("Go move did not resolve an organization identity: %v", err)
		}
	}
	tape.record(t, row, nil, repo, "file://"+filepath.ToSlash(upstream), "$UPSTREAM")
}

func TestRustMoveSourceGoParity(t *testing.T)  { rustMoveSource(t, false) }
func TestRustMoveFailureGoParity(t *testing.T) { rustMoveSource(t, true) }
func rustMoveSource(t *testing.T, fail bool) {
	t.Helper()
	repo := rustMoveRepo(t)
	var tape moveTape
	goNode, rustNode, _, base, addr := rustMeshPairObserved(t, false, tape.peer(t))
	target, err := url.Parse("http://" + addr)
	if err != nil {
		t.Fatal(err)
	}
	target = tape.proxy(t, target)
	pair := &movePair{a: rustNode, b: goNode, bID: "go-node"}
	if err := goNode.options.Library.Store.EnrollPeer("rust-node"); err != nil {
		t.Fatal(err)
	}
	goNode.moveTarget = func(_ context.Context, node string) (*url.URL, error) { return pick(node, "rust-node", target) }
	if fail {
		if err := goNode.setNodeSetting(t.Context(), settingWorkspaceFolder, filepath.Join(repo, "README.md")); err != nil {
			t.Fatal(err)
		}
	}
	const id = "session-move2"
	pair.chat(t, id, repo, "")
	req, err := http.NewRequestWithContext(t.Context(), "POST", base+"/api/sessions/"+id+"/move", strings.NewReader(`{"to":"go-node"}`))
	if err != nil {
		t.Fatal(err)
	}
	req.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "viewer"})
	req.Header.Set("Origin", base)
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer resp.Body.Close()
	if resp.StatusCode != 200 {
		data, _ := io.ReadAll(resp.Body)
		t.Fatalf("start %d %s", resp.StatusCode, data)
	}
	deadline := time.Now().Add(5 * time.Second)
	for {
		row := pair.row(t, id)
		codes, notice := pair.notices(t, id)
		if row.NodeID == pair.bID || slices.Contains(codes, "move_failed") {
			break
		}
		if !time.Now().Before(deadline) {
			t.Fatalf("source did not settle the move: %v %v", codes, notice)
		}
		time.Sleep(20 * time.Millisecond)
	}
	goNode.starting.Wait()
	row := pair.row(t, id)
	if fail {
		codes, _ := pair.notices(t, id)
		if row.NodeID != "rust-node" || row.AgentSessionID != "native" || strings.Join(codes, ",") != "moving,move_failed" {
			t.Fatal("failed transfer lost its source", codes)
		}
		fileIs(t, filepath.Join(repo, "pending"), "uncommitted")
		tape.record(t, row, codes, repo)
		return
	}
	if row.NodeID != pair.bID || row.AgentSessionID != "" || row.WorktreeOf == "" || row.FolderID == "" {
		codes, last := pair.notices(t, id)
		t.Fatal("incomplete handover", codes, last)
	}
	fileIs(t, filepath.Join(row.Directory, "pending"), "uncommitted")
	fileIs(t, filepath.Join(row.Directory, ".env"), "included")
	tape.record(t, row, nil, repo)
}

func TestRustContentLocationsGoParity(t *testing.T) {
	if os.Getenv("AGENTPACK_RUST_PM") == "" {
		t.Skip("requires pinned PM")
	}
	key := strings.Repeat("a", 64)
	var root, hash string
	check := func(err error) {
		t.Helper()
		if err != nil {
			t.Fatal(err)
		}
	}
	seed := func(g *Gateway) string {
		root := filepath.Join(g.options.Home, "cache", key)
		check(os.MkdirAll(root, 0700))
		write(t, filepath.Join(root, "script"), "verified")
		var err error
		hash, err = cache.TreeDigest(root)
		check(err)
		stamps := filepath.Join(g.options.Home, "verified")
		check(os.MkdirAll(stamps, 0700))
		metadata, _, err := paths.TreeMetadata(root)
		check(err)
		write(t, filepath.Join(stamps, key+".json"), fmt.Sprintf(`{"content_hash":%q,"metadata":%q}`, hash, metadata))
		return root
	}
	goNode, rustNode, _, _, addr := rustMeshPair(t, false, func(g *Gateway) { root = seed(g) })
	var count int
	deadline := time.Now().Add(time.Second)
	for count == 0 {
		check(rustNode.store.Reader.QueryRow("SELECT count(*) FROM cache_locations WHERE cache_key=? AND content_hash=?", key, hash).Scan(&count))
		if time.Now().After(deadline) {
			t.Fatal("cache entry missing")
		}
		runtime.Gosched()
	}
	path := "http://" + addr + "/api/cache/" + key + "?hash=" + url.QueryEscape(hash)
	resp, err := http.Get(path)
	check(err)
	defer resp.Body.Close()
	if resp.StatusCode != 200 {
		t.Fatal(resp.StatusCode)
	}
	dest := t.TempDir()
	check(cache.ExtractPeerTar(resp.Body, dest))
	fileIs(t, filepath.Join(dest, "script"), "verified")
	write(t, filepath.Join(root, "script"), "corrupt")
	resp, err = http.Get(path)
	check(err)
	defer resp.Body.Close()
	if resp.StatusCode != 409 {
		t.Fatalf("corruption: %d", resp.StatusCode)
	}
	if os.Getenv("AGENTPACK_RECORD_PARITY") != "" {
		goRoot := seed(goNode)
		check(goNode.cacheTransfer().AdvertiseLocations(t.Context()))
		check(goNode.options.Library.Store.EnrollPeer("rust-node"))
		var location int
		check(goNode.store.Reader.QueryRow("SELECT count(*) FROM cache_locations WHERE cache_key=? AND content_hash=?", key, hash).Scan(&location))
		var statuses []int
		var contents string
		for range 2 {
			r := httptest.NewRequest("GET", "/api/cache/"+key+"?hash="+url.QueryEscape(hash), nil)
			r.SetPathValue("cache_key", key)
			w := httptest.NewRecorder()
			goNode.serveCache(w, r.WithContext(context.WithValue(r.Context(), replicaPeerKey{}, "rust-node")))
			statuses = append(statuses, w.Code)
			if w.Code == 200 {
				out := t.TempDir()
				check(cache.ExtractPeerTar(w.Body, out))
				bytes, err := os.ReadFile(filepath.Join(out, "script"))
				check(err)
				contents = string(bytes)
			}
			write(t, filepath.Join(goRoot, "script"), "corrupt")
		}
		recordGoParity(t, "cache.json", []any{map[string]any{"key": key, "hash": hash, "locations": location, "statuses": statuses, "contents": contents}})
	}
}
func TestRustLegacyHistoryGoParity(t *testing.T) {
	seed := func(g *Gateway) {
		_, err := g.store.DB.Exec(`INSERT INTO sessions(id,node_id,transport,ended_at,last_used,hidden,last_seq) SELECT 'session-old',node_id,'acp',42,51,1,1 FROM local_node;
 INSERT INTO conversation_events(session_id,seq,body) VALUES ('session-old',1,'{"seq":1,"kind":"prompt"}')`)
		if err != nil {
			t.Fatal(err)
		}
	}
	goNode, rustNode, _, _, _ := rustMeshPair(t, false, seed)
	seed(goNode)
	if err := restoreLegacyHistory(t.Context(), goNode.store); err != nil {
		t.Fatal(err)
	}
	for _, g := range []*Gateway{goNode, rustNode} {
		var hidden, closed int
		deadline := time.Now().Add(time.Second)
		for {
			err := g.store.Reader.QueryRow("SELECT hidden,closed_at FROM sessions WHERE id='session-old'").Scan(&hidden, &closed)
			if err != nil {
				t.Fatal(err)
			}
			if hidden == 0 && closed == 51 {
				if g == goNode {
					recordGoParity(t, "state.json", []int{hidden, closed})
				}
				break
			}
			if time.Now().After(deadline) {
				t.Fatal(hidden, closed)
			}
			runtime.Gosched()
		}
	}
}

func TestRustArchiveGoParity(t *testing.T) {
	now := time.Unix(1_750_000_000, 0)
	old := now.Add(-8 * 24 * time.Hour)
	seed := func(g *Gateway, node string) {
		if err := g.store.BindNode(t.Context(), node); err != nil {
			t.Fatal(err)
		}
		archiveRoles(t, g, node, node)
		archiveFixture(t, g, "session-complete", old, 3, 1, 3)
		archiveFixture(t, g, "session-incomplete", old, 3, 1)
		archiveFixture(t, g, "session-working", old, 1, 1)
		archiveFixture(t, g, "session-approval", old, 1, 1)
		if _, err := g.store.DB.Exec("UPDATE sessions SET conversation_state='working' WHERE id='session-working'; UPDATE sessions SET conversation_state='needs_you' WHERE id='session-approval'"); err != nil {
			t.Fatal(err)
		}
	}
	goNode, rustNode, _, _, _ := rustMeshPair(t, false, func(g *Gateway) { seed(g, "rust-node") })
	seed(goNode, "go-node")
	if count, err := goNode.archivePass(t.Context(), now); err != nil || count != 1 {
		t.Fatal(count, err)
	}
	for _, g := range []*Gateway{goNode, rustNode} {
		deadline := time.Now().Add(time.Second)
		for {
			var complete, held, clocks int
			if err := g.store.Reader.QueryRow(`SELECT count(*),(SELECT count(*) FROM conversation_events),(SELECT count(*) FROM archive_event_clocks) FROM sessions WHERE id='session-complete' AND archived_seq=3 AND archived_at>0`).Scan(&complete, &held, &clocks); err != nil {
				t.Fatal(err)
			}
			if complete == 1 && held == 3 && clocks == 2 {
				break
			}
			if time.Now().After(deadline) {
				t.Fatal(complete, held, clocks)
			}
			runtime.Gosched()
		}
		archive, err := state.ReadArchive(g.options.Home)
		if err != nil {
			t.Fatal(err)
		}
		defer archive.Close()
		var body string
		if err := archive.QueryRow("SELECT body FROM conversation_events WHERE session_id='session-complete' AND seq=3").Scan(&body); err != nil || !strings.Contains(body, "saved history") {
			t.Fatal("archive read", err)
		}
		if g == goNode {
			var stateJSON string
			if err := g.store.Reader.QueryRow(`SELECT json_object('complete',count(*),'held',(SELECT count(*) FROM conversation_events),'clocks',(SELECT count(*) FROM archive_event_clocks)) FROM sessions WHERE id='session-complete' AND archived_seq=3 AND archived_at>0`).Scan(&stateJSON); err != nil {
				t.Fatal(err)
			}
			recordGoParity(t, "archive.json", []json.RawMessage{json.RawMessage(stateJSON), json.RawMessage(body)})
		}
	}
}
