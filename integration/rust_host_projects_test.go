package integration

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"os/exec"
	"os/user"
	"path/filepath"
	"reflect"
	"runtime"
	"strings"
	"testing"
	"time"

	"github.com/goccy/go-yaml"
	"github.com/olegpustovit/agentpack/internal/gateway"
	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/gateway/projectartifacts"
	"github.com/olegpustovit/agentpack/internal/harness/omp"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestRustProjectsGoParity(t *testing.T) {
	root, goHome, rustHome, host, db := projectParityHomes(t)
	ompExecutable := filepath.Join(root, "fixture-omp")
	if runtime.GOOS != "windows" {
		script := `#!/bin/sh
case "$*" in
  --version) echo omp/1.2.3 ;;
  "config list --json") echo '{"edit.fuzzyMatch":{"value":true},"ignored":{"value":false}}' ;;
  "models --json --kind all") echo '{"models":[{"id":"fixture/model"}]}' ;;
  "config set -- edit.fuzzyMatch false") test -n "$PI_CODING_AGENT_DIR" ;;
  *) printf 'Error: invalid OMP fixture arguments
' >&2; exit 1 ;;
esac
`
		if err := os.WriteFile(ompExecutable, []byte(script), 0700); err != nil {
			t.Fatal(err)
		}
	}
	t.Setenv("OMP_PATH", ompExecutable)
	git, err := exec.LookPath("git")
	if err != nil {
		t.Fatal(err)
	}
	project := filepath.Join(root, "checkout")
	if err := os.Mkdir(project, 0700); err != nil {
		t.Fatal(err)
	}
	for _, name := range []string{"a.txt", "b & c.txt", "ignored.txt"} {
		if err := os.WriteFile(filepath.Join(project, name), []byte("fixture"), 0600); err != nil {
			t.Fatal(err)
		}
	}
	for _, args := range [][]string{{"init", "-q"}, {"add", "--", "a.txt", "b & c.txt"}} {
		command := exec.CommandContext(t.Context(), git, args...)
		command.Dir = project
		if out, err := command.CombinedOutput(); err != nil {
			t.Fatalf("git %v: %v %s", args, err, out)
		}
	}
	seedProjectPackageSession(t, goHome, project)
	seedProjectPackageSession(t, rustHome, project)
	goURL, rustURL := startProjectParity(t, root, goHome, rustHome, host, db, gateway.GatewayOptions{
		AgentSettings: &omp.NetworkSettings{},
		Packages: func(_ context.Context, directory string) (network.ProjectContents, error) {
			lock, err := lockfile.LoadFromPath(filepath.Join(directory, "pack.lock"))
			if err != nil && !errors.Is(err, os.ErrNotExist) {
				return network.ProjectContents{}, err
			}
			packages := make([]network.ProjectPackage, 0, len(lock.Packages))
			for _, p := range lock.Packages {
				packages = append(packages, network.ProjectPackage{Module: p.Module, Commit: p.Commit, ContentHash: p.ContentHash, CacheKey: p.CacheKey, Kind: string(p.Kind), Name: p.Name, URL: p.URL, Direct: p.Direct})
			}
			return network.ProjectContents{Packages: packages}, nil
		},
	})
	client := &http.Client{Timeout: 5 * time.Second}
	t.Cleanup(client.CloseIdleConnections)
	check := func(method, path, body, account string, status int) projectParityResponse {
		t.Helper()
		want := projectParityRequest(t, client, goURL, method, path, body, account, "")
		got := projectParityRequest(t, client, rustURL, method, path, body, account, "")
		for _, value := range []any{want.body, got.body} {
			if decoded, ok := value.(map[string]any); ok {
				delete(decoded, "trace_id")
			}
		}
		if want.code != status || want.code != got.code || !reflect.DeepEqual(want.body, got.body) {
			t.Fatalf("%s %s expected %d; Go %+v, Rust %+v", method, path, status, want, got)
		}
		return got
	}
	path := "/api/projects/files?directory=" + url.QueryEscape(project)
	files := check("GET", path, "", "member", 200)
	if !reflect.DeepEqual(files.body, map[string]any{"files": []any{"a.txt", "b & c.txt"}, "truncated": false}) {
		t.Fatalf("tracked paths: %+v", files.body)
	}
	if files.etag == "" {
		t.Fatal("project files response missing ETag")
	}
	if res := projectParityRequest(t, client, rustURL, "GET", path, "", "member", files.etag); res.code != 304 {
		t.Fatalf("project files conditional read: %+v", res)
	}
	check("GET", "/api/projects/files?directory=relative", "", "owner", 400)
	check("GET", "/api/projects/files?directory="+url.QueryEscape(filepath.Join(root, "absent")), "", "owner", 400)
	check("GET", "/api/projects/files?directory="+url.QueryEscape(root), "", "owner", 200)
	check("GET", "/api/packages?directory="+url.QueryEscape(root), "", "owner", 400)
	packageRoute := "/api/packages?directory=" + url.QueryEscape(project)
	check("GET", packageRoute, "", "owner", 200)
	if os.Getenv("AGENTPACK_RUST_PM") != "" {
		const lock = `lockfile_version = 2

[[packages]]
module = "github.com/fixture/project"
commit = "0123456789abcdef0123456789abcdef01234567"
kind = "plugin"
cache_key = "fixture-project"
direct = true
`
		lockPath := filepath.Join(project, "pack.lock")
		if err := os.WriteFile(lockPath, []byte(lock), 0600); err != nil {
			t.Fatal(err)
		}
		packages := check("GET", packageRoute, "", "owner", 200)
		if modules := packages.body.([]any); len(modules) != 1 || modules[0].(map[string]any)["module"] != "github.com/fixture/project" {
			t.Fatalf("project packages: %+v", packages.body)
		}
		if err := os.Remove(lockPath); err != nil {
			t.Fatal(err)
		}
	}
	models := check("GET", "/api/omp/models", "", "owner", 200)
	settings := check("GET", "/api/omp/settings", "", "owner", 200)
	if runtime.GOOS != "windows" {
		if !reflect.DeepEqual(models.body, map[string]any{"models": []any{map[string]any{"id": "fixture/model"}}}) {
			t.Fatalf("OMP models: %+v", models.body)
		}
		got := settings.body.(map[string]any)
		if got["version"] != "1.2.3" || !reflect.DeepEqual(got["values"], map[string]any{"edit.fuzzyMatch": true}) {
			t.Fatalf("OMP settings: %+v", got)
		}
	}
	check("PUT", "/api/omp/settings/edit.fuzzyMatch", "{\"value\":false}", "member", 403)
	check("PUT", "/api/omp/settings/edit.fuzzyMatch", "{\"value\":\"no\"}", "owner", 400)
	check("PUT", "/api/omp/settings/edit.fuzzyMatch", "{\"value\":false}", "owner", 200)
	check("PUT", "/api/omp/settings/modelRoles.default", "{\"value\":\"fixture/model\"}", "owner", 200)
	check("GET", "/api/omp/settings", "", "owner", 200)
	want := map[string]any{"edit": map[string]any{"fuzzyMatch": false}, "modelRoles": map[string]any{"default": "fixture/model"}}
	for _, home := range []string{goHome, rustHome} {
		data, err := os.ReadFile(filepath.Join(home, "omp", "settings.yml"))
		if err != nil {
			t.Fatal(err)
		}
		var overlay map[string]any
		if err := yaml.Unmarshal(data, &overlay); err != nil || !reflect.DeepEqual(overlay, want) {
			t.Fatalf("invalid OMP overlay in %s: %v %+v", home, err, overlay)
		}
	}
	check("DELETE", "/api/omp/settings/modelRoles", "", "owner", 200)
	check("DELETE", "/api/omp/settings/edit.fuzzyMatch", "", "owner", 200)
	for _, home := range []string{goHome, rustHome} {
		if _, err := os.Stat(filepath.Join(home, "omp", "settings.yml")); !os.IsNotExist(err) {
			t.Fatalf("reset removed overlay in %s: %v", home, err)
		}
	}
	appBody := func(fields map[string]any) string {
		fields["directory"] = project
		data, err := json.Marshal(fields)
		if err != nil {
			t.Fatal(err)
		}
		return string(data)
	}
	const apps = "/api/projects/apps"
	query := "?directory=" + url.QueryEscape(project)
	check("GET", apps+query, "", "member", 404)
	check("GET", apps+query, "", "owner", 200)
	check("PUT", apps+"/demo", appBody(map[string]any{"app": map[string]any{"run": "echo demo", "cwd": "../outside"}}), "owner", 409)
	check("PUT", apps+"/demo", appBody(map[string]any{"app": map[string]any{"run": "echo demo"}}), "owner", 200)
	check("PUT", "/api/projects/app-env/PROJECT_FLAG", appBody(map[string]any{"entry": map[string]any{"value": "plain"}}), "owner", 200)
	check("PUT", "/api/projects/app-env/OPTIONAL", appBody(map[string]any{"entry": map[string]any{"secret": true, "optional": true}}), "owner", 200)
	check("GET", apps+query, "", "owner", 200)
	check("GET", apps+"/demo/instance"+query, "", "owner", 200)
	check("POST", apps+"/demo/stop", appBody(map[string]any{}), "owner", 200)
	check("PUT", apps+"/demo", appBody(map[string]any{"app": nil}), "owner", 200)
	check("PUT", "/api/projects/app-env/PROJECT_FLAG", appBody(map[string]any{"entry": nil}), "owner", 200)
	check("GET", apps+query, "", "owner", 200)
	manifest := filepath.Join(project, "agentpack.toml")
	const authored = "# Authored settings\n[dependencies]\n"
	define := appBody(map[string]any{"app": map[string]any{"run": "echo repo", "url_path": "/health"}})
	plain := appBody(map[string]any{"entry": map[string]any{"value": "from-repo"}})
	views := make([]any, 0, 2)
	for _, base := range []string{goURL, rustURL} {
		if err := os.WriteFile(manifest, []byte(authored), 0600); err != nil {
			t.Fatal(err)
		}
		for route, body := range map[string]string{apps + "/repo": define, "/api/projects/app-env/PROJECT_FLAG": plain} {
			if res := projectParityRequest(t, client, base, "PUT", route, body, "owner", ""); res.code != 200 {
				t.Fatalf("app manifest edit %s: %+v", route, res)
			}
		}
		view := projectParityRequest(t, client, base, "GET", apps+query, "", "owner", "")
		if view.code != 200 || view.body.(map[string]any)["source"] != "repo" {
			t.Fatalf("app manifest view: %+v", view)
		}
		views = append(views, view.body)
	}
	data, err := os.ReadFile(manifest)
	if err != nil || !bytes.Contains(data, []byte(authored)) || !reflect.DeepEqual(views[0], views[1]) {
		t.Fatalf("repo manifest parity or preservation: %v, views %+v, manifest %q", err, views, data)
	}
	if runtime.GOOS != "windows" {
		request := func(method, path, body string) projectParityResponse {
			return projectParityRequest(t, client, rustURL, method, apps+path, body, "owner", "")
		}
		defined := request("PUT", "/run", appBody(map[string]any{"app": map[string]any{"run": "printf 'worker starting\\n'; sleep 60"}}))
		if defined.code != 200 {
			t.Fatalf("define worker fixture: %+v", defined)
		}
		started := request("POST", "/run/start", appBody(map[string]any{"request_id": "same-request"}))
		if started.code != 202 {
			t.Fatalf("start worker fixture: %+v", started)
		}
		active := true
		defer func() {
			if active {
				request("POST", "/run/stop", appBody(map[string]any{}))
			}
		}()
		replayed := request("POST", "/run/start", appBody(map[string]any{"request_id": "same-request"}))
		if replayed.code != 202 || replayed.body.(map[string]any)["run_id"] != started.body.(map[string]any)["run_id"] {
			t.Fatalf("app start replay changed the run: %+v, %+v", started, replayed)
		}
		stopped := request("POST", "/run/stop", appBody(map[string]any{}))
		if stopped.code != 200 || stopped.body.(map[string]any)["state"] != "stopped" {
			t.Fatalf("stop worker fixture: %+v", stopped)
		}
		active = false
		logs := request("GET", "/run/logs"+query, "")
		if logs.code != 200 || !strings.Contains(logs.body.(map[string]any)["text"].(string), "Starting on port") {
			t.Fatalf("completed worker logs: %+v", logs)
		}
	}
}

