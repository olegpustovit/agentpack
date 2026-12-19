package integration

import (
	"bufio"
	"bytes"
	"context"
	"crypto/sha256"
	"crypto/tls"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"os/exec"
	"os/user"
	"path/filepath"
	"reflect"
	"runtime"
	"strconv"
	"strings"
	"sync"
	"testing"
	"time"

	gitclient "github.com/go-git/go-git/v5/plumbing/transport/client"
	githttp "github.com/go-git/go-git/v5/plumbing/transport/http"
	"github.com/goccy/go-yaml"
	mcpsdk "github.com/modelcontextprotocol/go-sdk/mcp"
	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/cache/indexdb"
	"github.com/olegpustovit/agentpack/internal/environment"
	"github.com/olegpustovit/agentpack/internal/gateway"
	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/gateway/projectartifacts"
	"github.com/olegpustovit/agentpack/internal/harness/omp"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/staging"
	"github.com/olegpustovit/agentpack/internal/state"
	packSync "github.com/olegpustovit/agentpack/internal/sync"
	"github.com/pelletier/go-toml/v2"
)

func TestRustEnvironmentBindingGoParity(t *testing.T) {
	if runtime.GOOS != "darwin" {
		t.Skip("requires macOS protected directory classification")
	}
	root, goHome, rustHome, host, db := projectParityHomes(t)
	workspace := filepath.Join(root, "bound-checkout")
	definition := filepath.Join(os.Getenv("HOME"), "Library", "Mobile Documents", "definition")
	for _, dir := range []string{workspace, definition} {
		if err := os.MkdirAll(dir, 0700); err != nil {
			t.Fatal(err)
		}
	}
	for _, home := range []string{goHome, rustHome} {
		t.Setenv("AGENTPACK_HOME", home)
		if err := environment.SaveBinding(environment.Binding{
			Environment: "protected", DefinitionRoot: definition, WorkspaceRoot: workspace,
		}); err != nil {
			t.Fatal(err)
		}
		seedProjectPackageSession(t, home, workspace, time.Now())
	}
	t.Setenv("AGENTPACK_HOME", goHome)
	goURL, rustURL := startProjectParity(t, root, goHome, rustHome, host, db, gateway.GatewayOptions{})
	client := &http.Client{Timeout: 5 * time.Second}
	t.Cleanup(client.CloseIdleConnections)
	parity := newProjectCutoverRecorder(t, root)
	for _, base := range []string{goURL, rustURL} {
		response := projectParityRequest(t, client, base, "GET", "/api/projects", "", "owner", "")
		rows, ok := response.body.([]any)
		if response.code != 200 || !ok || len(rows) != 1 {
			t.Fatalf("%s bound project: %+v", base, response)
		}
		row, ok := rows[0].(map[string]any)
		if !ok || row["directory"] != workspace || row["available"] != true || row["details_deferred"] != true {
			t.Fatalf("%s inspected a protected definition during background discovery: %+v", base, response)
		}
		if base == goURL {
			parity.observe(t, "GET", "/api/projects", "", response, nil, "0.directory", "0.available", "0.details_deferred")
		}
	}
}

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
	for _, args := range [][]string{{"init", "-q"}, {"add", "--", "a.txt", "b & c.txt"}, {"remote", "add", "origin", "https://github.com/Test/Fixture.git"}} {
		command := exec.CommandContext(t.Context(), git, args...)
		command.Dir = project
		if out, err := command.CombinedOutput(); err != nil {
			t.Fatalf("git %v: %v %s", args, err, out)
		}
	}
	parity := newProjectReadRecorder(t, root)
	parity.path(t, project, "$PROJECT")
	if parity != nil {
		recordGoParity(t, "tracked-input.json", []string{"fixture"})
		executable, err := os.ReadFile(ompExecutable)
		if err == nil {
			recordGoParity(t, "omp-adapter.json", []string{string(executable)})
		}
	}
	launched := time.Now()
	seedProjectPackageSession(t, goHome, project, launched)
	seedProjectPackageSession(t, rustHome, project, launched)
	library, err := registry.New(goHome)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = library.Close() })
	goURL, rustURL := startProjectParity(t, root, goHome, rustHome, host, db, gateway.GatewayOptions{
		Library:       projectartifacts.LibraryOptions{Store: library},
		AgentSettings: &omp.NetworkSettings{},
		Install:       projectParityInstall(goHome),
		SaveProject: func(ctx context.Context, input gateway.ProjectSettingsInput) error {
			service := packSync.Service{WorkspaceRoot: input.Directory}
			_, err := projectartifacts.EditLocalProjectPack(ctx, goHome, input.Directory, input.Directory, len(input.Add)+len(input.Servers) > 0, func(ctx context.Context, definition string) error {
				if input.RemoveModule != "" {
					project, err := manifest.Load(definition)
					if err != nil {
						return err
					}
					if project == nil {
						return gateway.ErrPackageNotDirect
					}
					if _, ok := project.Dependencies[input.RemoveModule]; !ok {
						return gateway.ErrPackageNotDirect
					}
					_, err = service.Remove(ctx, definition, input.RemoveModule)
					return err
				}
				for _, spec := range input.Add {
					if _, err := service.AddAll(ctx, definition, spec); err != nil {
						return err
					}
				}
				if len(input.RenameMCP) > 0 {
					if err := manifest.RenameMCPServers(definition, input.RenameMCP); err != nil {
						return err
					}
				}
				for _, name := range input.RemoveMCP {
					if _, err := manifest.RemoveMCPServer(definition, name); err != nil {
						return err
					}
				}
				for _, entry := range input.Servers {
					if err := manifest.AddMCPServer(definition, entry.Name, mcp.Server{Command: &entry.Command, Args: entry.Args, Cwd: entry.Cwd}); err != nil {
						return err
					}
				}
				if len(input.Servers)+len(input.RemoveMCP)+len(input.RenameMCP) > 0 {
					if err := service.RefreshMCPRecords(ctx, definition, len(input.Servers) > 0, false, input.RenameMCP); err != nil {
						return err
					}
				}
				if len(input.MCPEnabled) > 0 {
					if err := manifest.SetMCPEnabled(definition, input.MCPEnabled); err != nil {
						return err
					}
				}
				if len(input.PluginLogins) > 0 {
					lock, err := lockfile.Load(definition)
					if err != nil && !errors.Is(err, os.ErrNotExist) {
						return err
					}
					project, err := manifest.Load(definition)
					if err != nil {
						return err
					}
					plan, err := staging.CollectMCPPlan(input.Directory, lock, project, nil)
					if err != nil {
						return err
					}
					for name, login := range input.PluginLogins {
						if !login.Matches(plan.Entries[name]) {
							return gateway.ErrProjectPluginServerChanged
						}
					}
					path, err := paths.ProjectMCPPluginLoginsPath(definition)
					if err != nil {
						return err
					}
					if err := mcp.SaveProjectPluginLogins(path, input.PluginLogins); err != nil {
						return err
					}
				}
				for url, id := range input.Logins {
					path, err := paths.ProjectMCPLoginsPath(definition)
					if err != nil {
						return err
					}
					if err := mcp.SaveProjectLogin(path, url, id); err != nil {
						return err
					}
				}
				return nil
			})
			return err
		},
		ReadProjectMCP: func(directory, name string) (mcp.ServerInput, error) {
			definition, err := manifest.Load(directory)
			if err != nil {
				return mcp.ServerInput{}, err
			}
			if definition != nil {
				if spec, ok := definition.MCP.Servers[name]; ok && spec.Command != nil && spec.URL == nil {
					return mcp.ServerInput{Name: name, Command: *spec.Command, Args: spec.Args, Cwd: spec.Cwd}, nil
				}
			}
			return mcp.ServerInput{}, os.ErrNotExist
		},
		Packages: projectParityContents,
	})
	client := &http.Client{Timeout: 5 * time.Second}
	t.Cleanup(client.CloseIdleConnections)
	check := func(t *testing.T, method, path, body, account string, status int) projectParityResponse {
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
		parity.observe(t, method, path, body, account, want, false)
		return got
	}
	t.Run("project reads", func(t *testing.T) {
		check(t, "GET", "/api/projects?directory=relative", "", "owner", 400)
		check(t, "GET", "/api/projects", "", "owner", 200)
		check(t, "GET", "/api/projects?directory="+url.QueryEscape(project), "", "owner", 200)
	})
	t.Run("tracked_files", func(t *testing.T) {
		path := "/api/projects/files?directory=" + url.QueryEscape(project)
		files := check(t, "GET", path, "", "member", 200)
		if !reflect.DeepEqual(files.body, map[string]any{"files": []any{"a.txt", "b & c.txt"}, "truncated": false}) {
			t.Fatalf("tracked paths: %+v", files.body)
		}
		if files.etag == "" {
			t.Fatal("project files response missing ETag")
		}
		for _, base := range []string{goURL, rustURL} {
			res := projectParityRequest(t, client, base, "GET", path, "", "member", files.etag)
			if res.code != 304 {
				t.Fatalf("project files conditional read: %+v", res)
			}
			if base == goURL {
				parity.observe(t, "GET", path, "", "member", res, true)
			}
		}
		check(t, "GET", "/api/projects/files?directory=relative", "", "owner", 400)
		check(t, "GET", "/api/projects/files?directory="+url.QueryEscape(filepath.Join(root, "absent")), "", "owner", 400)
		check(t, "GET", "/api/projects/files?directory="+url.QueryEscape(root), "", "owner", 200)
		large := t.TempDir()
		command := exec.CommandContext(t.Context(), git, "init", "-q", large)
		if output, err := command.CombinedOutput(); err != nil {
			t.Fatalf("git init: %v: %s", err, output)
		}
		command = exec.CommandContext(t.Context(), git, "-C", large, "hash-object", "-w", "--stdin")
		command.Stdin = strings.NewReader("fixture")
		hash, err := command.Output()
		if err != nil {
			t.Fatal(err)
		}
		var index strings.Builder
		// Short paths hit the count cap before the byte cap.
		for i := range 2001 {
			fmt.Fprintf(&index, "100644 %s\t%04d-%s\n", strings.TrimSpace(string(hash)), i, strings.Repeat("x", 245))
		}
		command = exec.CommandContext(t.Context(), git, "-C", large, "update-index", "--index-info")
		command.Stdin = strings.NewReader(index.String())
		if output, err := command.CombinedOutput(); err != nil {
			t.Fatalf("update fixture index: %v: %s", err, output)
		}
		largeRoute := "/api/projects/files?directory=" + url.QueryEscape(large)
		reply := check(t, "GET", largeRoute, "", "owner", 200).body.(map[string]any)
		if reply["truncated"] != true || len(reply["files"].([]any)) != 2000 {
			t.Fatal("tracked file count cap differs")
		}
		// Deeper paths hit the byte cap first.
		command = exec.CommandContext(t.Context(), git, "-C", large, "read-tree", "--empty")
		if output, err := command.CombinedOutput(); err != nil {
			t.Fatalf("clear fixture index: %v: %s", err, output)
		}
		index.Reset()
		for i := range 1800 {
			fmt.Fprintf(&index, "100644 %s\tdeep/%04d-%s/%s\n", strings.TrimSpace(string(hash)), i, strings.Repeat("x", 245), strings.Repeat("y", 245))
		}
		command = exec.CommandContext(t.Context(), git, "-C", large, "update-index", "--index-info")
		command.Stdin = strings.NewReader(index.String())
		if output, err := command.CombinedOutput(); err != nil {
			t.Fatalf("update fixture index: %v: %s", err, output)
		}
		reply = check(t, "GET", largeRoute, "", "owner", 200).body.(map[string]any)
		if reply["truncated"] != true || len(reply["files"].([]any)) >= 2000 {
			t.Fatal("tracked file byte cap differs")
		}
	})
	t.Run("project_packages", func(t *testing.T) {
		check(t, "GET", "/api/packages?directory="+url.QueryEscape(root), "", "owner", 400)
		packageRoute := "/api/packages?directory=" + url.QueryEscape(project)
		check(t, "GET", packageRoute, "", "owner", 200)
		if os.Getenv("AGENTPACK_RUST_PM") != "" {
			const lock = `lockfile_version = 2

[[packages]]
module = "github.com/fixture/project"
commit = "0123456789abcdef0123456789abcdef01234567"
kind = "plugin"
cache_key = "fixture-project"
direct = true
`
			recordGoParity(t, "lock.json", []string{lock})
			lockPath := filepath.Join(project, "pack.lock")
			if err := os.WriteFile(lockPath, []byte(lock), 0600); err != nil {
				t.Fatal(err)
			}
			packages := check(t, "GET", packageRoute, "", "owner", 200)
			if modules := packages.body.([]any); len(modules) != 1 || modules[0].(map[string]any)["module"] != "github.com/fixture/project" {
				t.Fatalf("project packages: %+v", packages.body)
			}
			if err := os.Remove(lockPath); err != nil {
				t.Fatal(err)
			}
		}
	})
	t.Run("OMP overlay", func(t *testing.T) {
		for _, home := range []string{goHome, rustHome} {
			path := filepath.Join(home, "omp", "settings.yml")
			data, err := os.ReadFile(path)
			deadline := time.Now().Add(2 * time.Second)
			for errors.Is(err, os.ErrNotExist) && time.Now().Before(deadline) {
				time.Sleep(5 * time.Millisecond)
				data, err = os.ReadFile(path)
			}
			var overlay map[string]any
			if err != nil || yaml.Unmarshal(data, &overlay) != nil || !reflect.DeepEqual(overlay, map[string]any{"modelRoles": map[string]any{"default": "fixture/initial"}}) {
				t.Fatalf("startup OMP overlay: %+v, %v", overlay, err)
			}
			if home == goHome {
				recordGoParity(t, "overlay-initial.json", []map[string]any{overlay})
			}
		}
		models := check(t, "GET", "/api/omp/models", "", "owner", 200)
		settings := check(t, "GET", "/api/omp/settings", "", "owner", 200)
		if runtime.GOOS != "windows" {
			if !reflect.DeepEqual(models.body, map[string]any{"models": []any{map[string]any{"id": "fixture/model"}}}) {
				t.Fatalf("OMP models: %+v", models.body)
			}
			got := settings.body.(map[string]any)
			if got["version"] != "1.2.3" || !reflect.DeepEqual(got["values"], map[string]any{"edit.fuzzyMatch": true}) {
				t.Fatalf("OMP settings: %+v", got)
			}
		}
		check(t, "PUT", "/api/omp/settings/edit.fuzzyMatch", "{\"value\":false}", "member", 403)
		check(t, "PUT", "/api/omp/settings/edit.fuzzyMatch", "{\"value\":\"no\"}", "owner", 400)
		check(t, "PUT", "/api/omp/settings/edit.fuzzyMatch", "{\"value\":false}", "owner", 200)
		check(t, "PUT", "/api/omp/settings/modelRoles.default", "{\"value\":\"fixture/model\"}", "owner", 200)
		check(t, "GET", "/api/omp/settings", "", "owner", 200)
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
		recordGoParity(t, "overlay-edited.json", []map[string]any{want})
		check(t, "DELETE", "/api/omp/settings/modelRoles", "", "owner", 200)
		check(t, "DELETE", "/api/omp/settings/edit.fuzzyMatch", "", "owner", 200)
		for _, home := range []string{goHome, rustHome} {
			if _, err := os.Stat(filepath.Join(home, "omp", "settings.yml")); !os.IsNotExist(err) {
				t.Fatalf("reset removed overlay in %s: %v", home, err)
			}
		}
	})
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
	t.Run("app configuration", func(t *testing.T) {
		check(t, "GET", apps+query, "", "member", 404)
		check(t, "GET", apps+query, "", "owner", 200)
		check(t, "PUT", apps+"/demo", appBody(map[string]any{"app": map[string]any{"run": "echo demo", "cwd": "../outside"}}), "owner", 409)
		check(t, "PUT", apps+"/demo", appBody(map[string]any{"app": map[string]any{"run": "echo demo"}}), "owner", 200)
		check(t, "PUT", "/api/projects/app-env/PROJECT_FLAG", appBody(map[string]any{"entry": map[string]any{"value": "plain"}}), "owner", 200)
		check(t, "PUT", "/api/projects/app-env/OPTIONAL", appBody(map[string]any{"entry": map[string]any{"secret": true, "optional": true}}), "owner", 200)
		check(t, "GET", apps+query, "", "owner", 200)
		check(t, "GET", apps+"/demo/instance"+query, "", "owner", 200)
		check(t, "POST", apps+"/demo/stop", appBody(map[string]any{}), "owner", 200)
		check(t, "PUT", apps+"/demo", appBody(map[string]any{"app": nil}), "owner", 200)
		check(t, "PUT", "/api/projects/app-env/PROJECT_FLAG", appBody(map[string]any{"entry": nil}), "owner", 200)
		check(t, "GET", apps+query, "", "owner", 200)
	})
	t.Run("repository_app_configuration", func(t *testing.T) {
		manifest := filepath.Join(project, "agentpack.toml")
		if _, err := os.Lstat(manifest); !errors.Is(err, os.ErrNotExist) {
			t.Fatalf("expected the shared checkout to start without a manifest: %v", err)
		}
		t.Cleanup(func() {
			if err := os.Remove(manifest); err != nil && !errors.Is(err, os.ErrNotExist) {
				t.Errorf("remove repository app manifest: %v", err)
			}
		})
		const authored = "# Authored settings\n[dependencies]\n[mcp.servers.fixture]\ncommand = 'tool-fixture'\nargs = ['--test']\ncwd = './fixture'\n[mcp.servers.fixture.env]\nTOKEN = 'hidden-fixture'\n"
		recordGoParity(t, "authored-manifest.json", []string{authored})
		define := appBody(map[string]any{"app": map[string]any{"run": "echo repo", "url_path": "/health"}})
		plain := appBody(map[string]any{"entry": map[string]any{"value": "from-repo"}})
		views := make([]any, 0, 2)
		for _, base := range []string{goURL, rustURL} {
			if err := os.WriteFile(manifest, []byte(authored), 0600); err != nil {
				t.Fatal(err)
			}
			for _, edit := range [][2]string{{apps + "/repo", define}, {"/api/projects/app-env/PROJECT_FLAG", plain}} {
				res := projectParityRequest(t, client, base, "PUT", edit[0], edit[1], "owner", "")
				if res.code != 200 {
					t.Fatalf("app manifest edit %s: %+v", edit[0], res)
				}
				if base == goURL {
					parity.observe(t, "PUT", edit[0], edit[1], "owner", res, false)
				}
			}
			view := projectParityRequest(t, client, base, "GET", apps+query, "", "owner", "")
			if view.code != 200 || view.body.(map[string]any)["source"] != "repo" {
				t.Fatalf("app manifest view: %+v", view)
			}
			views = append(views, view.body)
			if base == goURL {
				parity.observe(t, "GET", apps+query, "", "owner", view, false)
			}
		}
		data, err := os.ReadFile(manifest)
		if err != nil || !bytes.Contains(data, []byte(authored)) || !reflect.DeepEqual(views[0], views[1]) {
			t.Fatalf("repo manifest parity or preservation: %v, views %+v, manifest %q", err, views, data)
		}
		if os.Getenv("AGENTPACK_RUST_PM") != "" {
			route := "/api/projects/mcp-command?directory=" + url.QueryEscape(project) + "&name="
			check(t, "GET", route+"fixture", "", "member", 403)
			check(t, "GET", route+"missing", "", "owner", 404)
			view := check(t, "GET", route+"fixture", "", "owner", 200)
			if !reflect.DeepEqual(view.body, map[string]any{"name": "fixture", "command": "tool-fixture", "args": []any{"--test"}, "cwd": "./fixture"}) {
				t.Fatal("MCP command exposed unexpected fields")
			}
		}
	})
	if os.Getenv("AGENTPACK_RUST_SECRETS") != "" && runtime.GOOS != "windows" {
		t.Run("sealed app delivery", func(t *testing.T) {
			testSealedAppEnvironment(t, client, project, goURL, goHome, rustURL, rustHome)
		})
	}
	if runtime.GOOS != "windows" {
		t.Run("app worker logs", func(t *testing.T) {
			var observations []projectReplayStep
			t.Cleanup(func() { recordGoParity(t, "worker.json", observations) })
			request := func(method, path, body string) projectParityResponse {
				response := projectParityRequest(t, client, rustURL, method, apps+path, body, "owner", "")
				if parity != nil {
					var data any
					if response.code == 202 {
						data = map[string]any{"same_run": true}
					}
					if method == "GET" && strings.HasPrefix(path, "/run/logs") {
						data = map[string]any{"contains": "Starting on port"}
					}
					if path == "/run/stop" && response.code == 200 {
						data = map[string]any{"state": response.body.(map[string]any)["state"]}
					}
					payload, err := json.Marshal(data)
					if err != nil {
						t.Fatal(err)
					}
					replace := strings.NewReplacer(project, "$PROJECT", url.QueryEscape(project), "$PROJECT")
					observations = append(observations, projectReplayStep{Method: method, Path: replace.Replace(apps + path), Input: replace.Replace(body), Account: "owner", Status: response.code, Body: payload})
				}
				return response
			}
			defined := request("PUT", "/run", appBody(map[string]any{"app": map[string]any{"run": "printf 'worker starting\\n'; sleep 60"}}))
			if defined.code != 200 {
				t.Fatalf("define worker fixture: %+v", defined)
			}
			defer func() {
				removed := request("PUT", "/run", appBody(map[string]any{"app": nil}))
				if removed.code != 200 {
					t.Fatalf("remove Rust-only worker fixture: %+v", removed)
				}
			}()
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
			stream, err := http.NewRequestWithContext(t.Context(), http.MethodGet, rustURL+apps+"/run/logs"+query+"&follow=1", nil)
			if err != nil {
				t.Fatal(err)
			}
			stream.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "owner"})
			response, err := client.Do(stream)
			if err != nil {
				t.Fatal(err)
			}
			defer response.Body.Close()
			if response.StatusCode != 200 || response.Header.Get("Content-Type") != "text/event-stream" {
				t.Fatalf("app follow response: %s %q", response.Status, response.Header.Get("Content-Type"))
			}
			reader := bufio.NewReader(response.Body)
			event, err := reader.ReadString('\n')
			if err != nil || event != "event: line\n" {
				t.Fatalf("app follow stream first event: %q, %v", event, err)
			}
			recordGoParity(t, "event.json", []string{event})
			stopped := request("POST", "/run/stop", appBody(map[string]any{}))
			if stopped.code != 200 || stopped.body.(map[string]any)["state"] != "stopped" {
				t.Fatalf("stop worker fixture: %+v", stopped)
			}
			active = false
			logs := request("GET", "/run/logs"+query, "")
			if logs.code != 200 || !strings.Contains(logs.body.(map[string]any)["text"].(string), "Starting on port") {
				t.Fatalf("completed worker logs: %+v", logs)
			}
		})
	}
	t.Run("checkout groups", func(t *testing.T) {
		clone := filepath.Join(root, "clone")
		if err := os.Mkdir(clone, 0700); err != nil {
			t.Fatal(err)
		}
		for _, fixture := range []struct {
			directory string
			args      []string
		}{
			{clone, []string{"init", "-q"}},
			{clone, []string{"remote", "add", "origin", "git@github.com:test/fixture.git"}},
		} {
			command := exec.CommandContext(t.Context(), git, fixture.args...)
			command.Dir = fixture.directory
			if out, err := command.CombinedOutput(); err != nil {
				t.Fatalf("git fixture: %v %s", err, out)
			}
		}
		parity.path(t, clone, "$CLONE")
		identity, err := network.FolderIdentity(clone)
		if err != nil {
			t.Fatal(err)
		}
		for _, home := range []string{goHome, rustHome} {
			store, err := state.Open(home)
			if err != nil {
				t.Fatal(err)
			}
			info := session.SessionInfo{ID: "session-clone-fixture", Directory: clone, FolderID: identity, Harness: "claude", Mode: "default", Transport: "acp", NodeID: "projects-node", LastUsed: launched.Add(-time.Second)}
			err = session.UpsertSession(t.Context(), store.DB, info)
			store.Close()
			if err != nil {
				t.Fatal(err)
			}
		}
		if parity != nil {
			bytes, err := os.ReadFile(filepath.Join(project, "agentpack.toml"))
			if err != nil && !errors.Is(err, os.ErrNotExist) {
				t.Fatal(err)
			}
			recordGoParity(t, "manifest.json", []string{string(bytes)})
		}
		grouped := check(t, "GET", "/api/projects", "", "owner", 200).body.([]any)
		if len(grouped) != 1 || grouped[0].(map[string]any)["project_origin"] != "github.com/test/fixture" || len(grouped[0].(map[string]any)["checkouts"].([]any)) != 2 {
			t.Fatalf("project clones did not group by origin: %+v", grouped)
		}
	})
	t.Run("checkout removal", func(t *testing.T) {
		testProjectCheckoutRemoval(t, client, goURL, goHome, rustURL, rustHome, parity)
	})
	t.Run("package edits", func(t *testing.T) {
		if os.Getenv("AGENTPACK_RUST_PM") == "" {
			t.Skip("requires pinned PM")
		}
		for _, host := range []struct{ base, home, name string }{{goURL, goHome, "go"}, {rustURL, rustHome, "rust"}} {
			t.Run(host.name, func(t *testing.T) {
				work := filepath.Join(root, "packages-"+host.name)
				for _, name := range []string{"first", "second"} {
					path := filepath.Join(work, name)
					if err := os.MkdirAll(path, 0700); err != nil {
						t.Fatal(err)
					}
					if err := os.WriteFile(filepath.Join(path, "SKILL.md"), []byte("---\nname: "+name+"\ndescription: Fixture skill\n---\n"), 0600); err != nil {
						t.Fatal(err)
					}
				}
				if host.name == "go" {
					parity.path(t, work, "$PACKAGES")
					if parity != nil {
						recordGoParity(t, "project-files.json", captureStagingReplayTree(t, work, "packages", strings.NewReplacer()))
					}
				}
				identity, err := network.FolderIdentity(work)
				if err != nil {
					t.Fatal(err)
				}
				store, err := state.Open(host.home)
				if err != nil {
					t.Fatal(err)
				}
				t.Cleanup(func() { _ = store.Close() })
				if err := session.UpsertSession(t.Context(), store.DB, session.SessionInfo{ID: "session-package-edits-fixture", Directory: work, FolderID: identity, Harness: "codex", Mode: "default", Transport: "acp", NodeID: "projects-node", LastUsed: time.Now(), StartedAt: time.Now()}); err != nil {
					t.Fatal(err)
				}
				request := func(t *testing.T, method, path string, input map[string]any, status int) {
					t.Helper()
					input["directory"] = work
					body, err := json.Marshal(input)
					if err != nil {
						t.Fatal(err)
					}
					result := projectParityRequest(t, client, host.base, method, path, string(body), "owner", "")
					if result.code != status {
						t.Fatalf("%s %s: %+v, want %d", method, path, result, status)
					}
					if host.name == "go" {
						parity.observe(t, method, path, string(body), "owner", result, false)
					}
				}
				pins := func(expected ...string) {
					t.Helper()
					lock, err := lockfile.LoadFromPath(filepath.Join(work, "pack.lock"))
					if err != nil {
						t.Fatal(err)
					}
					var names []string
					for _, p := range lock.Packages {
						if !p.Direct || !strings.HasPrefix(p.ContentHash, "sha256-tree-v2:") {
							t.Fatalf("unverified package: %+v", p)
						}
						names = append(names, p.Module)
					}
					if !reflect.DeepEqual(names, expected) {
						t.Fatalf("pins got %v, want %v", names, expected)
					}
				}
				request(t, "POST", "/api/packages", map[string]any{"spec": "./first", "restart": false, "preview_digest": "stale"}, 409)
				request(t, "POST", "/api/packages", map[string]any{"spec": "./first", "restart": false}, 200)
				pins("first")
				var restarted chan struct{}
				var workerEndpoint string
				if host.name == "rust" && len(projectParityHarnesses()) == 7 && runtime.GOOS != "windows" {
					restarted = make(chan struct{}, 16)
					const id = "session-package-edits-fixture"
					secret := strings.Repeat("a", 64)
					worker := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
						if r.Header.Get("Authorization") != "Bearer "+secret {
							http.Error(w, "forbidden", 403)
							return
						}
						switch r.URL.Path {
						case "/state":
							fmt.Fprint(w, `{"running":true,"interactive":true}`)
						case "/restart":
							if r.URL.Query().Get("when") != "idle" || len(r.Header.Get("Idempotency-Key")) < 16 {
								http.Error(w, "expected idle restart", 400)
								return
							}
							hash := sha256.Sum256([]byte(work))
							modes := filepath.Join(os.Getenv("AGENTPACK_STAGING_ROOT"), "projects", fmt.Sprintf("%x", hash[:8]), "modes")
							pointer, err := os.ReadFile(filepath.Join(modes, "default.current"))
							if err != nil {
								http.Error(w, "missing staged generation pointer", 409)
								return
							}
							if _, err := os.Stat(filepath.Join(modes, strings.TrimSpace(string(pointer)), ".staged.json")); err != nil {
								http.Error(w, "missing staged inventory", 409)
								return
							}
							restarted <- struct{}{}
							fmt.Fprint(w, `{"deferred":true}`)
						default:
							http.NotFound(w, r)
						}
					}))
					t.Cleanup(worker.Close)
					dir := filepath.Join(host.home, "network", "sessions", id)
					if err := os.MkdirAll(dir, 0700); err != nil {
						t.Fatal(err)
					}
					workerEndpoint = filepath.Join(dir, "worker.json")
					if err := network.PublishWorkerEndpoint(dir, network.WorkerRecord{ID: id, Address: worker.Listener.Addr().String(), Secret: secret}); err != nil {
						t.Fatal(err)
					}
				}
				request(t, "PUT", "/api/projects/settings", map[string]any{"add": []string{"./second"}}, 204)
				if restarted != nil {
					select {
					case <-restarted:
					default:
						t.Fatal("project edit did not request an idle reload")
					}
				}
				pins("first", "second")
				if workerEndpoint != "" {
					if err := os.Remove(workerEndpoint); err != nil {
						t.Fatal(err)
					}
				}
				request(t, "DELETE", "/api/packages", map[string]any{"module": "unknown"}, 400)
				request(t, "DELETE", "/api/packages", map[string]any{"module": "first"}, 204)
				pins("second")
				t.Run("mcp_settings", func(t *testing.T) {
					const path = "/api/projects/settings"
					cwd := "./config"
					request(t, "PUT", path, map[string]any{"servers": []mcp.ServerInput{{Name: "docs", Command: "fixture-search", Args: []string{"--stdio"}, Cwd: &cwd}}}, 204)
					request(t, "PUT", path, map[string]any{"rename_mcp": map[string]string{"docs": "reference"}, "mcp_enabled": map[string]bool{"reference": false}}, 204)
					after, err := manifest.Load(work)
					if err != nil {
						t.Fatal(err)
					}
					server, exists := after.MCP.Servers["reference"]
					enabled, overridden := after.MCP.Enabled["reference"]
					if _, old := after.MCP.Servers["docs"]; old || !exists || server.Command == nil || *server.Command != "fixture-search" || !reflect.DeepEqual(server.Args, []string{"--stdio"}) || server.Cwd == nil || *server.Cwd != cwd || !overridden || enabled {
						t.Fatal("renaming MCP server did not preserve its command and apply its override")
					}
					lock, err := lockfile.LoadFromPath(filepath.Join(work, "pack.lock"))
					if err != nil || len(lock.MCPServers) != 1 || lock.MCPServers[0].Name != "reference" || lock.MCPServers[0].Status != "unpinnable" {
						t.Fatalf("MCP lock did not follow rename: %v", err)
					}
					request(t, "PUT", path, map[string]any{"remove_mcp": []string{"reference"}}, 204)
					after, err = manifest.Load(work)
					if err != nil || len(after.MCP.Servers) != 0 {
						t.Fatalf("MCP server was not removed: %v", err)
					}
					lock, err = lockfile.LoadFromPath(filepath.Join(work, "pack.lock"))
					if err != nil || len(lock.MCPServers) != 0 {
						t.Fatalf("MCP record was not removed: %v", err)
					}
				})
				t.Run("mcp_login_bindings", func(t *testing.T) {
					const endpoint = "/api/projects/settings"
					const headerValue = "fixture-docs-header"
					sdkServer := mcpsdk.NewServer(&mcpsdk.Implementation{Name: "docs-fixture", Version: "1"}, nil)
					handler := mcpsdk.NewStreamableHTTPHandler(func(*http.Request) *mcpsdk.Server { return sdkServer },
						&mcpsdk.StreamableHTTPOptions{Stateless: true, JSONResponse: true})
					upstream := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
						if r.URL.Path != "/docs/" || r.Header.Get("X-Fixture-Login") != headerValue {
							http.Error(w, "fixture header is missing", http.StatusForbidden)
							return
						}
						handler.ServeHTTP(w, r)
					}))
					t.Cleanup(upstream.Close)
					if host.name == "go" && parity != nil {
						parity.names = append(parity.names, upstream.URL, "$MCP_UPSTREAM")
					}
					canonical := upstream.URL + "/docs"
					raw := canonical + "/"
					const credential = "fixture-owner-mcp"
					const plugin = "binding-plugin"
					key := projectFixtureMeshKey(t, host.home)
					sealed, err := (native.SecretCodec{}).SealMCPRecord(native.SecretRecord{
						Table: "mcp_credentials", Account: "owner@example.com", Row: credential, Revision: 1,
					}, &key, native.MCPRecord{State: native.MCPCredentialState{
						Generation: 1, Status: "connected", Headers: native.NewMCPBridgeHeaders(map[string]string{"X-Fixture-Login": headerValue}),
					}})
					if err != nil {
						t.Fatal(err)
					}
					record, err := json.Marshal(map[string]any{"seal_format": 1, "seal_revision": 1, "sealed_payload": sealed, "generation": 1, "status": "connected"})
					if err != nil {
						t.Fatal(err)
					}
					if _, err := store.DB.ExecContext(t.Context(), "INSERT INTO mcp_credentials(id,match,kind,account,state) VALUES(?,?,'header','owner@example.com',?)", credential, canonical, string(record)); err != nil {
						t.Fatal(err)
					}
					for _, data := range []struct{ id, kind, account string }{
						{"other-account", "header", "member@example.com"},
						{"environment", "env", "owner@example.com"},
					} {
						if _, err := store.DB.ExecContext(t.Context(), "INSERT INTO mcp_credentials(id,match,kind,account,state) VALUES(?,?,?,?,?)", data.id, canonical, data.kind, data.account, "{}"); err != nil {
							t.Fatal(err)
						}
					}
					if host.name == "go" && parity != nil {
						seed := goParitySeedRows(t, store.DB, "mcp_credentials", "id,match,kind,account,state")
						for i, row := range seed {
							seed[i] = strings.ReplaceAll(row, upstream.URL, "$MCP_UPSTREAM")
						}
						recordGoParity(t, "credentials-seed.json", seed)
					}
					read := func(name string) map[string]any {
						t.Helper()
						hash, err := paths.ProjectPathHash(work)
						if err != nil {
							t.Fatal(err)
						}
						bytes, err := os.ReadFile(filepath.Join(host.home, "projects", hash, name))
						if errors.Is(err, os.ErrNotExist) {
							return nil
						}
						if err != nil {
							t.Fatal(err)
						}
						var values map[string]any
						if err := json.Unmarshal(bytes, &values); err != nil {
							t.Fatal(err)
						}
						return values
					}
					direct := func(url, id string, status int) {
						t.Helper()
						request(t, "PUT", endpoint, map[string]any{"logins": map[string]string{url: id}}, status)
					}
					direct(raw, "other-account", 404)
					direct(raw, "environment", 404)
					direct(upstream.URL+"/other", credential, 404)
					direct(raw, credential, 204)
					if got := read("mcp-logins.json"); !reflect.DeepEqual(got, map[string]any{canonical: credential}) {
						t.Fatalf("direct login binding mismatch: %+v", got)
					}
					path := filepath.Join(work, plugin)
					if err := os.MkdirAll(filepath.Join(path, ".claude-plugin"), 0700); err != nil {
						t.Fatal(err)
					}
					if err := os.WriteFile(filepath.Join(path, ".claude-plugin", "plugin.json"), []byte("{\"name\":\"binding-plugin\"}"), 0600); err != nil {
						t.Fatal(err)
					}
					if err := os.WriteFile(filepath.Join(path, ".mcp.json"), []byte(fmt.Sprintf("{\"docs\":{\"type\":\"http\",\"url\":%q}}", raw)), 0600); err != nil {
						t.Fatal(err)
					}
					request(t, "POST", "/api/packages", map[string]any{"spec": "./" + plugin, "restart": false}, 200)
					lock, err := lockfile.Load(work)
					if err != nil || len(lock.Packages) != 2 {
						t.Fatalf("missing fixture plugin pin: %v", err)
					}
					module := ""
					for _, pin := range lock.Packages {
						if pin.Kind == lockfile.PackagePlugin {
							module = pin.Module
						}
					}
					if module == "" {
						t.Fatal("fixture did not install as a plugin")
					}
					request(t, "PUT", endpoint, map[string]any{"logins": map[string]string{raw: ""}, "plugin_logins": map[string]mcp.PluginLogin{"docs": {Module: "stale", URL: raw, Credential: credential}}}, 409)
					if read("mcp-logins.json")[canonical] != credential {
						t.Fatal("failed plugin validation removed the direct login")
					}
					request(t, "PUT", endpoint, map[string]any{"plugin_logins": map[string]mcp.PluginLogin{"docs": {Module: module, URL: raw, Credential: credential}}}, 204)
					want := map[string]any{"docs": map[string]any{"module": module, "url": canonical, "credential": credential}}
					if got := read("mcp-plugin-logins.json"); !reflect.DeepEqual(got, want) {
						t.Fatalf("plugin login binding mismatch: %+v", got)
					}
					if host.name == "go" && parity != nil {
						snapshots, err := json.Marshal(want)
						if err != nil {
							t.Fatal(err)
						}
						recordGoParity(t, "bindings.json", []json.RawMessage{json.RawMessage(strings.ReplaceAll(string(snapshots), upstream.URL, "$MCP_UPSTREAM"))})
						recordGoParity(t, "plugin.json", captureStagingReplayTree(t, path, "binding-plugin", strings.NewReplacer(upstream.URL, "$MCP_UPSTREAM")))
					}
					direct(raw, "", 204)
					if read("mcp-logins.json") != nil {
						t.Fatal("clearing the final binding did not remove the file")
					}
					if runtime.GOOS == "windows" || len(projectParityHarnesses()) != 7 {
						return
					}
					t.Setenv("AGENTPACK_HOME", host.home)
					if host.name == "go" {
						// The Go gateway publishes this metadata asynchronously after account changes.
						index := mcp.CredentialIndex{Credentials: []mcp.CredentialRef{{ID: credential, Match: canonical, Kind: mcp.CredentialHeader}}}
						data, err := json.Marshal(index)
						if err != nil {
							t.Fatal(err)
						}
						if err := os.WriteFile(filepath.Join(host.home, "mcp-credentials.json"), data, 0600); err != nil {
							t.Fatal(err)
						}
						if _, err := (packSync.Service{WorkspaceRoot: work}).Sync(t.Context(), work, packSync.SyncOptions{Frozen: true}); err != nil {
							t.Fatal(err)
						}
					} else {
						binary := filepath.Join(root, filepath.Base(os.Getenv("AGENTPACK_RUST_HOST")))
						cmd := exec.CommandContext(t.Context(), binary, "--quiet", "sync")
						cmd.Dir = work
						if out, err := cmd.CombinedOutput(); err != nil {
							t.Fatalf("full-mode sync: %v %s", err, out)
						}
					}
					bundle, err := paths.StagingBundleDir(work, "default", "plugins")
					if err != nil {
						t.Fatal(err)
					}
					data, err := os.ReadFile(filepath.Join(bundle, ".mcp.json"))
					if err != nil {
						t.Fatal(err)
					}
					var config struct {
						Servers map[string]mcp.Server `json:"mcpServers"`
					}
					if err := json.Unmarshal(data, &config); err != nil {
						t.Fatal(err)
					}
					args := config.Servers["docs"].Args
					if !reflect.DeepEqual(args, []string{"mcp-bridge", credential, "--url", raw}) || bytes.Contains(data, []byte(headerValue)) {
						t.Fatal("full-mode Claude staging did not reference the project login safely")
					}
					if os.Getenv("AGENTPACK_RUST_SECRETS") != "" {
						binary := ""
						if host.name == "rust" {
							binary = filepath.Join(root, filepath.Base(os.Getenv("AGENTPACK_RUST_HOST")))
						}
						checkProjectMCPBridge(t, binary, host.home, work, args)
					}
				})
			})
		}
	})
	t.Run("app_only_pack", func(t *testing.T) {
		if os.Getenv("AGENTPACK_RUST_PM") == "" {
			t.Skip("requires pinned PM")
		}
		for _, host := range []struct{ base, home string }{{goURL, goHome}, {rustURL, rustHome}} {
			checkout := filepath.Join(t.TempDir(), "app-only")
			if err := os.Mkdir(checkout, 0700); err != nil {
				t.Fatal(err)
			}
			gitRun := func(args ...string) string {
				t.Helper()
				cmd := exec.CommandContext(t.Context(), git, args...)
				cmd.Dir = checkout
				out, err := cmd.CombinedOutput()
				if err != nil {
					t.Fatalf("git %v: %v %s", args, err, out)
				}
				return string(out)
			}
			gitRun("init", "-q")
			gitRun("remote", "add", "origin", "https://github.com/Test/App-Only.git")
			if host.base == goURL {
				parity.path(t, checkout, "$APP_ONLY")
			}
			folder, err := network.FolderIdentity(checkout)
			if err != nil {
				t.Fatal(err)
			}
			store, err := state.Open(host.home)
			if err != nil {
				t.Fatal(err)
			}
			t.Cleanup(func() { _ = store.Close() })
			now := time.Now()
			if err := session.UpsertSession(t.Context(), store.DB, session.SessionInfo{
				ID: "session-app-only-fixture", Directory: checkout, FolderID: folder,
				Harness: "codex", Mode: "default", Transport: "acp", NodeID: "projects-node", LastUsed: now, StartedAt: now,
			}); err != nil {
				t.Fatal(err)
			}
			post := func(method, path string, input any, status int) projectParityResponse {
				t.Helper()
				body, err := json.Marshal(input)
				if err != nil {
					t.Fatal(err)
				}
				response := projectParityRequest(t, client, host.base, method, path, string(body), "owner", "")
				if response.code != status {
					t.Fatalf("%s %s: %+v, want %d", method, path, response, status)
				}
				if host.base == goURL {
					parity.observe(t, method, path, string(body), "owner", response, false)
				}
				return response
			}
			const command = "printf app-only"
			post("PUT", "/api/projects/apps/serve", map[string]any{"directory": checkout, "app": map[string]any{"run": command}}, 200)
			result := post("POST", "/api/projects/pack", projectartifacts.PackAction{Key: "github.com/test/app-only", Directory: checkout, Action: "eject"}, 200)
			if pack := result.body.(map[string]any)["pack"].(map[string]any); pack["location"] != "repo" || pack["state"] != "ejected" {
				t.Fatalf("app-only pack: %+v", pack)
			}
			definition, err := manifest.Load(checkout)
			if err != nil || definition == nil || definition.AppConfig.Apps["serve"].Run != command {
				t.Fatalf("ejected pack lost the app: %v", err)
			}
			for _, name := range []string{"agentpack.toml", "pack.lock"} {
				if !strings.Contains(gitRun("ls-files", "--", name), name) {
					t.Fatalf("eject did not stage %s", name)
				}
			}
		}
	})
	t.Run("pack moves", func(t *testing.T) {
		if os.Getenv("AGENTPACK_RUST_PM") == "" {
			t.Skip("requires pinned PM")
		}
		gitRun := func(args ...string) string {
			t.Helper()
			cmd := exec.CommandContext(t.Context(), git, args...)
			cmd.Dir = project
			out, err := cmd.CombinedOutput()
			if err != nil {
				t.Fatalf("git %v: %v %s", args, err, out)
			}
			return string(out)
		}
		for name, data := range map[string]string{"agentpack.toml": "name = 'fixture'\nversion = '0.0.1'\n", "pack.lock": "lockfile_version = 2\n[meta]\nname = 'fixture'\nversion = '0.0.1'\n"} {
			if err := os.WriteFile(filepath.Join(project, name), []byte(data), 0600); err != nil {
				t.Fatal(err)
			}
		}
		gitRun("add", "--", "agentpack.toml", "pack.lock")
		gitRun("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "Author project pack")
		const path = "/api/projects/pack"
		move := func(base, account, action, preview string, status int) map[string]any {
			t.Helper()
			body, err := json.Marshal(projectartifacts.PackAction{Key: "github.com/test/fixture", Directory: project, Action: action, PreviewDigest: preview})
			if err != nil {
				t.Fatal(err)
			}
			res := projectParityRequest(t, client, base, "POST", path, string(body), account, "")
			if res.code != status {
				t.Fatalf("%s: %+v, want %d", action, res, status)
			}
			if base == goURL {
				parity.observe(t, "POST", path, string(body), account, res, false)
			}
			if status != 200 {
				return nil
			}
			return res.body.(map[string]any)["pack"].(map[string]any)
		}
		for _, base := range []string{goURL, rustURL} {
			move(base, "member", "fold", "", 403)
			fold := move(base, "owner", "fold", "", 200)
			if fold["location"] != "agentpack" || fold["state"] != "folded" || len(fold["preview_digest"].(string)) != 64 {
				t.Fatalf("folded pack: %+v", fold)
			}
			if gitRun("diff", "--cached", "--name-status", "--", "agentpack.toml", "pack.lock") != "D\tagentpack.toml\nD\tpack.lock\n" {
				t.Fatal("fold did not stage pack removal")
			}
			move(base, "owner", "eject", "stale", 409)
			ejected := move(base, "owner", "eject", fold["preview_digest"].(string), 200)
			if ejected["location"] != "repo" || ejected["state"] != "ejected" || ejected["definition_root"] != project {
				t.Fatalf("ejected pack: %+v", ejected)
			}
			gitRun("restore", "--source=HEAD", "--staged", "--worktree", "--", "agentpack.toml", "pack.lock")
		}
		for _, name := range []string{"agentpack.toml", "pack.lock"} {
			if err := os.Remove(filepath.Join(project, name)); err != nil {
				t.Fatal(err)
			}
		}
	})
}

