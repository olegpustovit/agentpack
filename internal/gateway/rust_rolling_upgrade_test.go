//go:build darwin || linux

package gateway

import (
	"context"
	"encoding/json"
	"io"
	"net/http"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestRustRollingUpgradeGoParity(t *testing.T) {
	if os.Getenv("AGENTPACK_RUST_PM") == "" {
		t.Skip("requires pinned PM")
	}
	check := func(err error) {
		t.Helper()
		if err != nil {
			t.Fatal(err)
		}
	}
	project, err := filepath.EvalSymlinks(t.TempDir())
	check(err)
	write(t, filepath.Join(project, "agentpack.toml"), "name='rolling-rust'\n")
	write(t, filepath.Join(project, "pack.lock"), "lockfile_version=2\n")
	legacy := make(chan goPeerExchange, 1)
	released := make(chan goPeerExchange, 1)
	goNode, rustNode, _, base, addr := rustMeshPairObserved(t, false, func(w http.ResponseWriter, r *http.Request, next http.Handler) {
		switch r.URL.Path {
		case "/api/projects/artifacts":
			// Simulate an older Go gateway before this route was added.
			legacy <- observeGoPeer(w, r, http.NotFoundHandler())
		case "/api/sync/main/release":
			released <- observeGoPeer(w, r, next)
		default:
			next.ServeHTTP(w, r)
		}
	}, func(g *Gateway) {
		folderID, err := network.FolderIdentity(project)
		check(err)
		_, err = g.store.DB.Exec("INSERT INTO sessions(id,node_id,name,directory,folder_id,transport) VALUES ('rolling-rust','rust-node','from-rust',?,?,'acp')", project, folderID)
		check(err)
		_, err = g.store.DB.Exec("INSERT INTO agent_credentials(key,value) VALUES ('rolling-rust',json_object('rev',4,'fixture','synthetic-rust'))")
		check(err)
	})
	ctx, cancel := context.WithTimeout(t.Context(), 12*time.Second)
	defer cancel()
	client := &http.Client{Timeout: 2 * time.Second, Transport: &http.Transport{}}
	t.Cleanup(client.CloseIdleConnections)
	peer, err := url.Parse("http://" + addr)
	check(err)
	browser := func(method, path, body string, status int) []byte {
		t.Helper()
		req, err := http.NewRequestWithContext(ctx, method, base+path, strings.NewReader(body))
		check(err)
		req.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "viewer"})
		req.Header.Set("Origin", base)
		req.Header.Set("Content-Type", "application/json")
		resp, err := client.Do(req)
		check(err)
		defer resp.Body.Close()
		data, err := io.ReadAll(resp.Body)
		check(err)
		if resp.StatusCode != status {
			t.Fatalf("%s %s: %d %s", method, path, resp.StatusCode, data)
		}
		return data
	}
	pull := func() {
		t.Helper()
		_, _, err := pullState(ctx, goNode.store, client, peer, nil)
		check(err)
		goNode.replicationApplied(ctx, goNode.store.Replicator().TakeChanged())
	}
	wait := func(query, want string) {
		t.Helper()
		for {
			var value string
			check(rustNode.store.Reader.QueryRowContext(ctx, query).Scan(&value))
			if value == want {
				return
			}
			select {
			case <-ctx.Done():
				t.Fatalf("%s: %s, expected %s", query, value, want)
			case <-time.After(5 * time.Millisecond):
			}
		}
	}
	_, err = goNode.store.DB.Exec("INSERT INTO sessions(id,node_id,name) VALUES ('rolling-go','go-node','from-go'); INSERT INTO agent_credentials(key,value) VALUES ('rolling-go',json_object('rev',7,'fixture','synthetic-go'))")
	check(err)
	pack, _, err := goNode.options.Library.Store.Capture(registry.CaptureInput{
		ID: strings.Repeat("a", 32), Name: "Go Library", SourceNode: "go-node", Project: "/rolling/go",
		Manifest: []byte("name='rolling-go'\n"), Lock: []byte("lockfile_version=2\n"), CreatedAt: time.Unix(1_750_000_000, 0).UTC(),
	})
	check(err)
	check(goNode.store.SetMain(ctx, state.MainState{}, goNode.options.Home))
	recordOrigin(t, goNode, "origin.json", func(c state.Change) bool {
		key := string(c.PK)
		switch c.Table {
		case "sessions", "agent_credentials":
			return strings.Contains(key, "rolling-go")
		case "mesh_settings":
			return strings.Contains(key, "main_node") || strings.Contains(key, "main_epoch") || strings.Contains(key, "archive_node")
		case "registry_heads", "registry_names", "registry_objects":
			return true
		}
		return false
	})
	pull()
	browser("POST", "/api/library/replication/sync", `{"peer":"go-node"}`, 200)
	const stateQuery = `SELECT json_array(
		(SELECT name FROM sessions WHERE id='rolling-go'), (SELECT name FROM sessions WHERE id='rolling-rust'),
		(SELECT json_extract(value,'$.rev') FROM agent_credentials WHERE key='rolling-go'),
		(SELECT json_extract(value,'$.rev') FROM agent_credentials WHERE key='rolling-rust'),
		(SELECT json_extract(value,'$.fixture') FROM agent_credentials WHERE key='rolling-go'),
		(SELECT json_extract(value,'$.fixture') FROM agent_credentials WHERE key='rolling-rust'))`
	const want = `["from-go","from-rust",7,4,"synthetic-go","synthetic-rust"]`
	wait(stateQuery, want)
	wait("SELECT coalesce((SELECT value FROM mesh_settings WHERE key='main_node'),'')", "go-node")
	body, err := json.Marshal(map[string]string{"agentpack_id": strings.Repeat("b", 32), "name": "Rust Library", "directory": project})
	check(err)
	browser("POST", "/api/library/agentpacks", string(body), 200)
	var libraries []registry.Agentpack
	check(json.Unmarshal(browser("GET", "/api/library/agentpacks", "", 200), &libraries))
	if len(libraries) != 2 || libraries[0].ID != pack.ID || libraries[0].Name != "Go Library" || libraries[1].Name != "Rust Library" {
		t.Fatalf("Rust Library did not see both origins: %+v", libraries)
	}
	pull()
	copy, _, err := goNode.options.Library.Store.Get(libraries[1].ID)
	check(err)
	if copy.Name != "Rust Library" {
		t.Fatalf("Go Library did not see the Rust revision: %+v", copy)
	}
	var converged string
	check(goNode.store.Reader.QueryRowContext(ctx, stateQuery).Scan(&converged))
	if converged != want {
		t.Fatalf("Go state: %s, expected %s", converged, want)
	}
	recordGoParity(t, "state.json", json.RawMessage(converged))
	recordGoParity(t, "library.json", []string{pack.Name, copy.Name})

	missing := browser("GET", "/api/projects/artifacts?directory=%2Ffixture&node=go-node", "", 404)
	recordGoParity(t, "legacy-browser.json", []any{map[string]any{"status": 404, "body": string(missing)}})
	select {
	case exchange := <-legacy:
		recordGoParity(t, "legacy.json", []goPeerExchange{exchange})
	case <-ctx.Done():
		t.Fatal("older peer did not receive the browser request")
	}
	main := func(input string, args ...string) {
		t.Helper()
		command := exec.CommandContext(ctx, filepath.Join(rustNode.options.Home, "install", "ap-host"), append([]string{"gateway", "main"}, args...)...)
		command.Env = append(os.Environ(), "AGENTPACK_HOME="+rustNode.options.Home)
		command.Stdin = strings.NewReader(input)
		output, err := command.CombinedOutput()
		if err != nil || strings.Contains(string(output), "did not release") {
			t.Fatalf("main %v: %v: %s", args, err, output)
		}
	}
	main("switch\n", "set")
	roles, err := goNode.store.Main(ctx)
	check(err)
	if roles.MainNode != "go-node" || roles.Epoch != 1 || roles.ActsAsMain("go-node") {
		t.Fatalf("old Main should stop before observing the new epoch: %+v", roles)
	}
	select {
	case exchange := <-released:
		recordGoParity(t, "release.json", []goPeerExchange{exchange})
	case <-ctx.Done():
		t.Fatal("old Main did not receive the release")
	}
	pull()
	verifyMain := func(archive string) state.MainState {
		t.Helper()
		roles, err := goNode.store.Main(ctx)
		check(err)
		if roles.MainNode != "rust-node" || roles.Epoch != 2 || roles.ArchiveNode != archive {
			t.Fatalf("Go sees incorrect handover: %+v", roles)
		}
		return roles
	}
	paused := verifyMain("go-node")
	main("", "archive-ready", "--empty")
	pull()
	ready := verifyMain("rust-node")
	recordGoParity(t, "main.json", [][]any{{paused.MainNode, paused.Epoch, paused.ArchiveNode}, {ready.MainNode, ready.Epoch, ready.ArchiveNode}})
}