func TestRustLibraryGoParity(t *testing.T) {
	root, goHome, rustHome, host, db := projectParityHomes(t)
	library, err := registry.New(goHome)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = library.Close() })
	goURL, rustURL := startProjectParity(t, root, goHome, rustHome, host, db, gateway.GatewayOptions{Library: projectartifacts.LibraryOptions{Store: library}})
	client := &http.Client{Timeout: 5 * time.Second}
	t.Cleanup(client.CloseIdleConnections)
	const path = "/api/library/drafts"
	conformance := func(base string) map[string]any {
		t.Helper()
		call := func(method, path, body string, status int) any {
			t.Helper()
			result := projectParityRequest(t, client, base, method, path, body, "owner", "")
			if result.code != status {
				t.Fatalf("%s %s: %+v", method, path, result)
			}
			return result.body
		}
		call("GET", path, "", 200)
		call("POST", path, "{}", 400)
		call("POST", path, "{\"unknown\":true}", 400)
		body, err := json.Marshal(registry.DraftInput{Item: "example", Node: "local", Directory: root, Reason: "fixture", FolderIdentity: "abc"})
		if err != nil {
			t.Fatal(err)
		}
		created := call("POST", path, string(body), 200).(map[string]any)
		id, _ := created["id"].(string)
		if len(id) != 32 || created["created_at"] == "" {
			t.Fatalf("invalid draft identity: %+v", created)
		}
		listed := call("GET", path, "", 200)
		if !reflect.DeepEqual(listed, []any{created}) {
			t.Fatalf("draft round trip: %+v, want %+v", listed, created)
		}
		call("DELETE", path+"/"+id, "", 200)
		call("DELETE", path+"/"+id, "", 404)
		if remaining := call("GET", path, "", 200); !reflect.DeepEqual(remaining, []any{}) {
			t.Fatalf("draft remained: %+v", remaining)
		}
		delete(created, "id")
		delete(created, "created_at")
		return created
	}
	if goDraft, rustDraft := conformance(goURL), conformance(rustURL); !reflect.DeepEqual(goDraft, rustDraft) {
		t.Fatalf("Go draft %+v, Rust draft %+v", goDraft, rustDraft)
	}
}

