//go:build darwin || linux

package gateway

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/state"
)

func TestRustReplicationGoParity(t *testing.T) {
	goNode, rustNode, _, base, addr := rustMeshPair(t, false)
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
	goWrite := func(sql string) { t.Helper(); _, err := goNode.store.DB.Exec(sql); check(err) }
	rustWrite := func(sql string) { t.Helper(); _, err := rustNode.store.DB.Exec(sql); check(err) }
	goWrite("INSERT INTO sessions(id,node_id,name) VALUES ('replicated','go-node','go')")
	goWrite("INSERT INTO agent_credentials(key,value) VALUES ('fixture',json_object('rev',3))")
	rustWrite("INSERT INTO agent_credentials(key,value) VALUES ('fixture',json_object('rev',2))")
	rustWrite("INSERT INTO mesh_settings(key,value) VALUES ('from-rust','ok')")
	// The first pull also enrolls the caller at the verified peer boundary.
	pull := func(g *Gateway) { t.Helper(); _, _, err := pullState(ctx, g.store, client, target, nil); check(err) }
	pull(goNode)
	request("POST", "/api/library/replication/sync", `{"peer":"go-node"}`, 200)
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
		if name != "shared" || setting != "ok" || rev != 3 {
			t.Fatalf("convergence: name=%s setting=%s rev=%d", name, setting, rev)
		}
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
	_, err = fetchStateTransfer(ctx, client, target, page)
	check(err)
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

func TestRustMoveGoParity(t *testing.T) {
	goNode, rustNode, _, _, addr := rustMeshPair(t, false)
	target, err := url.Parse("http://" + addr)
	if err != nil {
		t.Fatal(err)
	}
	pair := &movePair{a: goNode, b: rustNode, bID: "rust-node"}
	if err := goNode.options.Library.Store.EnrollPeer(pair.bID); err != nil {
		t.Fatal(err)
	}
	goNode.moveTarget = func(_ context.Context, node string) (*url.URL, error) { return pick(node, pair.bID, target) }
	const id = "session-move1"
	repo := gitRepo(t)
	write(t, filepath.Join(repo, "pending"), "uncommitted")
	write(t, filepath.Join(repo, ".gitignore"), ".env\n")
	write(t, filepath.Join(repo, ".env"), "included")
	pair.chat(t, id, repo, "")
	if err := goNode.startMove(t.Context(), id, pair.bID, testBrowserEmail); err != nil {
		t.Fatal(err)
	}
	deadline := time.Now().Add(2 * time.Second)
	for {
		row := pair.row(t, id)
		if row.NodeID == pair.bID {
			if row.AgentSessionID != "" || row.WorktreeOf == "" || row.FolderID == "" {
				t.Fatal("incomplete handover")
			}
			fileIs(t, filepath.Join(row.Directory, "pending"), "uncommitted")
			fileIs(t, filepath.Join(row.Directory, ".env"), "included")
			return
		}
		codes, last := pair.notices(t, id)
		if len(codes) > 1 || time.Now().After(deadline) {
			t.Fatal(codes, last)
		}
		time.Sleep(10 * time.Millisecond)
	}
}

func TestRustMoveSourceGoParity(t *testing.T) {
	goNode, rustNode, _, base, addr := rustMeshPair(t, false)
	target, err := url.Parse("http://" + addr)
	if err != nil {
		t.Fatal(err)
	}
	pair := &movePair{a: rustNode, b: goNode, bID: "go-node"}
	if err := goNode.options.Library.Store.EnrollPeer("rust-node"); err != nil {
		t.Fatal(err)
	}
	goNode.moveTarget = func(_ context.Context, node string) (*url.URL, error) { return pick(node, "rust-node", target) }
	const id = "session-move2"
	repo := gitRepo(t)
	write(t, filepath.Join(repo, "pending"), "uncommitted")
	write(t, filepath.Join(repo, ".gitignore"), ".env\n")
	write(t, filepath.Join(repo, ".env"), "included")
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
	goNode.starting.Wait()
	row := pair.row(t, id)
	if row.NodeID != pair.bID || row.AgentSessionID != "" || row.WorktreeOf == "" || row.FolderID == "" {
		codes, last := pair.notices(t, id)
		t.Fatal("incomplete handover", codes, last)
	}
	fileIs(t, filepath.Join(row.Directory, "pending"), "uncommitted")
	fileIs(t, filepath.Join(row.Directory, ".env"), "included")
}