func testProjectCheckoutRemoval(t *testing.T, client *http.Client, goURL, goHome, rustURL, rustHome string, parity *projectReadRecorder) {
	t.Helper()
	type checkout struct {
		home, base, main, linked, managed string
	}
	git := func(t *testing.T, main string, args ...string) string {
		t.Helper()
		cmd := exec.CommandContext(t.Context(), "git", args...)
		cmd.Dir = main
		out, err := cmd.CombinedOutput()
		if err != nil {
			t.Fatalf("git %v: %v %s", args, err, out)
		}
		return string(out)
	}
	checkouts := []checkout{{home: goHome, base: goURL}, {home: rustHome, base: rustURL}}
	for i := range checkouts {
		c := &checkouts[i]
		c.main = t.TempDir()
		git(t, c.main, "init", "-q")
		git(t, c.main, "config", "user.name", "Fixture")
		git(t, c.main, "config", "user.email", "fixture@example.test")
		git(t, c.main, "commit", "--allow-empty", "-qm", "fixture")
		c.linked = filepath.Join(t.TempDir(), "feature")
		c.managed = filepath.Join(c.home, "worktrees", "fixture", "keep")
		for _, pair := range [][2]string{{"feature", c.linked}, {"ap/keep", c.managed}} {
			git(t, c.main, "worktree", "add", "-qb", pair[0], pair[1])
			if err := os.WriteFile(filepath.Join(pair[1], "change.txt"), []byte(pair[0]), 0600); err != nil {
				t.Fatal(err)
			}
		}
	}
	parity.path(t, checkouts[0].main, "$REMOVAL_REPO")
	parity.path(t, checkouts[0].linked, "$DETACHED")
	parity.path(t, checkouts[0].managed, "$PARKED")
	call := func(t *testing.T, base string, force bool, directories ...string) []map[string]any {
		t.Helper()
		body, err := json.Marshal(map[string]any{"force": force, "directories": directories})
		if err != nil {
			t.Fatal(err)
		}
		response := projectParityRequest(t, client, base, "DELETE", "/api/projects/checkouts", string(body), "owner", "")
		if response.code != 200 {
			t.Fatalf("checkout removal: %+v", response)
		}
		if base == goURL {
			parity.observe(t, "DELETE", "/api/projects/checkouts", string(body), "owner", response, false)
		}
		results := response.body.(map[string]any)["results"].([]any)
		if len(results) != len(directories) {
			t.Fatalf("checkout removal result count: %+v", results)
		}
		out := make([]map[string]any, len(results))
		for i, result := range results {
			row := result.(map[string]any)
			if row["directory"] != directories[i] {
				t.Fatalf("checkout response order: %+v", results)
			}
			delete(row, "directory")
			out[i] = row
		}
		return out
	}
	t.Run("requires confirmation", func(t *testing.T) {
		var both [][]map[string]any
		for _, c := range checkouts {
			refused := call(t, c.base, false, "relative", c.linked)
			if refused[0]["error"] != "folder path must be absolute" || refused[1]["error"] != "dirty" {
				t.Fatalf("invalid or dirty checkout was accepted: %+v", refused)
			}
			store, err := state.Open(c.home)
			if err != nil {
				t.Fatal(err)
			}
			t.Cleanup(func() { _ = store.Close() })
			folder, err := network.FolderIdentity(c.linked)
			if err != nil {
				t.Fatal(err)
			}
			if err := session.UpsertSession(t.Context(), store.DB, session.SessionInfo{
				ID: "session-open-checkout", Directory: c.linked, FolderID: folder,
				Harness: "codex", Mode: "default", NodeID: "projects-node", Transport: "acp", EndedAt: time.Unix(1, 0),
			}); err != nil {
				t.Fatal(err)
			}
			open := call(t, c.base, false, c.linked)
			if open[0]["error"] != "open_chat" {
				t.Fatalf("open chat was not protected: %+v", open)
			}
			both = append(both, append(refused, open...))
		}
		if !reflect.DeepEqual(both[0], both[1]) {
			t.Fatalf("Go and Rust checkout refusals differ: %+v", both)
		}
	})
	t.Run("removes parks and forgets", func(t *testing.T) {
		var both [][]map[string]any
		for _, c := range checkouts {
			removed := call(t, c.base, true, c.linked, c.managed, c.main)
			for _, path := range []string{c.linked, c.managed} {
				if _, err := os.Stat(path); !errors.Is(err, os.ErrNotExist) {
					t.Fatalf("checkout still exists: %s (%v)", path, err)
				}
			}
			if got := git(t, c.main, "show", "refs/agentpack/park/keep:change.txt"); got != "ap/keep" {
				t.Fatalf("parked bytes = %q", got)
			}
			git(t, c.main, "rev-parse", "--verify", "refs/heads/feature")
			git(t, c.main, "rev-parse", "--verify", "refs/heads/ap/keep")
			if removed[2]["forgotten"] != true {
				t.Fatalf("main checkout was not forgotten: %+v", removed)
			}
			store, err := state.Open(c.home)
			if err != nil {
				t.Fatal(err)
			}
			t.Cleanup(func() { _ = store.Close() })
			real, err := filepath.EvalSymlinks(c.main)
			if err != nil {
				t.Fatal(err)
			}
			forgotten, err := network.ForgottenCheckouts(t.Context(), store.Reader)
			if err != nil || !forgotten[real] {
				t.Fatalf("missing checkout tombstone: %+v, %v", forgotten, err)
			}
			both = append(both, removed)
		}
		if !reflect.DeepEqual(both[0], both[1]) {
			t.Fatalf("Go and Rust checkout removals differ: %+v", both)
		}
	})
}