func startProjectParity(t *testing.T, root, goHome, rustHome, host, db string, options gateway.GatewayOptions) (string, string) {
	t.Helper()
	socket, only := mesh.Tailscale.Socket, mesh.Tailscale.UseSocketOnly
	mesh.Tailscale.Socket, mesh.Tailscale.UseSocketOnly = filepath.Join(root, "offline.sock"), true
	t.Cleanup(func() { mesh.Tailscale.Socket, mesh.Tailscale.UseSocketOnly = socket, only })
	ctx, cancel := context.WithCancel(t.Context())
	done := make(chan error, 1)
	options.Home, options.Address, options.Version = goHome, "127.0.0.1:0", "fixture"
	go func() { done <- gateway.ServeGateway(ctx, options) }()
	t.Cleanup(func() {
		cancel()
		select {
		case err := <-done:
			if err != nil {
				t.Error(err)
			}
		case <-time.After(5 * time.Second):
			t.Error("Go gateway did not stop")
		}
	})
	if err := gateway.WaitForGateway(ctx, goHome); err != nil {
		t.Fatal(err)
	}
	goURL, err := gateway.GatewayURL(goHome)
	if err != nil {
		t.Fatal(err)
	}
	binary := installBrowserParity(t, root, host, db)
	if pm := os.Getenv("AGENTPACK_RUST_PM"); pm != "" {
		installProjectParityLibrary(t, root, "pm", pm)
	}
	rustURL := startRustBrowser(t, binary, rustHome)
	return goURL, rustURL
}

