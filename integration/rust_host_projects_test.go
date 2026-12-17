package integration

import (
	"bytes"
	"context"
	"encoding/json"
	"io"
	"net/http"
	"net/url"
	"os"
	"os/exec"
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
	"github.com/olegpustovit/agentpack/internal/registry"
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
	t.Setenv("AGENTPACK_HOME", goHome)
	goURL, rustURL := startProjectParity(t, root, goHome, rustHome, host, db, gateway.GatewayOptions{AgentSettings: &omp.NetworkSettings{}})
	client := &http.Client{Timeout: 5 * time.Second}
	t.Cleanup(client.CloseIdleConnections)
	check := func(method, path, body, account string, status int) projectParityResponse {
		t.Helper()
		want := projectParityRequest(t, client, goURL, method, path, body, account, "")
		got := projectParityRequest(t, client, rustURL, method, path, body, account, "")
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
	rustURL := startRustBrowser(t, installBrowserParity(t, root, host, db), rustHome)
	return goURL, rustURL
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
	root = t.TempDir()
	goHome, rustHome = gatewayParityHomes(t, root, "projects-node")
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