func projectFixtureMeshKey(t *testing.T, home string) [32]byte {
	t.Helper()
	keyDir := filepath.Join(home, "vault-keys")
	if err := os.MkdirAll(keyDir, 0700); err != nil {
		t.Fatal(err)
	}
	key := sha256.Sum256([]byte("project parity fixture"))
	if err := os.WriteFile(filepath.Join(keyDir, "mesh.key"), key[:], 0600); err != nil {
		t.Fatal(err)
	}
	return key
}

func checkProjectMCPBridge(t *testing.T, binary, home, work string, args []string) {
	t.Helper()
	ctx, cancel := context.WithTimeout(t.Context(), 2*time.Second)
	defer cancel()
	input, request := io.Pipe()
	reply, output := io.Pipe()
	defer context.AfterFunc(ctx, func() {
		_ = input.CloseWithError(ctx.Err())
		_ = reply.CloseWithError(ctx.Err())
	})()
	done := make(chan error, 1)
	var stderr bytes.Buffer
	go func() {
		defer output.Close()
		if binary == "" {
			_, err := gateway.RunMCPBridge(ctx, gateway.MCPBridgeOptions{
				Home: home, ID: args[1], URL: args[3], Stdin: input, Stdout: output, Stderr: &stderr,
			})
			done <- err
		} else {
			cmd := exec.CommandContext(ctx, binary, args...)
			cmd.Dir, cmd.Stdin, cmd.Stdout, cmd.Stderr = work, input, output, &stderr
			done <- cmd.Run()
		}
	}()
	_, sendErr := fmt.Fprintln(request, `{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"fixture","version":"1"}}}`)
	line, readErr := bufio.NewReader(reply).ReadBytes('\n')
	_ = request.Close()
	_ = reply.Close()
	if err := <-done; err != nil {
		t.Fatalf("staged MCP bridge did not exit cleanly: %v (%s)", err, stderr.String())
	}
	var result struct {
		Result struct{ ServerInfo struct{ Name string } }
	}
	if sendErr != nil || readErr != nil || json.Unmarshal(line, &result) != nil || result.Result.ServerInfo.Name != "docs-fixture" {
		t.Fatalf("staged MCP bridge did not authenticate to the fixture server: %v %v", sendErr, readErr)
	}
}