func seedProjectPackageSession(t *testing.T, home, directory string) {
	t.Helper()
	folderID, err := network.FolderIdentity(directory)
	if err != nil {
		t.Fatal(err)
	}
	store, err := state.Open(home)
	if err != nil {
		t.Fatal(err)
	}
	defer store.Close()
	info := session.SessionInfo{ID: "session-project-fixture", Directory: directory, FolderID: folderID, Harness: "codex", Mode: "default", Transport: "acp", NodeID: "projects-node", LastUsed: time.Now(), StartedAt: time.Now()}
	if err := session.UpsertSession(t.Context(), store.DB, info); err != nil {
		t.Fatal(err)
	}
}

func installProjectParityLibrary(t *testing.T, root, name, library string) {
	t.Helper()
	const version = "1.2.3"
	path := filepath.Join(root, "agentpack-libs", name, version, rustParityLibraryName(name))
	if err := os.MkdirAll(filepath.Dir(path), 0700); err != nil {
		t.Fatal(err)
	}
	digest := sha256.Sum256(copyParityFile(t, library, path, 0700))
	manifestPath := filepath.Join(root, "release-manifest.json")
	data, err := os.ReadFile(manifestPath)
	if err != nil {
		t.Fatal(err)
	}
	var manifest struct {
		ABI       int              `json:"abi_major"`
		Libraries []map[string]any `json:"libraries"`
	}
	if err := json.Unmarshal(data, &manifest); err != nil {
		t.Fatal(err)
	}
	manifest.Libraries = append(manifest.Libraries, map[string]any{"name": name, "version": version, "sha256": map[string]string{runtime.GOOS + "/" + runtime.GOARCH: fmt.Sprintf("%x", digest)}})
	data, err = json.Marshal(manifest)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(manifestPath, data, 0600); err != nil {
		t.Fatal(err)
	}
}

