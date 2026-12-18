package integration

import (
	"encoding/json"
	"net/http"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/cache/indexdb"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestRustProjectContentsGoParity(t *testing.T) {
	root, goHome, rustHome, host, db := projectParityHomes(t)
	pm := os.Getenv("AGENTPACK_RUST_PM")
	if pm == "" {
		t.Skip("requires pinned PM")
	}
	t.Setenv("AGENTPACK_IMPL_PM", "go")
	rust := installBrowserParity(t, root, host, db)
	installProjectParityLibrary(t, root, "pm", pm)
	recorder := newProjectCutoverRecorder(t, root)
	checkout := filepath.Join(root, "contents")
	if err := os.Mkdir(checkout, 0700); err != nil {
		t.Fatal(err)
	}
	const module = "github.com/fixture/skill"
	manifest := "[dependencies]\n[modes.focus]\nbase = 'none'\nenable = ['package-path:" + module + ":SKILL.md', 'mcp:local']\n" +
		"[mcp.servers.local]\ncommand = 'tool-fixture'\nargs = ['--fixture']\ncwd = './fixture'\n[mcp.servers.local.env]\nTOKEN = 'hidden-fixture'\n" +
		"[mcp.servers.remote]\nurl = 'https://example.test/mcp'\ntype = 'sse'\n" +
		"[mcp.servers.private]\nurl = 'https://example.test/mcp?token=hidden-fixture'\n[mcp.enabled]\nremote = false\n"
	lock := "lockfile_version = 2\n[[packages]]\nmodule = '" + module + "'\ncommit = '0123456789abcdef0123456789abcdef01234567'\nkind = 'skill'\ncache_key = 'fixture-cache'\nname = 'fixture'\ndirect = true\n"
	files := map[string]string{"agentpack.toml": manifest, "pack.lock": lock}
	recordGoParity(t, "files.json", []map[string]string{files})
	for name, data := range files {
		if err := os.WriteFile(filepath.Join(checkout, name), []byte(data), 0600); err != nil {
			t.Fatal(err)
		}
	}
	git := func(args ...string) {
		t.Helper()
		command := exec.CommandContext(t.Context(), "git", append([]string{"-C", checkout}, args...)...)
		if out, err := command.CombinedOutput(); err != nil {
			t.Fatalf("git %v: %v: %s", args, err, out)
		}
	}
	git("init", "-q")
	git("remote", "add", "origin", "https://github.com/prior-owner/prior-repo.git")
	git("add", "--", "agentpack.toml", "pack.lock")
	git("-c", "user.name=Fixture", "-c", "user.email=test@example.test", "commit", "-qm", "fixture")
	linked := filepath.Join(root, "linked-contents")
	git("worktree", "add", "-q", "-b", "fixture-branch", linked)
	now := time.Now()
	seedProjectPackageSession(t, goHome, checkout, now)
	seedProjectPackageSession(t, rustHome, checkout, now)
	for _, home := range []string{goHome, rustHome} {
		t.Setenv("AGENTPACK_HOME", home)
		index, err := indexdb.Open(false)
		if err != nil {
			t.Fatal(err)
		}
		if _, err := index.Exec("INSERT INTO github_metadata(bucket,key,body) VALUES(?,?,?)", []byte("github_repo_name"), []byte("prior-owner\x00prior-repo"), []byte("{\"name\":\"current-owner/current-repo\",\"checked_at_unix\":2000000000}")); err != nil {
			t.Fatal(err)
		}
		if home == goHome && recorder != nil {
			recordGoParity(t, "index.json", goParitySeedRows(t, index, "github_metadata", "bucket,key,body"))
		}
		if err := index.Close(); err != nil {
			t.Fatal(err)
		}
		store, err := state.Open(home)
		if err != nil {
			t.Fatal(err)
		}
		if _, err := store.DB.Exec("UPDATE sessions SET project_key='github.com/prior-owner/prior-repo',project_origin='github.com/prior-owner/prior-repo' WHERE directory=?", checkout); err != nil {
			t.Fatal(err)
		}
		store.Close()
	}
	t.Setenv("AGENTPACK_HOME", goHome)
	socket := filepath.Join(root, "offline.sock")
	goURL := startProjectCommandGateway(t, CompiledGoCLI(t), goHome, socket)
	rustURL := startProjectCommandGateway(t, rust, rustHome, socket)
	for _, home := range []string{goHome, rustHome} {
		store, err := state.Open(home)
		if err != nil {
			t.Fatal(err)
		}
		var key, origin string
		deadline := time.Now().Add(2 * time.Second)
		for {
			err = store.Reader.QueryRow("SELECT project_key,project_origin FROM sessions WHERE directory=?", checkout).Scan(&key, &origin)
			if err == nil && key == "github.com/current-owner/current-repo" && origin == key {
				break
			}
			if time.Now().After(deadline) {
				t.Fatalf("cached origin was not reconciled for %s: %q, %q, %v", home, key, origin, err)
			}
			time.Sleep(10 * time.Millisecond)
		}
		store.Close()
		if home == goHome {
			recordGoParity(t, "reconciled.json", []string{key, origin})
		}
	}
	client := &http.Client{Timeout: 4 * time.Second}
	t.Cleanup(client.CloseIdleConnections)
	query := "?directory=" + url.QueryEscape(checkout)
	normalize := func(base string) map[string]any {
		t.Helper()
		result := projectParityRequest(t, client, base, "GET", "/api/projects"+query, "", "owner", "")
		if result.code != 200 {
			t.Fatalf("project contents: %+v", result)
		}
		if base == goURL {
			recorder.observe(t, "GET", "/api/projects"+query, "", result, nil, "0.packages", "0.modes", "0.mcp")
		}
		row := result.body.([]any)[0].(map[string]any)
		return map[string]any{"packages": row["packages"], "modes": row["modes"], "mcp": row["mcp"]}
	}
	want, got := normalize(goURL), normalize(rustURL)
	if !reflect.DeepEqual(want, got) {
		t.Fatalf("project contents differ\nGo: %+v\nRust: %+v", want, got)
	}
	if len(got["modes"].([]any)) != 2 || len(got["mcp"].([]any)) != 3 {
		t.Fatalf("incomplete project view: %+v", got)
	}
	encoded, err := json.Marshal(got)
	if err != nil || strings.Contains(string(encoded), "hidden-fixture") || strings.Contains(string(encoded), "tool-fixture") {
		t.Fatal("project summary leaked connection fields")
	}
	linkedQuery := "?directory=" + url.QueryEscape(linked)
	for _, path := range []string{"/api/packages" + linkedQuery, "/api/projects/mcp-command" + linkedQuery + "&name=local"} {
		want := projectParityRequest(t, client, goURL, "GET", path, "", "owner", "")
		got := projectParityRequest(t, client, rustURL, "GET", path, "", "owner", "")
		recorder.observe(t, "GET", path, "", want, nil, "")
		if want.code != 200 || got.code != 200 || !reflect.DeepEqual(want.body, got.body) {
			t.Fatalf("%s: Go %+v, Rust %+v", path, want, got)
		}
	}
}