func testSealedAppEnvironment(t *testing.T, client *http.Client, project string, goURL, goHome, rustURL, rustHome string) {
	t.Helper()
	const run = "session-appparity-vault"
	const workerKey = "aabbccddaabbccddaabbccddaabbccddaabbccddaabbccddaabbccddaabbccdd"
	const variable = "APP_PARITY_VALUE"
	const fixtureValue = "fixture-delivered"
	const fixtureToken = "fixture-github-token"
	const fixtureKey = "fixture-ssh-key"
	const workerScript = `test "$APP_PARITY_VALUE" = fixture-delivered && test "$GITHUB_TOKEN" = fixture-github-token && test -n "$GIT_SSH_COMMAND" && printf 'sealed-worker-ok\n' && sleep 60`
	checkoutKey := "github.com/test/fixture"
	folder := filepath.Join(project, "agentpack.toml")
	manifest := "[env]\n" + variable + " = { secret = true }\n[apps.secure]\nrun = 'echo fixture'\ngit_identity = 'fixture-git'\n[apps.sealed-worker]\nrun = " + strconv.Quote(workerScript) + "\ngit_identity = 'fixture-git'\n"
	if err := os.WriteFile(folder, []byte(manifest), 0600); err != nil {
		t.Fatal(err)
	}
	defer os.Remove(folder)
	recordGoParity(t, "manifest.json", []string{manifest})
	type workerEnvStep struct {
		Header  string            `json:"worker_key"`
		Query   string            `json:"query"`
		Status  int               `json:"status"`
		Binding string            `json:"binding,omitempty"`
		Env     map[string]string `json:"env,omitempty"`
	}
	workerServer := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/state" || r.Header.Get("Authorization") != "Bearer "+workerKey {
			http.NotFound(w, r)
			return
		}
		w.WriteHeader(http.StatusNoContent)
	}))
	t.Cleanup(workerServer.Close)
	workerAddress := workerServer.Listener.Addr().String()
	var delivery []workerEnvStep
	t.Cleanup(func() { recordGoParity(t, "delivery.json", delivery) })
	for _, home := range []string{goHome, rustHome} {
		key := projectFixtureMeshKey(t, home)
		store, err := state.Open(home)
		if err != nil {
			t.Fatal(err)
		}
		defer store.Close()
		for _, entry := range []struct{ id, email, value string }{{"fixture-env", "owner@example.com", fixtureValue}, {"fixture-ambiguous", "owner@example.com", "second"}, {"fixture-other", "member@example.com", "other-account"}} {
			record := native.SecretRecord{Table: "mcp_credentials", Account: entry.email, Row: entry.id, Revision: 1}
			body, err := (native.SecretCodec{}).SealMCPRecord(record, &key, native.MCPRecord{State: native.MCPCredentialState{
				Generation: 1, Status: "connected", Env: native.NewMCPEnvironment(map[string]string{variable: entry.value}),
			}})
			if err != nil {
				t.Fatal(err)
			}
			sealed, err := json.Marshal(map[string]any{"seal_format": 1, "seal_revision": 1, "sealed_payload": body, "generation": 1, "status": "connected", "names": []string{variable}})
			if err != nil {
				t.Fatal(err)
			}
			if _, err := store.DB.Exec("INSERT INTO mcp_credentials(id,kind,account,state) VALUES (?,'env',?,?)", entry.id, entry.email, string(sealed)); err != nil {
				t.Fatal(err)
			}
		}
		identity := native.SecretRecord{Table: "git_identities", Account: "owner@example.com", Row: "fixture-git", Revision: 1}
		body, err := (native.SecretCodec{}).SealGitIdentitySecret(identity, &key, native.GitIdentitySecret{
			SSHPrivate: native.NewSSHPrivateKey(fixtureKey), SSHPublic: "ssh-ed25519 fixture-key",
			GHToken: native.NewGitHubToken(fixtureToken), Generation: 1,
		})
		if err != nil {
			t.Fatal(err)
		}
		sealed, err := json.Marshal(map[string]any{"seal_format": 1, "seal_revision": 1, "sealed_payload": body, "generation": 1, "gh_connected": true})
		if err != nil {
			t.Fatal(err)
		}
		if _, err := store.DB.Exec("INSERT INTO git_identities(id,account,name,email,secret) VALUES (?,?,'Fixture Owner','owner@example.com',?)", identity.Row, identity.Account, string(sealed)); err != nil {
			t.Fatal(err)
		}
		if _, err := store.DB.Exec("INSERT INTO app_instances(node_id,directory,name,project_key,run_id,account_id,state,port,url_path,started_at,updated_at) VALUES ('projects-node',?,'secure',?,?,'owner-fixture','starting',0,'/',1,1)", project, checkoutKey, run); err != nil {
			t.Fatal(err)
		}
		if home == goHome && goParityFixtureDir(t) != "" {
			var seed []string
			for _, table := range [][2]string{{"mcp_credentials", "id,kind,account,state"}, {"git_identities", "id,account,name,email,secret"}, {"app_instances", "node_id,directory,name,project_key,run_id,account_id,state,port,url_path,started_at,updated_at"}} {
				seed = append(seed, goParitySeedRows(t, store.DB, table[0], table[1])...)
			}
			for i, row := range seed {
				seed[i] = strings.ReplaceAll(row, project, "$PROJECT")
			}
			recordGoParity(t, "seed.json", seed)
		}
		worker := filepath.Join(home, "network", "apps", run)
		if err := os.MkdirAll(worker, 0700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(worker, "worker.json"), []byte(`{"id":"`+run+`","secret":"`+workerKey+`","address":"`+workerAddress+`"}`), 0600); err != nil {
			t.Fatal(err)
		}
	}
	for _, g := range []struct{ base, home string }{{goURL, goHome}, {rustURL, rustHome}} {
		node, err := network.LoadNode(g.home)
		if err != nil {
			t.Fatal(err)
		}
		read := func(workerSecret, suffix string, status int) map[string]string {
			t.Helper()
			path := g.base + "/api/local/app-runs/" + run + "/env?git_identity=fixture-git" + suffix
			req, err := http.NewRequestWithContext(t.Context(), http.MethodGet, path, nil)
			if err != nil {
				t.Fatal(err)
			}
			req.Header.Set("Authorization", "Bearer "+node.Secret)
			req.Header.Set("Idempotency-Key", workerSecret)
			resp, err := client.Do(req)
			if err != nil {
				t.Fatal(err)
			}
			defer resp.Body.Close()
			if resp.StatusCode != status {
				t.Fatalf("worker env got status %d, want %d", resp.StatusCode, status)
			}
			step := workerEnvStep{Header: workerSecret, Query: suffix, Status: status}
			defer func() {
				if g.base == goURL && goParityFixtureDir(t) != "" {
					delivery = append(delivery, step)
				}
			}()
			if status != 200 {
				return nil
			}
			if resp.Header.Get("Cache-Control") != "no-store" {
				t.Fatal("worker env is cacheable")
			}
			var env map[string]string
			if err := json.NewDecoder(resp.Body).Decode(&env); err != nil {
				t.Fatal("decode app environment")
			}
			step.Env = map[string]string{}
			for _, key := range []string{variable, "GITHUB_TOKEN", "GH_TOKEN", "GIT_CONFIG_KEY_1", "GIT_SSH_COMMAND"} {
				step.Env[key] = strings.ReplaceAll(env[key], g.home, "$HOME_DIR")
			}
			return env
		}
		read("wrong-worker-secret", "", 404)
		read(workerKey, "&node=", 404)
		read(workerKey, "", 409)
		bind := func(id string, status int) {
			t.Helper()
			body, err := json.Marshal(map[string]string{"directory": project, "credential_id": id})
			if err != nil {
				t.Fatal(err)
			}
			if got := projectParityRequest(t, client, g.base, "PUT", "/api/projects/app-env/"+variable+"/binding", string(body), "owner", ""); got.code != status {
				t.Fatalf("app binding got status %d, want %d", got.code, status)
			}
			if g.base == goURL && goParityFixtureDir(t) != "" {
				delivery = append(delivery, workerEnvStep{Binding: id, Status: status})
			}
		}
		bind("fixture-other", 404)
		bind("fixture-env", 200)
		env := read(workerKey, "", 200)
		if env[variable] != fixtureValue || env["GITHUB_TOKEN"] != fixtureToken || env["GH_TOKEN"] != fixtureToken || env["GIT_CONFIG_KEY_1"] != "http.https://github.com/.extraHeader" {
			t.Fatal("worker did not receive bound credentials")
		}
		digest := sha256.Sum256([]byte(fixtureKey))
		key := filepath.Join(g.home, "git-identities", "fixture-git", fmt.Sprintf("%x", digest), "id_ed25519")
		data, err := os.ReadFile(key)
		if err != nil || string(data) != fixtureKey || !strings.Contains(env["GIT_SSH_COMMAND"], key) {
			t.Fatal("worker identity key missing or invalid")
		}
		if runtime.GOOS != "windows" {
			info, err := os.Stat(key)
			if err != nil || info.Mode().Perm() != 0600 {
				t.Fatal("worker identity key permissions")
			}
		}
	}
	const app = "/api/projects/apps/sealed-worker"
	body, err := json.Marshal(map[string]string{"directory": project})
	if err != nil {
		t.Fatal(err)
	}
	started := projectParityRequest(t, client, rustURL, "POST", app+"/start", string(body), "owner", "")
	if started.code != 202 && started.code != 200 {
		t.Fatalf("sealed app worker start returned %d", started.code)
	}
	defer projectParityRequest(t, client, rustURL, "POST", app+"/stop", string(body), "owner", "")
	deadline := time.Now().Add(5 * time.Second)
	for time.Now().Before(deadline) {
		res := projectParityRequest(t, client, rustURL, "GET", app+"/logs?directory="+url.QueryEscape(project), "", "owner", "")
		if data, ok := res.body.(map[string]any); ok {
			if log, ok := data["text"].(string); ok && strings.Contains(log, "sealed-worker-ok") {
				recordGoParity(t, "worker-output.json", []string{"sealed-worker-ok"})
				return
			}
		}
		time.Sleep(50 * time.Millisecond)
	}
	t.Fatal("sealed app worker did not report successful credential delivery")
}