func projectParityHomes(t *testing.T) (root, goHome, rustHome, host, db string) {
	t.Helper()
	host = rustHost(t)
	db = os.Getenv("AGENTPACK_RUST_DB")
	if db == "" {
		t.Skip("set AGENTPACK_RUST_DB to the real DB dylib")
	}
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	var err error
	root, err = filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	login, err := user.Current()
	if err != nil {
		t.Fatal(err)
	}
	loginHome, err := filepath.EvalSymlinks(login.HomeDir)
	if err != nil {
		t.Fatal(err)
	}
	assertFixtureHome := func(key, path string) {
		t.Helper()
		resolved, err := filepath.EvalSymlinks(path)
		if err != nil {
			t.Fatalf("resolve isolated %s: %v", key, err)
		}
		relative, err := filepath.Rel(root, resolved)
		if err != nil || !filepath.IsLocal(relative) || relative == "." || strings.EqualFold(resolved, loginHome) {
			t.Fatalf("%s must resolve to a directory in the project parity fixture", key)
		}
	}
	for _, key := range []string{
		"HOME", "USERPROFILE", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME", "XDG_RUNTIME_DIR",
		"APPDATA", "LOCALAPPDATA", "CODEX_HOME", "CLAUDE_CONFIG_DIR", "CLAUDE_SECURESTORAGE_CONFIG_DIR",
		"CURSOR_CONFIG_DIR", "CURSOR_DATA_DIR", "GROK_HOME", "OPENCODE_CONFIG_DIR", "OPENCODE_DATA_DIR", "PI_CODING_AGENT_DIR",
		"ANTIGRAVITY_HOME", "GEMINI_CLI_HOME", "OMP_HOME", "AGENTPACK_HOME",
	} {
		path := filepath.Join(root, key)
		if err := os.Mkdir(path, 0700); err != nil {
			t.Fatal(err)
		}
		t.Setenv(key, path)
		assertFixtureHome(key, os.Getenv(key))
	}
	for _, key := range []string{"CLAUDE_CODE_EXECUTABLE", "CLAUDE_CODE_PATH", "CURSOR_AGENT_PATH", "CODEX_PATH", "OPENCODE_PATH", "GROK_PATH", "AGY_PATH", "OMP_PATH"} {
		t.Setenv(key, filepath.Join(root, "missing-agent"))
	}
	t.Setenv("PI_CONFIG_DIR", ".omp")
	t.Setenv("PI_CONFIG_FILES", "")
	t.Setenv("OMP_PROFILE", "")
	goHome, rustHome = gatewayParityHomes(t, root, "projects-node")
	t.Setenv("AGENTPACK_HOME", goHome)
	assertFixtureHome("Go AGENTPACK_HOME", os.Getenv("AGENTPACK_HOME"))
	assertFixtureHome("Rust AGENTPACK_HOME", rustHome)
	return
}

type projectParityResponse struct {
	code int
	body any
	etag string
}

func projectParityRequest(t *testing.T, client *http.Client, base, method, path, body, account, etag string) projectParityResponse {
	t.Helper()
	req, err := http.NewRequestWithContext(t.Context(), method, base+path, strings.NewReader(body))
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set("Origin", base)
	req.Header.Set("If-None-Match", etag)
	req.AddCookie(&http.Cookie{Name: "agentpack_session", Value: account})
	resp, err := client.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer resp.Body.Close()
	data, err := io.ReadAll(resp.Body)
	if err != nil {
		t.Fatal(err)
	}
	result := projectParityResponse{code: resp.StatusCode, body: string(data), etag: resp.Header.Get("ETag")}
	if bytes.Contains([]byte(resp.Header.Get("Content-Type")), []byte("application/json")) {
		if err := json.Unmarshal(data, &result.body); err != nil {
			t.Fatalf("decode %s: %v %q", path, err, data)
		}
	}
	return result
}