func TestRustLibraryGoParity(t *testing.T) {
	root, goHome, rustHome, host, db := projectParityHomes(t)
	parity := newProjectReadRecorder(t, root)
	startLibraryCatalogFixture(t)
	t.Setenv("GH_CONFIG_DIR", filepath.Join(root, "HOME"))
	t.Setenv("GITHUB_TOKEN", "")
	t.Setenv("GH_TOKEN", "")
	for _, home := range []string{goHome, rustHome} {
		t.Setenv("AGENTPACK_HOME", home)
		index, err := indexdb.Open(false)
		if err != nil {
			t.Fatal(err)
		}
		const catalog = `{"plugins":[{"name":"fixture-local","description":"Fixture catalog entry","source":"./plugins/fixture"},{"name":"fixture-external","source":{"repo":"fixtures/example","path":"tools","ref":"v1"}},{"name":"fixture-pinned","source":{"url":"https://github.com/fixtures/pinned.git","path":"./plugins/sub/../pinned","ref":"main","sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}},{"name":"fixture-unsupported","source":{"url":"https://elsewhere.invalid/fixtures/pinned.git"}},{"name":"fixture-traversal","source":"../outside"}]}`
		if home == goHome {
			recordGoParity(t, "catalog-input.json", []string{catalog})
		}
		data, err := json.Marshal(map[string]any{"content": base64.StdEncoding.EncodeToString([]byte(catalog)), "checked_at_unix": time.Now().Unix()})
		if err != nil {
			t.Fatal(err)
		}
		if _, err := index.Exec("INSERT INTO github_metadata(bucket,key,body) VALUES (?,?,?)", []byte("github_file_cache"), []byte("anthropics\x00claude-plugins-official\x00.claude-plugin/marketplace.json"), data); err != nil {
			t.Fatal(err)
		}
		if err := index.Close(); err != nil {
			t.Fatal(err)
		}
	}
	t.Setenv("AGENTPACK_HOME", goHome)
	library, err := registry.New(goHome)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = library.Close() })
	rustLibrary, err := registry.New(rustHome)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = rustLibrary.Close() })
	const packID = "d3333333333333333333333333333333"
	capture := registry.CaptureInput{
		ID: packID, Name: "Delete fixture", SourceNode: "projects-node", Project: "/fixture/library",
		Manifest: []byte("[package]\nname = \"fixture\"\nversion = \"0.0.1\"\n"),
		Lock:     []byte("lockfile_version = 2\n"), CreatedAt: time.Unix(1, 0),
	}
	var revision string
	for _, store := range []*registry.Store{library, rustLibrary} {
		if err := store.ImportPackages([]registry.Package{
			{Module: "github.com/fixture/z", Commit: "123", Kind: "skill", CacheKey: "fixture-z", Name: "Z"},
			{Module: "github.com/fixture/a", Commit: "234", Kind: "plugin", CacheKey: "fixture-a", Name: "A & B"},
		}); err != nil {
			t.Fatal(err)
		}
		_, rev, err := store.Capture(capture)
		if err != nil {
			t.Fatal(err)
		}
		revision = rev.ID
	}
	recordLibrarySeed(t, library.StateStore().Reader, "seed.json", "")
	workspace := filepath.Join(root, "restore\u00a0preview")
	if err := os.Mkdir(workspace, 0700); err != nil {
		t.Fatal(err)
	}
	for _, home := range []string{goHome, rustHome} {
		seedProjectPackageSession(t, home, workspace, time.Now())
	}
	goURL, rustURL := startProjectParity(t, root, goHome, rustHome, host, db, gateway.GatewayOptions{Install: projectParityInstall(goHome), Library: projectartifacts.LibraryOptions{
		Store: library,
		Save: func(ctx context.Context, input projectartifacts.SaveAgentpackInput) (projectartifacts.SavedAgentpack, error) {
			hostname, err := os.Hostname()
			if err != nil {
				return projectartifacts.SavedAgentpack{}, err
			}
			capture, err := registry.ProjectCapture(input.Directory, input.Directory, hostname, input.Mode)
			if err != nil {
				return projectartifacts.SavedAgentpack{}, err
			}
			capture.ID, capture.Name, capture.Label = input.AgentpackID, input.Name, input.Label
			pack, revision, err := library.Capture(capture)
			if err == nil {
				err = library.SetCapture(input.Directory, pack.ID, input.AutoCapture)
			}
			return projectartifacts.SavedAgentpack{Agentpack: pack, Revision: revision}, err
		},
		Preview: func(_ context.Context, id, revision, directory string) (registry.DiffResult, error) {
			_, diff, err := library.Preview(id, revision, directory)
			return diff, err
		},
		Restore: func(_ context.Context, id, revision, directory string, _ bool, preview string) error {
			return library.Restore(id, revision, directory, preview, nil)
		},
		DraftState: func(_ context.Context, draft registry.Draft) (registry.DraftState, error) {
			return library.DraftStateOf(draft, draft.Directory)
		},
	}})
	client := &http.Client{Timeout: 5 * time.Second}
	t.Cleanup(client.CloseIdleConnections)
	parity.path(t, workspace, "$WORKSPACE")
	request := func(t *testing.T, base, method, path, body, cookie, etag string) projectParityResponse {
		t.Helper()
		result := projectParityRequest(t, client, base, method, path, body, cookie, etag)
		if base == goURL {
			parity.observe(t, method, path, body, cookie, result, etag != "")
		}
		return result
	}
	const path = "/api/library/drafts"
	conformance := func(base string) map[string]any {
		t.Helper()
		call := func(method, path, body string, status int) any {
			t.Helper()
			result := request(t, base, method, path, body, "owner", "")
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
	t.Run("package list", func(t *testing.T) {
		const path = "/api/library/packages"
		want := request(t, goURL, "GET", path, "", "member", "")
		got := request(t, rustURL, "GET", path, "", "member", "")
		if want.code != 200 || got.code != 200 || !reflect.DeepEqual(got.body, want.body) || got.etag != want.etag {
			t.Fatalf("Go Library packages %+v, Rust %+v", want, got)
		}
		if packages := got.body.([]any); len(packages) != 2 || packages[0].(map[string]any)["module"] != "github.com/fixture/a" {
			t.Fatalf("invalid Library package order: %+v", packages)
		}
	})
	t.Run("agentpack revisions", func(t *testing.T) {
		for _, path := range []string{"/api/library/agentpacks", "/api/library/agentpacks?include=revisions", "/api/library/agentpacks/" + packID} {
			want := request(t, goURL, "GET", path, "", "member", "")
			got := request(t, rustURL, "GET", path, "", "member", "")
			if want.code != 200 || got.code != 200 || !reflect.DeepEqual(got.body, want.body) || got.etag != want.etag {
				t.Fatalf("%s: Go %+v, Rust %+v", path, want, got)
			}
		}
	})
	t.Run("rename", func(t *testing.T) {
		path := "/api/library/agentpacks/" + packID
		for _, tc := range []struct {
			body   string
			status int
		}{
			{"{\"name\":\"ghp_fixtureonlyabcdefghijklmnopqrst\"}", 400},
			{"{\"name\":\" Renamed & folded \"}", 200},
			{"{\"name\":\"Renamed & folded\"}", 200},
		} {
			want := request(t, goURL, "PATCH", path, tc.body, "owner", "")
			got := request(t, rustURL, "PATCH", path, tc.body, "owner", "")
			if want.code != tc.status || got.code != tc.status || !reflect.DeepEqual(got.body, want.body) {
				t.Fatalf("Go rename %+v, Rust %+v", want, got)
			}
		}
		pack, revisions, err := rustLibrary.Get(packID)
		if err != nil || pack.Name != "Renamed & folded" || len(revisions) != 1 || revisions[0].ID != revision {
			t.Fatalf("Go rejected Rust name revision: %+v, %+v, %v", pack, revisions, err)
		}
		var names int
		if err := rustLibrary.StateStore().Reader.QueryRowContext(t.Context(), "SELECT count(*) FROM registry_names WHERE json_extract(body,'$.agentpack_id')=?", packID).Scan(&names); err != nil || names != 2 {
			t.Fatalf("rename replay recorded a second change: %d, %v", names, err)
		}
	})
	t.Run("restore preview", func(t *testing.T) {
		if os.Getenv("AGENTPACK_RUST_PM") == "" {
			t.Skip("requires pinned PM")
		}
		manifest := filepath.Join(workspace, "agentpack.toml")
		locked := filepath.Join(workspace, "pack.lock")
		if err := os.WriteFile(manifest, capture.Manifest, 0600); err != nil {
			t.Fatal(err)
		}
		const fixtureLock = "lockfile_version = 2\n[[packages]]\nmodule = 'github.com/fixture/old'\ncommit = 'abcd'\ncache_key = 'fixture-old'\nkind = 'skill'\n"
		recordGoParity(t, "workspace.json", []string{string(capture.Manifest), fixtureLock})
		if err := os.WriteFile(locked, []byte(fixtureLock), 0600); err != nil {
			t.Fatal(err)
		}
		path := "/api/library/agentpacks/" + packID + "/revisions/" + revision + "/restore-preview?directory=" + url.QueryEscape(workspace)
		compare := func() map[string]any {
			t.Helper()
			want := request(t, goURL, "GET", path, "", "owner", "")
			got := request(t, rustURL, "GET", path, "", "owner", "")
			if want.code != 200 || got.code != 200 || !reflect.DeepEqual(got.body, want.body) {
				t.Fatalf("Go restore preview %+v, Rust %+v", want, got)
			}
			return got.body.(map[string]any)
		}
		first := compare()
		if !reflect.DeepEqual(first["remove"], []any{"github.com/fixture/old"}) {
			t.Fatalf("restore preview did not remove the old pin: %+v", first)
		}
		if err := os.WriteFile(locked, []byte(fixtureLock+"# edit after review\n"), 0600); err != nil {
			t.Fatal(err)
		}
		if second := compare(); first["preview_digest"] == second["preview_digest"] {
			t.Fatalf("restore preview digest did not change after a file edit: %+v", second)
		}
	})
	t.Run("restore revision", func(t *testing.T) {
		if os.Getenv("AGENTPACK_RUST_PM") == "" {
			t.Skip("requires pinned PM")
		}
		const edited = "name = 'current'\n"
		recordGoParity(t, "manifest.json", []string{edited})
		path := "/api/library/agentpacks/" + packID + "/revisions/" + revision
		for _, base := range []string{goURL, rustURL} {
			name := filepath.Join(workspace, "agentpack.toml")
			if err := os.WriteFile(name, []byte(edited), 0600); err != nil {
				t.Fatal(err)
			}
			got := request(t, base, "GET", path+"/restore-preview?directory="+url.QueryEscape(workspace), "", "owner", "")
			if got.code != 200 {
				t.Fatalf("restore preview: %+v", got)
			}
			restore := func(digest string, status int) {
				t.Helper()
				body, err := json.Marshal(map[string]any{"directory": workspace, "restart": false, "preview_digest": digest})
				if err != nil {
					t.Fatal(err)
				}
				result := request(t, base, "POST", path+"/restore", string(body), "owner", "")
				if result.code != status || status == 200 && !reflect.DeepEqual(result.body, map[string]any{"restored": true}) {
					t.Fatalf("restore: %+v", result)
				}
			}
			restore("stale", 409)
			data, err := os.ReadFile(name)
			if err != nil || string(data) != edited {
				t.Fatalf("stale restore changed the revision: %v", err)
			}
			restore(got.body.(map[string]any)["preview_digest"].(string), 200)
			data, err = os.ReadFile(name)
			if err != nil || !strings.Contains(string(data), "fixture") {
				t.Fatalf("snapshot was not restored: %v", err)
			}
		}
	})
	t.Run("capture redacts local values", func(t *testing.T) {
		if os.Getenv("AGENTPACK_RUST_PM") == "" {
			t.Skip("requires pinned PM")
		}
		const authored = "name = 'fixture'\n[mcp.servers.fixture]\ncommand = 'tool-fixture'\nargs = ['--token', 'synthetic-argument']\n[mcp.servers.fixture.env]\nPRIVATE = 'synthetic-env'\n"
		recordGoParity(t, "manifest.json", []string{authored})
		if err := os.WriteFile(filepath.Join(workspace, "agentpack.toml"), []byte(authored), 0600); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(workspace, "pack.lock"), []byte("lockfile_version = 2\n"), 0600); err != nil {
			t.Fatal(err)
		}
		const id = "a7333333333333333333333333333333"
		body, err := json.Marshal(projectartifacts.SaveAgentpackInput{Directory: workspace, Name: "Capture fixture", AgentpackID: id, AutoCapture: true})
		if err != nil {
			t.Fatal(err)
		}
		var manifests []map[string]any
		for i, base := range []string{goURL, rustURL} {
			res := request(t, base, "POST", "/api/library/agentpacks", string(body), "owner", "")
			if res.code != 200 {
				t.Fatalf("capture: %+v", res)
			}
			store := []*registry.Store{library, rustLibrary}[i]
			pack, revisions, err := store.Get(id)
			if err != nil || len(revisions) != 1 || pack.Name != "Capture fixture" {
				t.Fatalf("Go rejected capture: %+v, %+v, %v", pack, revisions, err)
			}
			revision := revisions[0]
			if revision.ID != res.body.(map[string]any)["revision"].(map[string]any)["id"] || !revision.NeedsLocalConfiguration || strings.Contains(revision.Manifest, "synthetic-") {
				t.Fatal("public revision retained a local value or differed from its response")
			}
			var manifestValue map[string]any
			if err := toml.Unmarshal([]byte(revision.Manifest), &manifestValue); err != nil {
				t.Fatal(err)
			}
			manifests = append(manifests, manifestValue)
			var local string
			if err := store.StateStore().Reader.QueryRowContext(t.Context(), "SELECT body FROM registry_bindings WHERE revision_id=?", revision.ID).Scan(&local); err != nil || !strings.Contains(local, "synthetic-env") || !strings.Contains(local, "synthetic-argument") {
				t.Fatalf("capture omitted local restoration bindings: %v", err)
			}
			repeat := request(t, base, "POST", "/api/library/agentpacks", string(body), "owner", "")
			if repeat.code != 200 || repeat.body.(map[string]any)["revision"].(map[string]any)["id"] != revision.ID {
				t.Fatalf("identical capture was not idempotent: %d", repeat.code)
			}
		}
		if !reflect.DeepEqual(manifests[0], manifests[1]) {
			t.Fatal("normalized snapshots differ")
		}
	})
	var savedOffer string
	t.Run("save project artifacts", func(t *testing.T) {
		if os.Getenv("AGENTPACK_RUST_PM") == "" {
			t.Skip("requires pinned PM")
		}
		checkout := filepath.Join(root, "artifact-checkout")
		for name, data := range map[string]string{
			".claude/skills/build/SKILL.md":   "# Build\n\n[script](bin/run.sh) and [docs](https://example.test/)\n",
			".claude/skills/build/bin/run.sh": "#!/bin/sh\n",
			".claude/commands/ops/check.md":   "Claude",
			".agents/commands/ops/check.md":   "Agents",
			".agents/agents/reviewer.md":      "[missing][ref]\n\n[ref]: ../missing.md\n",
		} {
			file := filepath.Join(checkout, filepath.FromSlash(name))
			if err := os.MkdirAll(filepath.Dir(file), 0700); err != nil {
				t.Fatal(err)
			}
			mode := os.FileMode(0600)
			if strings.HasSuffix(name, ".sh") {
				mode = 0700
			}
			if err := os.WriteFile(file, []byte(data), mode); err != nil {
				t.Fatal(err)
			}
		}
		if parity != nil {
			recordGoParity(t, "artifact-files.json", captureStagingReplayTree(t, checkout, "artifact-checkout", strings.NewReplacer()))
		}
		cmd := exec.CommandContext(t.Context(), "git", "init", "-q")
		cmd.Dir = checkout
		if out, err := cmd.CombinedOutput(); err != nil {
			t.Fatalf("git init: %v %s", err, out)
		}
		identity, err := network.FolderIdentity(checkout)
		if err != nil {
			t.Fatal(err)
		}
		for _, store := range []*registry.Store{library, rustLibrary} {
			if err := session.UpsertSession(t.Context(), store.StateStore().DB, session.SessionInfo{ID: "library-author-fixture", Directory: checkout, FolderID: identity, Harness: "codex", Mode: "default", Transport: "acp", NodeID: "projects-node", LastUsed: time.Now(), StartedAt: time.Now()}); err != nil {
				t.Fatal(err)
			}
		}
		const catalog = "/api/library/packages"
		path := "/api/projects/artifacts?directory=" + url.QueryEscape(checkout)
		want := request(t, goURL, "GET", path, "", "owner", "")
		got := request(t, rustURL, "GET", path, "", "owner", "")
		if want.code != 200 || got.code != 200 || !reflect.DeepEqual(want.body, got.body) {
			t.Fatalf("artifact inventory: Go %+v, Rust %+v", want, got)
		}
		var contentHash string
		for _, item := range got.body.(map[string]any)["items"].([]any) {
			if fields := item.(map[string]any); fields["id"] == "skill:build" {
				contentHash, _ = fields["content_hash"].(string)
			}
		}
		if contentHash == "" {
			t.Fatal("saveable skill was missing")
		}
		if err := os.WriteFile(filepath.Join(checkout, "agentpack.toml"), []byte("name = 'artifact-fixture'\n[modes.review]\nbase = 'all'\n"), 0600); err != nil {
			t.Fatal(err)
		}
		for _, args := range [][]string{{"add", "--", ".claude/skills/build", "agentpack.toml"}, {"-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "Track artifact fixture"}} {
			cmd := exec.CommandContext(t.Context(), "git", args...)
			cmd.Dir = checkout
			if out, err := cmd.CombinedOutput(); err != nil {
				t.Fatalf("git %v: %v %s", args, err, out)
			}
		}
		input := map[string]any{"directory": checkout, "name": "move-fixture", "operation_id": strings.Repeat("d", 32), "items": []map[string]string{{"id": "skill:build", "content_hash": contentHash}}}
		t.Run("extract_preview", func(t *testing.T) {
			body, err := json.Marshal(input)
			if err != nil {
				t.Fatal(err)
			}
			var previews []any
			for _, base := range []string{goURL, rustURL} {
				result := request(t, base, "POST", "/api/projects/artifacts/extract", string(body), "owner", "")
				if result.code != 200 {
					t.Fatalf("artifact move preview: %+v", result)
				}
				value := result.body.(map[string]any)
				digest, _ := value["preview_digest"].(string)
				if len(digest) != 64 || !reflect.DeepEqual(value["modes"], []any{"default", "review"}) {
					t.Fatal("move preview omitted digest or named mode")
				}
				delete(value, "preview_digest")
				previews = append(previews, value)
			}
			if !reflect.DeepEqual(previews[0], previews[1]) {
				t.Fatalf("move previews: Go %+v, Rust %+v", previews[0], previews[1])
			}
		})
		t.Run("missing_put_back_receipt", func(t *testing.T) {
			missing, err := json.Marshal(map[string]string{"directory": checkout, "operation_id": strings.Repeat("e", 32), "receipt": strings.Repeat("f", 32)})
			if err != nil {
				t.Fatal(err)
			}
			for _, base := range []string{goURL, rustURL} {
				if result := request(t, base, "POST", "/api/projects/artifacts/put-back", string(missing), "owner", ""); result.code != 404 {
					t.Fatalf("missing move receipt: %+v", result)
				}
			}
		})
		body, err := json.Marshal(map[string]any{"directory": checkout, "name": "build-fixture", "operation_id": "cccccccc-cccc-cccc-cccc-cccccccccccc", "items": []map[string]string{{"id": "skill:build", "content_hash": contentHash}}})
		if err != nil {
			t.Fatal(err)
		}
		commits := []string{}
		var goOffer registry.SavedPackage
		for i, base := range []string{goURL, rustURL} {
			if denied := request(t, base, "POST", catalog, string(body), "member", ""); denied.code != 404 {
				t.Fatalf("member can save Library package: %+v", denied)
			}
			first := request(t, base, "POST", catalog, string(body), "owner", "")
			second := request(t, base, "POST", catalog, string(body), "owner", "")
			if first.code != 200 || second.code != 200 || !reflect.DeepEqual(first.body, second.body) {
				t.Fatalf("%s saved package authoring and replay: %+v, %+v", []string{"Go", "Rust"}[i], first, second)
			}
			offer := first.body.(map[string]any)
			store := []*registry.Store{library, rustLibrary}[i]
			offers, err := store.SavedHeads()
			if err != nil || len(offers) != 1 || offers[0].ID != offer["id"] || offers[0].Commit != offer["commit"] || offers[0].ContentHash != offer["content_hash"] {
				t.Fatalf("Go rejected authored package objects: %+v, %v", offers, err)
			}
			if _, err := store.LookupSavedPackage(offers[0].ID, offers[0].Commit, true); err != nil {
				t.Fatalf("Go could not reopen authored pin: %v", err)
			}
			commits = append(commits, offers[0].Commit)
			installHere, err := json.Marshal(map[string]any{"spec": offers[0].Spec, "directory": checkout, "restart": false})
			if err != nil {
				t.Fatal(err)
			}
			if collision := projectParityRequest(t, client, base, "POST", "/api/packages", string(installHere), "owner", ""); collision.code != 409 || collision.body.(map[string]any)["code"] != "source_conflict" {
				t.Fatalf("installing a package over an authored item: %+v", collision)
			}
			if base == goURL {
				goOffer = offers[0]
				if parity != nil {
					recordLibrarySeed(t, library.StateStore().Reader, "saved-seed.json", goOffer.ID, goOffer.Commit)
				}
			}
			if base == rustURL {
				install, err := json.Marshal(map[string]any{"spec": offers[0].Spec, "directory": workspace, "restart": false})
				if err != nil {
					t.Fatal(err)
				}
				if result := request(t, base, "POST", "/api/packages", string(install), "owner", ""); result.code != 200 {
					t.Fatalf("install authored package: %+v", result)
				}
				locked, err := lockfile.LoadFromPath(filepath.Join(workspace, "pack.lock"))
				if err != nil || len(locked.Packages) != 1 || locked.Packages[0].Commit != offers[0].Commit || locked.Packages[0].ContentHash != offers[0].ContentHash {
					t.Fatalf("installed Library package pin: %+v, %v", locked.Packages, err)
				}
			}
		}
		if commits[0] != commits[1] {
			t.Fatalf("Go and Rust package tree objects differ: %v", commits)
		}
		savedOffer = "build-fixture"
		t.Run("go_receipt_put_back_preview", func(t *testing.T) {
			// Use a completed receipt with the saved Go pin and the original Git index entries.
			selection := ".claude/skills/build"
			files := []string{selection + "/SKILL.md", selection + "/bin/run.sh"}
			git := func(args ...string) string {
				t.Helper()
				cmd := exec.CommandContext(t.Context(), "git", args...)
				cmd.Dir = checkout
				out, err := cmd.CombinedOutput()
				if err != nil {
					t.Fatalf("git %v: %v %s", args, err, out)
				}
				return string(out)
			}
			index := git("ls-files", "--stage", "-z", "--", selection)
			git("rm", "-r", "--", selection)
			pin := cache.LibraryPackage(goOffer.ID, goOffer.Commit, goOffer.Name, goOffer.ContentHash)
			pin.Direct = true
			if err := manifest.AppendDependencyPin(checkout, pin.Module, pin.Commit); err != nil {
				t.Fatal(err)
			}
			if err := (lockfile.PackLock{Packages: []lockfile.Package{pin}}).Save(checkout); err != nil {
				t.Fatal(err)
			}
			receipt := strings.Repeat("d", 32)
			data, err := json.Marshal(map[string]any{
				"Version": 1, "Directory": map[string]any{"Root": checkout, "Checkout": checkout, "Identity": fmt.Sprintf("%x", sha256.Sum256([]byte(checkout+"\x00"+identity)))},
				"Operation": receipt, "Receipt": receipt, "Phase": "done", "Returning": false, "IndexBefore": index, "Package": goOffer,
				"Files": []map[string]any{{"path": files[0], "source": "skills/build/SKILL.md", "mode": 0600}, {"path": files[1], "source": "skills/build/bin/run.sh", "mode": 0700}},
				"Items": []registry.SavedPackageItem{{ID: "skill:build", Paths: []string{selection}, ContentHash: contentHash}},
			})
			if err != nil {
				t.Fatal(err)
			}
			if parity != nil {
				normalize := strings.NewReplacer(checkout, "$CHECKOUT", fmt.Sprintf("%x", sha256.Sum256([]byte(checkout+"\x00"+identity))), "$IDENTITY")
				files := []string{normalize.Replace(string(data))}
				for _, name := range []string{"agentpack.toml", "pack.lock"} {
					bytes, err := os.ReadFile(filepath.Join(checkout, name))
					if err != nil {
						t.Fatal(err)
					}
					files = append(files, string(bytes))
				}
				recordGoParity(t, "receipt.json", files)
			}

			for _, store := range []*registry.Store{library, rustLibrary} {
				dir := store.ArtifactTransactions(checkout)
				if err := os.MkdirAll(dir, 0700); err != nil {
					t.Fatal(err)
				}
				if err := os.WriteFile(filepath.Join(dir, receipt+".json"), data, 0600); err != nil {
					t.Fatal(err)
				}
			}
			body, err := json.Marshal(map[string]string{"directory": checkout, "operation_id": strings.Repeat("e", 32), "receipt": receipt})
			if err != nil {
				t.Fatal(err)
			}
			var reviews []any
			for _, base := range []string{goURL, rustURL} {
				review := request(t, base, "POST", "/api/projects/artifacts/put-back", string(body), "owner", "")
				if review.code != 200 {
					t.Fatalf("put-back preview from %s: %+v", base, review)
				}
				result := review.body.(map[string]any)
				delete(result, "preview_digest")
				reviews = append(reviews, result)
			}
			if !reflect.DeepEqual(reviews[0], reviews[1]) {
				t.Fatalf("reviewing one receipt yielded different results: %+v", reviews)
			}
		})
	})
	t.Run("draft review", func(t *testing.T) {
		if os.Getenv("AGENTPACK_RUST_PM") == "" {
			t.Skip("requires pinned PM")
		}
		for _, home := range []string{goHome, rustHome} {
			if err := os.MkdirAll(filepath.Join(home, "cache", "fixture-a"), 0700); err != nil {
				t.Fatal(err)
			}
		}
		if err := os.WriteFile(filepath.Join(workspace, "pack.lock"), []byte("lockfile_version = 2\n"), 0600); err != nil {
			t.Fatal(err)
		}
		identity, err := network.FolderIdentity(workspace)
		if err != nil {
			t.Fatal(err)
		}
		for _, tc := range []struct {
			name, folder, item, holder, reason string
			node                               string
			pins                               map[string]registry.PackagePin
			ready                              bool
		}{
			{name: "ready", folder: identity, reason: "ready for review", ready: true},
			{name: "changed_folder", folder: "changed", reason: "destination folder changed"},
			{name: "changed_pins", folder: identity, reason: "destination pins changed; review the refreshed diff", ready: true, pins: map[string]registry.PackagePin{"fixture-old": {Commit: "gone", CacheKey: "fixture-old"}}},
			{name: "missing_cached_package", folder: identity, item: "github.com/fixture/a@234", holder: "other-node", reason: "exact package bytes are available only on other-node"},
			{name: "offline_destination", folder: identity, node: "offline-node", holder: "other-node", reason: "machine is offline; exact package bytes are available on other-node"},
		} {
			t.Run(tc.name, func(t *testing.T) {
				var reviews, states []any
				for _, base := range []string{goURL, rustURL} {
					item := tc.item
					if item == "" {
						item = "github.com/fixture/install@" + strings.Repeat("a", 40)
					}
					node := tc.node
					if node == "" {
						node = "local"
					}
					input := registry.DraftInput{Item: item, Node: node, Directory: workspace, Reason: "fixture", FolderIdentity: tc.folder, ExpectedPins: tc.pins, NeededHolder: tc.holder}
					body, err := json.Marshal(input)
					if err != nil {
						t.Fatal(err)
					}
					created := request(t, base, "POST", path, string(body), "owner", "")
					if created.code != 200 {
						t.Fatalf("create draft: %+v", created)
					}
					id := created.body.(map[string]any)["id"].(string)
					body, err = json.Marshal(created.body)
					if err != nil {
						t.Fatal(err)
					}
					state := request(t, base, "POST", "/api/library/draft-state", string(body), "owner", "")
					if state.code != 200 {
						t.Fatalf("draft state: %+v", state)
					}
					states = append(states, state.body)
					review := request(t, base, "POST", path+"/"+id+"/review", "", "owner", "")
					if review.code != 200 {
						t.Fatalf("review: %+v", review)
					}
					value := review.body.(map[string]any)
					delete(value, "draft")
					if value["ready"] != tc.ready || value["reason"] != tc.reason {
						t.Fatalf("unexpected review result: %+v", value)
					}
					reviews = append(reviews, value)
				}
				if !reflect.DeepEqual(reviews[0], reviews[1]) || !reflect.DeepEqual(states[0], states[1]) {
					t.Fatalf("draft parity reviews=%+v states=%+v", reviews, states)
				}
			})
		}
	})
	t.Run("catalog", func(t *testing.T) {
		const path = "/api/library/catalog?q=fixture"
		for _, account := range []string{"owner", "member"} {
			var values []any
			for _, base := range []string{goURL, rustURL} {
				response := request(t, base, "GET", path, "", account, "")
				if response.code != 200 {
					t.Fatalf("catalog: %+v", response)
				}
				body := response.body.(map[string]any)
				var official, servers []any
				var savedNames []string
				for _, item := range body["items"].([]any) {
					entry := item.(map[string]any)
					switch entry["source"] {
					case "claude-plugins-official":
						official = append(official, item)
					case "Library":
						savedNames = append(savedNames, entry["name"].(string))
					case "MCP Registry":
						servers = append(servers, item)
					}
				}
				if len(official) != 3 {
					t.Fatalf("catalog was not read from the offline fixture: %+v", body["sources"])
				}
				if account == "owner" && savedOffer != "" && !reflect.DeepEqual(savedNames, []string{savedOffer}) || account == "member" && len(savedNames) != 0 {
					t.Fatalf("catalog exposed the wrong saved offers: %v", savedNames)
				}
				sources := body["sources"].([]any)
				if account == "owner" && len(sources) != 3 || account == "member" && len(sources) != 2 {
					t.Fatalf("catalog source access: %+v", sources)
				}
				registry := sources[len(sources)-1].(map[string]any)
				if registry["name"] != "MCP Registry" || registry["count"] != float64(1) || registry["error"] != nil || len(servers) != 1 {
					t.Fatalf("Registry source did not return the supported server: %+v", registry)
				}
				if command := servers[0].(map[string]any)["command"]; command != "agentpack mcp add docs --url 'https://fixture.invalid/mcp?team=docs&region=local' --type http" {
					t.Fatalf("catalog copied the wrong command: %s", command)
				}
				values = append(values, append(official, servers...))
			}
			if !reflect.DeepEqual(values[0], values[1]) {
				t.Fatalf("catalog offers: Go %+v, Rust %+v", values[0], values[1])
			}
		}
		head, ahead := strings.Repeat("a", 40), strings.Repeat("b", 40)
		latest, err := json.Marshal(map[string]any{"owner": "fixtures", "repo": "pinned", "path": "plugins/pinned", "pins": []string{ahead, head, head, "invalid"}})
		if err != nil {
			t.Fatal(err)
		}
		for _, base := range []string{goURL, rustURL} {
			response := request(t, base, "POST", "/api/library/latest", string(latest), "member", "")
			want := map[string]any{"commit": head, "current": []any{head, ahead}, "exact": true, "committed_at": "2025-01-02T03:04:05Z"}
			if response.code != 200 || !reflect.DeepEqual(response.body, want) {
				t.Fatalf("latest package lookup: %+v", response)
			}
			offline := request(t, base, "GET", "/api/library/catalog?q=offline", "", "member", "")
			if offline.code != 200 {
				t.Fatalf("offline catalog: %+v", offline)
			}
			registry := offline.body.(map[string]any)["sources"].([]any)[1].(map[string]any)
			if registry["name"] != "MCP Registry" || registry["count"] != float64(0) || registry["error"] != "MCP Registry: 503 Service Unavailable" {
				t.Fatalf("catalog lost its offline source status: %+v", registry)
			}
			fallback := request(t, base, "POST", "/api/library/latest", `{"owner":"fixtures","repo":"fallback","path":"skill"}`, "member", "")
			if fallback.code != 200 || !reflect.DeepEqual(fallback.body, map[string]any{"commit": strings.Repeat("d", 40), "current": []any{}, "exact": false}) {
				t.Fatalf("latest Git fallback: %+v", fallback)
			}
			if response := request(t, base, "POST", "/api/library/latest", `{"owner":"../unsafe","repo":"fixture"}`, "member", ""); response.code != 500 {
				t.Fatalf("invalid latest lookup: %+v", response)
			}
		}
	})
	t.Run("resolve conflict", func(t *testing.T) {
		if os.Getenv("AGENTPACK_RUST_PM") == "" {
			t.Skip("requires pinned PM")
		}
		const id = "ccc33333333333333333333333333333"
		var heads []string
		for _, store := range []*registry.Store{library, rustLibrary} {
			inputs := registry.CaptureInput{ID: id, Name: "Conflict fixture", Project: "/fixture/conflict", SourceNode: "projects-node", Manifest: []byte("name = 'base'\n"), Lock: []byte("lockfile_version = 2\n"), CreatedAt: time.Unix(1, 0)}
			_, base, err := store.Capture(inputs)
			if err != nil {
				t.Fatal(err)
			}
			inputs.ParentIDs = []string{base.ID}
			heads = nil
			for i, name := range []string{"first", "second"} {
				inputs.Manifest = []byte("name = '" + name + "'\n")
				inputs.CreatedAt = time.Unix(int64(i)+2, 0)
				_, revision, err := store.Capture(inputs)
				if err != nil {
					t.Fatal(err)
				}
				heads = append(heads, revision.ID)
			}
		}
		recordLibrarySeed(t, library.StateStore().Reader, "seed.json", id)
		path := "/api/library/agentpacks/" + id
		want := request(t, goURL, "GET", path+"/conflict", "", "owner", "")
		got := request(t, rustURL, "GET", path+"/conflict", "", "owner", "")
		if want.code != 200 || got.code != 200 || !reflect.DeepEqual(want.body, got.body) {
			t.Fatalf("conflict review Go %+v, Rust %+v", want, got)
		}
		incomplete, err := json.Marshal(map[string]any{"heads": heads})
		if err != nil {
			t.Fatal(err)
		}
		for _, base := range []string{goURL, rustURL} {
			if missing := projectParityRequest(t, client, base, "POST", path+"/resolve", string(incomplete), "owner", ""); missing.code != 400 || missing.body != "choose a version for name\n" {
				t.Fatalf("missing resolution choice: %+v", missing)
			}
		}
		body, err := json.Marshal(map[string]any{"heads": heads, "choices": map[string]string{"manifest:name": heads[1]}})
		if err != nil {
			t.Fatal(err)
		}
		for i, base := range []string{goURL, rustURL} {
			result := request(t, base, "POST", path+"/resolve", string(body), "owner", "")
			if result.code != 200 {
				t.Fatalf("resolve: %+v", result)
			}
			store := []*registry.Store{library, rustLibrary}[i]
			pack, revisions, err := store.Get(id)
			if err != nil || len(pack.Heads) != 1 || len(revisions) != 4 || !strings.Contains(revisions[3].Manifest, "second") || revisions[3].Label != "Resolved conflict" {
				t.Fatalf("resolved pack: %+v, %v", pack, err)
			}
		}
	})
	t.Run("revision deletion", func(t *testing.T) {
		path := "/api/library/agentpacks/" + packID
		var bodies []any
		for i, base := range []string{goURL, rustURL} {
			res := request(t, base, "DELETE", path, "", "owner", "")
			if res.code != 200 {
				t.Fatalf("delete agentpack: %+v", res)
			}
			body := res.body.(map[string]any)
			if body["agentpack_id"] != packID || !reflect.DeepEqual(body["revisions"], []any{revision}) {
				t.Fatalf("invalid tombstone: %+v", body)
			}
			store := []*registry.Store{library, rustLibrary}[i]
			if deleted, err := store.AgentpackDeleted(packID); err != nil || !deleted {
				t.Fatalf("Go rejected tombstone: %v, %v", deleted, err)
			}
			if repeated := request(t, base, "DELETE", path, "", "owner", ""); repeated.code != 404 {
				t.Fatalf("delete agentpack twice: %+v", repeated)
			}
			delete(body, "created_at")
			delete(body, "id")
			bodies = append(bodies, body)
		}
		if !reflect.DeepEqual(bodies[0], bodies[1]) {
			t.Fatalf("Go and Rust tombstone responses differ: %+v", bodies)
		}
	})
	t.Run("artifact_move_apply", func(t *testing.T) {
		if os.Getenv("AGENTPACK_RUST_PM") == "" {
			t.Skip("requires pinned PM and harnesses")
		}
		provider := t.TempDir()
		if err := os.WriteFile(filepath.Join(provider, "SKILL.md"), []byte("---\nname: companion\ndescription: Already installed\n---\nBody\n"), 0644); err != nil {
			t.Fatal(err)
		}
		declaredRoot := t.TempDir()
		for name, data := range map[string]string{
			".claude-plugin/plugin.json":          "{\"name\":\"declared\",\"commands\":\"extra/*\"}",
			"extra/bucket/team/review-fixture.md": "# Provider command\n",
		} {
			if err := os.MkdirAll(filepath.Dir(filepath.Join(declaredRoot, name)), 0700); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(filepath.Join(declaredRoot, name), []byte(data), 0600); err != nil {
				t.Fatal(err)
			}
		}
		var companion, declaredPin lockfile.Package
		for _, home := range []string{rustHome, goHome} {
			t.Setenv("AGENTPACK_HOME", home)
			key, commit, _, content, err := cache.CopyPackageDirToCache(provider, "artifact-move:companion")
			if err != nil {
				t.Fatal(err)
			}
			companion = lockfile.Package{Module: "companion", Kind: lockfile.PackageSkill, Owner: "path", Repo: "companion",
				URL: cache.FileURL(provider), Commit: commit, CacheKey: key, ContentHash: content}
			key, commit, _, content, err = cache.CopyPackageDirToCache(declaredRoot, "artifact-move:declared")
			if err != nil {
				t.Fatal(err)
			}
			declaredPin = lockfile.Package{Module: "declared", Kind: lockfile.PackagePlugin, Owner: "path", Repo: "declared", URL: cache.FileURL(declaredRoot), Commit: commit, CacheKey: key, ContentHash: content}
		}
		if parity != nil {
			installed := filepath.Join(goHome, "cache", companion.CacheKey)
			if fi, err := os.Stat(installed); err != nil || !fi.IsDir() {
				t.Fatalf("companion cache: %v", err)
			}
			files := captureStagingReplayTree(t, installed, filepath.Join("cache", companion.CacheKey), strings.NewReplacer())
			files = append(files, captureStagingReplayTree(t, filepath.Join(goHome, "cache", declaredPin.CacheKey), filepath.Join("cache", declaredPin.CacheKey), strings.NewReplacer())...)
			recordGoParity(t, "cache.json", files)
			recordGoParity(t, "provider.json", captureStagingReplayTree(t, provider, "provider", strings.NewReplacer()))
			recordGoParity(t, "declared.json", captureStagingReplayTree(t, declaredRoot, "declared", strings.NewReplacer()))
			parity.names = append(parity.names, cache.FileURL(provider), "file://$PROVIDER", provider, "$PROVIDER", cache.FileURL(declaredRoot), "file://$DECLARED", declaredRoot, "$DECLARED")
		}
		publicationClient := &http.Client{Timeout: 15 * time.Second}
		var projected [2]map[string]string
		var returned [2]map[string]string
		t.Cleanup(func() {
			if projected[0] != nil && projected[1] != nil && (!reflect.DeepEqual(projected[0], projected[1]) || !reflect.DeepEqual(returned[0], returned[1])) {
				t.Errorf("Go and Rust command/agent stages differ\nextract Go: %v\nextract Rust: %v\nput-back Go: %v\nput-back Rust: %v", projected[0], projected[1], returned[0], returned[1])
			}
		})
		for i, tc := range []struct {
			name, base, home string
			store            *registry.Store
		}{{"go", goURL, goHome, library}, {"rust", rustURL, rustHome, rustLibrary}} {
			t.Run(tc.name, func(t *testing.T) {
				t.Parallel()
				checkout := filepath.Join(root, "move-"+tc.name)
				const skill = ".agents/skills/build/SKILL.md"
				const script = ".agents/skills/build/bin/run.sh"
				const command = ".agents/commands/team/review-fixture.md"
				const agent = ".agents/agents/team/check-fixture.md"
				const commandText = "---\nname: review-fixture\ndescription: Review the fixture\nallowed-tools: [Read, Grep]\nargument-hint: [path] [--strict]\nmodel: fixture/review\n---\n\nReview it carefully\n"
				const agentText = "---\nname: check-fixture\ndescription: Check the fixture\ntools: [Read, Grep]\ndisallowedTools: [Grep]\nmodel: fixture/review\ncolor: blue\n---\n\nCheck it carefully\n"
				const keep = ".agents/skills/keep/SKILL.md"
				const rule = "---\ndescription: Fixture rule\nalwaysApply: false\n---\nUse the fixture.\n"
				const hook = `{"hooks":{"PostToolUse":[{"matcher":"Read","hooks":[{"type":"command","command":"true"}]}]}}`
				const nativeHooks = `{"hooks":{"PostToolUse":[{"matcher":"Read","hooks":[{"type":"command","command":"echo workspace-codex-hook"}]}]}}`
				codexConfig := fmt.Sprintf("model = \"fixture-native-codex\"\nsqlite_home = %q\ncli_auth_credentials_store = \"file\"\nmcp_oauth_credentials_store = \"file\"\n", filepath.Join(checkout, "fixture-codex-sqlite"))
				const claudeSettings = `{"model":"fixture-native-claude"}`
				const definition = `name = "move-fixture"
[modes.review]
base = "all"
disable = [".agents:skills/keep/SKILL.md", "package-path:companion:SKILL.md", "mcp:checks", ".agents:mcp.json"]
[modes.minimal]
base = "none"
enable = [".agents:skills/keep/SKILL.md", "mcp:checks", "mcp:local-checks", ".agents:mcp.json"]
[mcp.servers.checks]
command = "/fixture/bin/checks"
`
				const skillText = "---\nname: build\ndescription: Build the fixture\nmodel: fixture/review\nallowed-tools: [Read]\n---\n\n[helper](bin/run.sh)\n"
				if err := os.MkdirAll(filepath.Dir(filepath.Join(checkout, script)), 0700); err != nil {
					t.Fatal(err)
				}
				for path, data := range map[string]string{skill: skillText, command: commandText, agent: agentText, script: "#!/bin/sh\n", keep: "# Keep this skill\n", ".agents/mcp.json": `{"mcpServers":{"local-checks":{"command":"/fixture/bin/local-checks"}}}`, "unrelated": "original", "agentpack.toml": definition, ".agents/CLAUDE.md": "# Claude fixture\n", ".agents/AGENTS.md": "# Codex fixture\n", ".agents/rules/team/style.mdc": rule, ".agents/hooks/hooks.json": hook, ".agents/codex/config.toml": codexConfig, ".agents/codex/hooks.json": nativeHooks, ".agents/claude/settings.json": claudeSettings, ".agents/claude/output-styles/concise.md": "# Concise fixture\n"} {
					mode := os.FileMode(0600)
					if path == script {
						mode = 0755
					}
					if err := os.MkdirAll(filepath.Dir(filepath.Join(checkout, path)), 0700); err != nil {
						t.Fatal(err)
					}
					if err := os.WriteFile(filepath.Join(checkout, path), []byte(data), mode); err != nil {
						t.Fatal(err)
					}
				}
				if tc.name == "go" && parity != nil {
					recordGoParity(t, "files.json", captureStagingReplayTree(t, checkout, "move-go", strings.NewReplacer(checkout, "$ROOT/move-go")))
				}
				before := lockfile.EmptyForProject(checkout)
				before.Packages = []lockfile.Package{companion}
				lock, err := before.SaveBytes(checkout)
				if err != nil {
					t.Fatal(err)
				}
				if err := os.WriteFile(paths.LockPath(checkout), lock, 0600); err != nil {
					t.Fatal(err)
				}
				git := func(args ...string) string {
					t.Helper()
					cmd := exec.CommandContext(t.Context(), "git", args...)
					cmd.Dir = checkout
					out, err := cmd.CombinedOutput()
					if err != nil {
						t.Fatalf("git %v: %v %s", args, err, out)
					}
					return string(out)
				}
				git("init", "-q")
				git("add", ".")
				git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "Track skill")
				if err := os.WriteFile(filepath.Join(checkout, "unrelated"), []byte("staged"), 0600); err != nil {
					t.Fatal(err)
				}
				git("add", "unrelated")
				original := git("ls-files", "--stage", "-z")
				identity, err := network.FolderIdentity(checkout)
				if err != nil {
					t.Fatal(err)
				}
				if err := session.UpsertSession(t.Context(), tc.store.StateStore().DB, session.SessionInfo{ID: "move-" + tc.name, Directory: checkout, FolderID: identity, Harness: "codex", Mode: "default", Transport: "acp", NodeID: "projects-node", LastUsed: time.Now(), EndedAt: time.Unix(1, 0)}); err != nil {
					t.Fatal(err)
				}
				inventory := request(t, tc.base, "GET", "/api/projects/artifacts?directory="+url.QueryEscape(checkout), "", "owner", "")
				if inventory.code != 200 {
					t.Fatalf("inventory: %+v", inventory)
				}
				items := inventory.body.(map[string]any)["items"].([]any)
				if len(items) != 4 {
					t.Fatalf("inventory: %+v", inventory)
				}
				post := func(path string, body map[string]any) map[string]any {
					t.Helper()
					encoded, err := json.Marshal(body)
					if err != nil {
						t.Fatal(err)
					}
					res := projectParityRequest(t, publicationClient, tc.base, "POST", "/api/projects/artifacts/"+path, string(encoded), "owner", "")
					if tc.name == "go" {
						parity.observe(t, "POST", "/api/projects/artifacts/"+path, string(encoded), "owner", res, false)
					}
					if res.code != 200 {
						t.Fatalf("%s: %+v", path, res)
					}
					return res.body.(map[string]any)
				}
				op := fmt.Sprintf("%032x", i+20)
				selection := make([]map[string]any, 0, len(items))
				for _, value := range items {
					item := value.(map[string]any)
					if item["id"] == "skill:keep" {
						continue
					}
					selection = append(selection, map[string]any{"id": item["id"], "content_hash": item["content_hash"]})
				}
				extract := map[string]any{"directory": checkout, "operation_id": op, "name": "extract-" + tc.name, "items": selection}
				before.Packages[0].Repo = "build"
				before.Packages = append(before.Packages, declaredPin)
				competing, err := before.SaveBytes(checkout)
				if err != nil {
					t.Fatal(err)
				}
				if err := os.WriteFile(paths.LockPath(checkout), competing, 0600); err != nil {
					t.Fatal(err)
				}
				declared := request(t, tc.base, "GET", "/api/projects/artifacts?directory="+url.QueryEscape(checkout), "", "owner", "")
				if declared.code != 200 {
					t.Fatalf("list duplicate: %+v", declared)
				}
				var matched, declaredMatch bool
				for _, value := range declared.body.(map[string]any)["items"].([]any) {
					item := value.(map[string]any)
					if item["id"] == "skill:build" {
						matched = reflect.DeepEqual(item["duplicates"], []any{map[string]any{"module": "companion", "commit": companion.Commit, "match": "name_collision"}})
					}
					if item["id"] == "command:team/review-fixture" {
						declaredMatch = reflect.DeepEqual(item["duplicates"], []any{map[string]any{"module": "declared", "commit": declaredPin.Commit, "match": "name_collision"}})
					}
				}
				if !matched || !declaredMatch || declared.body.(map[string]any)["duplicate_check"] != nil {
					t.Fatalf("verified duplicate listing: %+v", declared)
				}
				body, err := json.Marshal(extract)
				if err != nil {
					t.Fatal(err)
				}
				if response := request(t, tc.base, "POST", "/api/projects/artifacts/extract", string(body), "owner", ""); response.code != 409 {
					t.Fatalf("extract accepted a competing skill provider: %d", response.code)
				}
				unverified := companion
				unverified.ContentHash = ""
				before.Packages = []lockfile.Package{unverified}
				legacy, err := before.SaveBytes(checkout)
				if err != nil {
					t.Fatal(err)
				}
				if err := os.WriteFile(paths.LockPath(checkout), legacy, 0600); err != nil {
					t.Fatal(err)
				}
				if incomplete := request(t, tc.base, "GET", "/api/projects/artifacts?directory="+url.QueryEscape(checkout), "", "owner", ""); incomplete.code != 200 || incomplete.body.(map[string]any)["duplicate_check"] != "incomplete" {
					t.Fatalf("unverified duplicate listing: %+v", incomplete)
				}
				if response := request(t, tc.base, "POST", "/api/projects/artifacts/extract", string(body), "owner", ""); response.code != 409 {
					t.Fatalf("extract accepted an unverified installed provider: %+v", response)
				}
				if tc.name == "go" && parity != nil {
					normalize := strings.NewReplacer(cache.FileURL(provider), "file://$PROVIDER", cache.FileURL(declaredRoot), "file://$DECLARED")
					recordGoParity(t, "locks.json", []string{normalize.Replace(string(lock)), normalize.Replace(string(competing)), normalize.Replace(string(legacy))})
				}
				if err := os.WriteFile(paths.LockPath(checkout), lock, 0600); err != nil {
					t.Fatal(err)
				}
				extract["preview_digest"] = post("extract", extract)["preview_digest"]
				extracted := post("extract", extract)
				if extracted["extracted"] != true || extracted["receipt"] != op || !reflect.DeepEqual(post("extract", extract), extracted) {
					t.Fatalf("extract receipt or retry: %+v", extracted)
				}
				for _, path := range []string{agent, command, skill, script} {
					if _, err := os.Stat(filepath.Join(checkout, path)); !errors.Is(err, os.ErrNotExist) {
						t.Fatalf("source %s still present: %v", path, err)
					}
				}
				if git("diff", "--cached", "--name-status") != "D\t"+agent+"\nD\t"+command+"\nD\t"+skill+"\nD\t"+script+"\nM\tunrelated\n" {
					t.Fatalf("unexpected index after extract: %q", git("diff", "--cached", "--name-status"))
				}
				if tc.name == "go" && parity != nil {
					files := []string{}
					for _, name := range []string{paths.ManifestPath(checkout), paths.LockPath(checkout), filepath.Join(tc.store.ArtifactTransactions(checkout), op+".json")} {
						data, err := os.ReadFile(name)
						if err != nil {
							t.Fatal(err)
						}
						files = append(files, strings.NewReplacer(checkout, "$CHECKOUT", cache.FileURL(provider), "file://$PROVIDER").Replace(string(data)))
					}
					recordGoParity(t, "extracted.json", files)
					recordLibrarySeed(t, tc.store.StateStore().Reader, "extracted-seed.json", extracted["id"].(string), extracted["commit"].(string))
				}
				inventories := func(want int) map[string]string {
					t.Helper()
					files := make(map[string]string)
					for _, mode := range []string{"default", "review", "minimal"} {
						key := sha256.Sum256([]byte(checkout))
						modes := filepath.Join(os.Getenv("AGENTPACK_STAGING_ROOT"), "projects", fmt.Sprintf("%x", key[:8]), "modes")
						pointer, err := os.ReadFile(filepath.Join(modes, paths.ModePathComponent(mode)+".current"))
						if err != nil {
							t.Fatal(err)
						}
						generation := filepath.Join(modes, strings.TrimSpace(string(pointer)))
						codexPointer := filepath.Join(tc.home, "projects", fmt.Sprintf("%x", key[:8]), "codex-generations", paths.ModePathComponent(mode)+".current")
						codexHome, err := os.ReadFile(codexPointer)
						if err != nil {
							t.Fatal(err)
						}
						codexRoot := strings.TrimSpace(string(codexHome))
						nativeHooks, err := os.ReadFile(filepath.Join(codexRoot, "hooks.json"))
						if err != nil && !errors.Is(err, os.ErrNotExist) {
							t.Fatal(err)
						}
						for _, command := range []string{"echo workspace-codex-hook", "hook-exec command --target codex"} {
							if bytes.Contains(nativeHooks, []byte(command)) != (mode != "minimal") {
								t.Fatalf("%s Codex hook %q differs: %s", mode, command, nativeHooks)
							}
						}
						nativeConfig, err := os.ReadFile(filepath.Join(codexRoot, "config.toml"))
						if err != nil || strings.Contains(string(nativeConfig), "fixture-native-codex") != (mode != "minimal") {
							t.Fatalf("%s Codex configuration lost the authored selection: %q, %v", mode, nativeConfig, err)
						}
						if strings.Contains(string(nativeConfig), "/fixture/bin/checks") != (mode != "review") {
							t.Fatalf("%s Codex configuration lost the staged MCP selection: %q", mode, nativeConfig)
						}
						for file, expected := range map[string]string{
							filepath.Join(generation, "plugins", "agentpack-bundle", "rules", "dot-agents--team--style.mdc"):                                          rule,
							filepath.Join(generation, "plugins", "agentpack-bundle", "hooks", "_packages", "dot-agents-dot-agents", "package", "hooks", "hooks.json"): hook,
							filepath.Join(generation, "plugins", "agentpack-bundle", "CLAUDE.md"):                                                                     "# Claude fixture\n",
							filepath.Join(generation, "plugins", "agentpack-bundle", "output-styles", "concise.md"):                                                   "# Concise fixture\n",
							filepath.Join(generation, "plugins", "agentpack-bundle", "settings.json"):                                                                 claudeSettings,
							filepath.Join(strings.TrimSpace(string(codexHome)), "AGENTS.md"):                                                                          "# Codex fixture\n",
						} {
							data, err := os.ReadFile(file)
							if mode == "minimal" {
								if err != nil && !errors.Is(err, os.ErrNotExist) || string(data) == expected {
									t.Fatalf("%s unexpectedly included %s: %q, %v", mode, file, data, err)
								}
							} else if err != nil || string(data) != expected {
								t.Fatalf("%s did not retain %s: %q, %v", mode, file, data, err)
							}
						}
						data, err := os.ReadFile(filepath.Join(generation, ".staged.json"))
						if err != nil {
							t.Fatal(err)
						}
						config, err := os.ReadFile(filepath.Join(generation, "plugins", "agentpack-bundle", ".mcp.json"))
						if err != nil && !errors.Is(err, os.ErrNotExist) {
							t.Fatal(err)
						}
						for _, command := range []string{"/fixture/bin/checks", "/fixture/bin/local-checks"} {
							if bytes.Contains(config, []byte(command)) != (mode != "review") {
								t.Fatalf("%s selected the wrong MCP servers: %s", mode, config)
							}
						}
						var inventory map[string]map[string]struct {
							Digest  string
							Project bool
						}
						if err := json.Unmarshal(data, &inventory); err != nil {
							t.Fatal(err)
						}
						_, hasAuthored := inventory["claude"]["skills/keep/SKILL.md"]
						_, hasCompanion := inventory["claude"]["skills/companion/SKILL.md"]
						if hasAuthored != (mode != "review") || hasCompanion != (mode == "default") {
							t.Fatalf("%s selected authored=%t companion=%t", mode, hasAuthored, hasCompanion)
						}
						modeWant := want
						if mode == "minimal" {
							modeWant = 0
						}
						count := 0
						for target, entries := range inventory {
							for path, entry := range entries {
								if !strings.HasPrefix(path, "agents/") && !strings.HasPrefix(path, "commands/") && !strings.HasPrefix(path, "skills/") {
									continue
								}
								if strings.Contains(path, "review-fixture") || strings.Contains(path, "check-fixture") {
									count++
								} else if path != "skills/build/SKILL.md" {
									continue
								}
								files[mode+"/"+target+"/"+path] = fmt.Sprintf("%s/%t", entry.Digest, entry.Project)
							}
						}
						if count != modeWant {
							t.Fatalf("%s staged %d command/agent files, want %d: %v", mode, count, modeWant, files)
						}
					}
					return files
				}
				projected[i] = inventories(20)
				if tc.name == "go" && parity != nil {
					recordGoParity(t, "stage-extracted.json", []map[string]string{projected[i]})
				}
				putBack := map[string]any{"directory": checkout, "operation_id": fmt.Sprintf("%032x", i+30), "receipt": op}
				active, err := os.ReadFile(paths.LockPath(checkout))
				if err != nil {
					t.Fatal(err)
				}
				installed, err := lockfile.Parse(active)
				if err != nil {
					t.Fatal(err)
				}
				for j := range installed.Packages {
					if installed.Packages[j].Module == companion.Module {
						installed.Packages[j].ContentHash = ""
					}
				}
				if err := installed.Save(checkout); err != nil {
					t.Fatal(err)
				}
				body, err = json.Marshal(putBack)
				if err != nil {
					t.Fatal(err)
				}
				if refused := request(t, tc.base, "POST", "/api/projects/artifacts/put-back", string(body), "owner", ""); refused.code != 409 {
					t.Fatalf("put-back accepted an unverified installed provider: %+v", refused)
				}
				if tc.name == "go" && parity != nil {
					unverified, err := os.ReadFile(paths.LockPath(checkout))
					if err != nil {
						t.Fatal(err)
					}
					recordGoParity(t, "unverified-installed.json", []string{strings.ReplaceAll(string(unverified), cache.FileURL(provider), "file://$PROVIDER")})
				}
				if err := os.WriteFile(paths.LockPath(checkout), active, 0600); err != nil {
					t.Fatal(err)
				}
				putBack["preview_digest"] = post("put-back", putBack)["preview_digest"]
				restored := post("put-back", putBack)
				if restored["restored"] != true || !reflect.DeepEqual(post("put-back", putBack), restored) {
					t.Fatalf("put-back receipt or retry: %+v", restored)
				}
				if git("ls-files", "--stage", "-z") != original {
					t.Fatal("put-back changed the original index or unrelated entries")
				}
				finalLock, err := lockfile.Load(checkout)
				if err != nil || !reflect.DeepEqual(finalLock.Packages, []lockfile.Package{companion}) {
					t.Fatalf("put-back changed the unrelated package pin: %v", err)
				}
				returned[i] = inventories(4)
				if tc.name == "go" && parity != nil {
					recordGoParity(t, "stage-restored.json", []map[string]string{returned[i]})
				}
				for path, expected := range map[string]string{skill: skillText, command: commandText, agent: agentText, ".agents/codex/config.toml": codexConfig, ".agents/codex/hooks.json": nativeHooks, ".agents/claude/settings.json": claudeSettings} {
					if data, err := os.ReadFile(filepath.Join(checkout, path)); err != nil || string(data) != expected {
						t.Fatalf("restored %s: %q %v", path, data, err)
					}
				}
				if info, err := os.Stat(filepath.Join(checkout, script)); err != nil || info.Mode().Perm() != 0755 {
					t.Fatalf("restored executable: %v %v", info, err)
				}
			})
		}
	})
}

func startLibraryCatalogFixture(t *testing.T) {
	t.Helper()
	const api, git, registryHost = "api.github.com", "github.com", "registry.modelcontextprotocol.io"
	type catalogExchange struct {
		Host        string
		Path        string
		Status      int
		ContentType string
		Body        string
	}
	var observations []catalogExchange
	var mu sync.Mutex
	t.Cleanup(func() {
		mu.Lock()
		defer mu.Unlock()
		seen := make(map[catalogExchange]bool)
		var unique []catalogExchange
		for _, observation := range observations {
			if !seen[observation] {
				unique = append(unique, observation)
				seen[observation] = true
			}
		}
		if len(unique) > 0 {
			recordGoParity(t, "catalog-upstream.json", unique)
		}
	})
	cert, roots, caFile := rustProxyCertificate(t, api, git, registryHost)
	proxy := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, connect *http.Request) {
		if connect.Method != http.MethodConnect || (connect.Host != api+":443" && connect.Host != git+":443" && connect.Host != registryHost+":443") {
			http.Error(w, "unexpected catalog target", http.StatusBadRequest)
			return
		}
		conn, rw, err := http.NewResponseController(w).Hijack()
		if err != nil {
			t.Error(err)
			return
		}
		defer conn.Close()
		_ = conn.SetDeadline(time.Now().Add(2 * time.Second))
		_, _ = rw.WriteString("HTTP/1.1 200 Connection Established\r\n\r\n")
		if err := rw.Flush(); err != nil {
			t.Error(err)
			return
		}
		secure := tls.Server(conn, &tls.Config{Certificates: []tls.Certificate{cert}})
		request, err := http.ReadRequest(bufio.NewReader(secure))
		if err != nil {
			t.Error(err)
			return
		}
		defer request.Body.Close()
		if request.Header.Get("Authorization") != "" {
			t.Error("catalog sent an unexpected authorization header")
		}
		body, status := `[]`, http.StatusOK
		contentType := "application/json"
		switch {
		case request.Host == git && request.URL.Path == "/fixtures/fallback.git/info/refs":
			contentType = "application/x-git-upload-pack-advertisement"
			ref := strings.Repeat("d", 40) + " HEAD\x00symref=HEAD:refs/heads/main\n"
			branch := strings.Repeat("d", 40) + " refs/heads/main\n"
			body = fmt.Sprintf("001e# service=git-upload-pack\n0000%04x%s%04x%s0000", len(ref)+4, ref, len(branch)+4, branch)
		case request.Host == registryHost && request.URL.Path == "/v0/servers" && request.URL.Query().Get("search") == "fixture":
			body = `{"servers":[{"server":{"name":"examples/docs","description":"Fixture docs","remotes":[{"type":"streamable-http","url":"https://fixture.invalid/mcp?team=docs&region=local"}]}},{"server":{"name":"examples/unsupported","packages":[{"registryType":"unsupported","identifier":"ignored","transport":{"type":"stdio"}}]}}]}`
		case request.Host == api && request.URL.Path == "/repos/fixtures/pinned/commits" && request.URL.Query().Get("path") == "plugins/pinned":
			body = fmt.Sprintf(`[{"sha":%q,"commit":{"committer":{"date":"2025-01-02T03:04:05Z"}}}]`, strings.Repeat("a", 40))
		case request.Host == api && request.URL.Path == "/repos/fixtures/pinned/compare/"+strings.Repeat("a", 40)+"..."+strings.Repeat("b", 40):
			body = `{"status":"ahead"}`
		default:
			status = http.StatusServiceUnavailable
		}
		if goParityFixtureDir(t) != "" {
			mu.Lock()
			observations = append(observations, catalogExchange{request.Host, request.URL.RequestURI(), status, contentType, body})
			mu.Unlock()
		}
		response := http.Response{StatusCode: status, ProtoMajor: 1, ProtoMinor: 1, Header: http.Header{"Content-Type": {contentType}}, Body: io.NopCloser(strings.NewReader(body)), ContentLength: int64(len(body)), Close: true}
		if err := response.Write(secure); err != nil {
			t.Error(err)
		}
	}))
	t.Cleanup(proxy.Close)
	t.Setenv("SSL_CERT_FILE", caFile)
	for _, key := range []string{"HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"} {
		t.Setenv(key, proxy.URL)
	}
	t.Setenv("NO_PROXY", "localhost,127.0.0.1")
	t.Setenv("no_proxy", "localhost,127.0.0.1")
	original := http.DefaultTransport
	transport := original.(*http.Transport).Clone()
	transport.TLSClientConfig = &tls.Config{RootCAs: roots}
	transport.Proxy = func(request *http.Request) (*url.URL, error) {
		switch request.URL.Hostname() {
		case api, git, registryHost:
			return url.Parse(proxy.URL)
		case "localhost", "127.0.0.1":
			return nil, nil
		default:
			return nil, errors.New("unexpected catalog fixture host")
		}
	}
	http.DefaultTransport = transport
	gitTransport := gitclient.Protocols["https"]
	gitclient.InstallProtocol("https", githttp.NewClient(&http.Client{Transport: transport}))
	t.Cleanup(func() {
		gitclient.InstallProtocol("https", gitTransport)
		http.DefaultTransport = original
		transport.CloseIdleConnections()
	})
}

func projectParityHarnesses() map[string]string {
	artifacts := make(map[string]string)
	for _, target := range []string{"agy", "claude", "codex", "cursor", "grok", "omp", "opencode"} {
		if artifact := os.Getenv("AGENTPACK_RUST_" + strings.ToUpper(target)); artifact != "" {
			artifacts[target] = artifact
		}
	}
	return artifacts
}

func projectParityContents(_ context.Context, directory string) (network.ProjectContents, error) {
	lock, err := lockfile.LoadFromPath(filepath.Join(directory, "pack.lock"))
	if err != nil && !errors.Is(err, os.ErrNotExist) {
		return network.ProjectContents{}, err
	}
	packages := make([]network.ProjectPackage, 0, len(lock.Packages))
	for _, p := range lock.Packages {
		packages = append(packages, network.ProjectPackage{Module: p.Module, Commit: p.Commit, ContentHash: p.ContentHash, CacheKey: p.CacheKey, Kind: string(p.Kind), Name: p.Name, URL: p.URL, Direct: p.Direct})
	}
	return network.ProjectContents{
		Packages: packages,
		Modes:    []network.ProjectMode{{Name: "default", OffPackages: []string{}, PartialPackages: []string{}, OffMCP: []string{}}},
	}, nil
}

func projectParityInstall(goHome string) func(context.Context, string, string, bool, string) error {
	return func(ctx context.Context, directory, spec string, _ bool, preview string) error {
		service := packSync.Service{WorkspaceRoot: directory}
		_, err := projectartifacts.EditLocalProjectPack(ctx, goHome, directory, directory, true, func(ctx context.Context, definition string) error {
			if err := registry.CheckInstallPreview(definition, spec, preview); err != nil {
				return err
			}
			_, err := service.AddAll(ctx, definition, spec)
			return err
		})
		return err
	}
}

func startProjectParity(t *testing.T, root, goHome, rustHome, host, db string, options gateway.GatewayOptions) (string, string) {
	t.Helper()
	socket, only := mesh.Tailscale.Socket, mesh.Tailscale.UseSocketOnly
	mesh.Tailscale.Socket, mesh.Tailscale.UseSocketOnly = filepath.Join(os.TempDir(), "ap-offline-"+network.RandomToken()[:14]+".sock"), true
	t.Cleanup(func() { mesh.Tailscale.Socket, mesh.Tailscale.UseSocketOnly = socket, only })
	ctx, cancel := context.WithCancel(t.Context())
	done := make(chan struct{})
	ready := make(chan string, 1)
	var startErr error
	options.Home, options.Address, options.Version = goHome, "127.0.0.1:0", "fixture"
	options.OnReady = func(origin string) { ready <- origin }
	go func() {
		defer close(done)
		startErr = gateway.ServeGateway(ctx, options)
	}()
	t.Cleanup(func() {
		cancel()
		select {
		case <-done:
			if startErr != nil {
				t.Error(startErr)
			}
		case <-time.After(5 * time.Second):
			t.Error("Go gateway did not stop")
		}
	})
	binary := installBrowserParity(t, root, host, db)
	for name, artifact := range projectParityHarnesses() {
		installProjectParityLibrary(t, root, "harness_"+name, artifact)
	}
	if pm := os.Getenv("AGENTPACK_RUST_PM"); pm != "" {
		installProjectParityLibrary(t, root, "pm", pm)
	}
	var rustURL string
	if secrets := os.Getenv("AGENTPACK_RUST_SECRETS"); secrets != "" && runtime.GOOS != "windows" {
		installProjectParityLibrary(t, root, "secrets", secrets)
		login, err := user.Current()
		if err != nil {
			t.Fatal(err)
		}
		rustURL, _ = startRustManagedGateway(t, login.HomeDir, binary, rustHome, os.Getenv("HOME"))
	} else {
		rustURL = startRustBrowser(t, binary, rustHome)
	}
	select {
	case goURL := <-ready:
		return goURL, rustURL
	case <-done:
		t.Fatalf("Go gateway exited before publishing its node record: %v", startErr)
	case <-time.After(5 * time.Second):
		t.Fatal("Go gateway did not publish its node record")
	}
	return "", ""
}

func seedProjectPackageSession(t *testing.T, home, directory string, launched time.Time) {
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
	if _, err := store.DB.Exec("INSERT INTO omp_settings(key,value) VALUES ('modelRoles.default',?)", `"fixture/initial"`); err != nil {
		t.Fatal(err)
	}
	info := session.SessionInfo{ID: "session-project-fixture", Directory: directory, FolderID: folderID, Harness: "codex", Mode: "default", Transport: "acp", NodeID: "projects-node", LastUsed: launched, StartedAt: launched}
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
	t.Setenv("AGENTPACK_ACTIVE_PROBES", "0")
	t.Setenv("GIT_CONFIG_GLOBAL", os.DevNull)
	t.Setenv("GIT_CONFIG_NOSYSTEM", "1")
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
		"APPDATA", "LOCALAPPDATA", "CODEX_HOME", "CLAUDE_CONFIG_DIR", "CLAUDE_SECURESTORAGE_CONFIG_DIR", "AGENTPACK_STAGING_ROOT",
		"CURSOR_CONFIG_DIR", "CURSOR_DATA_DIR", "GROK_HOME", "OPENCODE_CONFIG_DIR", "OPENCODE_DATA_DIR", "PI_CODING_AGENT_DIR",
		"ANTIGRAVITY_HOME", "GEMINI_CLI_HOME", "OMP_HOME", "CURSOR_HOME", "OPENCODE_HOME", "OPENCODE_STATE_DIR", "AGY_HOME", "GEMINI_HOME", "GH_CONFIG_DIR", "AGENTPACK_HOME",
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
