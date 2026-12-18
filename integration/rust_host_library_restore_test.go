package integration

import (
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/paths"
)

func TestRustLibraryRestoreGoParity(t *testing.T) {
	root, goHome, rustHome, host, db := projectParityHomes(t)
	pm := os.Getenv("AGENTPACK_RUST_PM")
	if pm == "" || len(projectParityHarnesses()) != 7 {
		t.Skip("requires pinned PM and seven harnesses")
	}
	t.Setenv("AGENTPACK_IMPL_PM", "go")
	rust := installBrowserParity(t, root, host, db)
	installProjectParityLibrary(t, root, "pm", pm)
	for name, artifact := range projectParityHarnesses() {
		installProjectParityLibrary(t, root, "harness_"+name, artifact)
	}
	recorder := newProjectCutoverRecorder(t, root)
	checkout := filepath.Join(root, "restore-library")
	if err := os.Mkdir(checkout, 0700); err != nil {
		t.Fatal(err)
	}
	const manifest = "name = 'restored'\n[dependencies]\n[modes.review]\nbase = 'all'\n"
	const edited = "name = 'changed'\n[dependencies]\n"
	write := func(name, content string) {
		t.Helper()
		if err := os.WriteFile(filepath.Join(checkout, name), []byte(content), 0600); err != nil {
			t.Fatal(err)
		}
	}
	const lock = "lockfile_version = 2\n"
	const rule = "---\nname: Fixture guidance\ndescription: Check restored rules\nalwaysApply: true\n---\nRead the fixture carefully.\n"
	const guidanceExcerpt = "## Fixture guidance\n\n_Check restored rules_\n\nRead the fixture carefully."
	recordGoParity(t, "inputs.json", []map[string]string{{"manifest": manifest, "edited": edited, "lock": lock, "rule": rule, "guidance": guidanceExcerpt, "pointer": paths.ModePathComponent("review") + ".current"}})
	write("pack.lock", lock)
	if err := os.MkdirAll(filepath.Join(checkout, ".agents", "rules"), 0700); err != nil {
		t.Fatal(err)
	}
	write(".agents/rules/fixture.mdc", rule)
	for _, home := range []string{goHome, rustHome} {
		seedProjectPackageSession(t, home, checkout, time.Now())
	}
	t.Setenv("AGENTPACK_HOME", goHome)
	client := &http.Client{Timeout: 10 * time.Second}
	t.Cleanup(client.CloseIdleConnections)
	for _, lane := range []struct{ name, home, binary string }{{"go", goHome, CompiledGoCLI(t)}, {"rust", rustHome, rust}} {
		t.Run(lane.name, func(t *testing.T) {
			staging := filepath.Join(root, lane.name+"-stage")
			t.Setenv("AGENTPACK_STAGING_ROOT", staging)
			base := startProjectCommandGateway(t, lane.binary, lane.home, filepath.Join(root, "offline.sock"))
			write("agentpack.toml", manifest)
			call := func(method, path string, body map[string]any, status int) map[string]any {
				t.Helper()
				var encoded []byte
				if body != nil {
					var err error
					encoded, err = json.Marshal(body)
					if err != nil {
						t.Fatal(err)
					}
				}
				response := projectParityRequest(t, client, base, method, path, string(encoded), "owner", "")
				if response.code != status {
					t.Fatalf("%s %s: %+v", method, path, response)
				}
				if lane.name == "go" {
					var binds map[string]string
					var fields []string
					switch {
					case method == "POST" && path == "/api/library/agentpacks":
						binds = map[string]string{"agentpack.id": "$PACK", "revision.id": "$REVISION", "revision.source_node": "$HOSTNAME"}
						fields = []string{"agentpack.id", "revision.id", "revision.source_node", "revision.mode"}
					case strings.Contains(path, "/restore-preview?"):
						binds = map[string]string{"preview_digest": "$PREVIEW"}
						fields = []string{"mode", "preview_digest"}
					}
					recorder.observe(t, method, path, string(encoded), response, binds, fields...)
				}
				result, _ := response.body.(map[string]any)
				return result
			}
			const packs = "/api/library/agentpacks"
			hostname, err := os.Hostname()
			if err != nil {
				t.Fatal(err)
			}
			captured := call("POST", packs, map[string]any{"directory": checkout, "name": "Restore fixture", "mode": "review", "auto_capture": true}, 200)
			packID := captured["agentpack"].(map[string]any)["id"].(string)
			revision := captured["revision"].(map[string]any)
			if revision["source_node"] != hostname || revision["mode"] != "review" {
				t.Fatalf("capture source and mode: %+v", revision)
			}
			write("agentpack.toml", edited)
			path := packs + "/" + packID + "/revisions/" + revision["id"].(string)
			preview := call("GET", path+"/restore-preview?directory="+url.QueryEscape(checkout), nil, 200)
			if preview["mode"] != "review" {
				t.Fatalf("restore preview lost the mode: %+v", preview)
			}
			call("POST", path+"/restore", map[string]any{"directory": checkout, "restart": false, "preview_digest": "stale"}, 409)
			if contents, err := os.ReadFile(filepath.Join(checkout, "agentpack.toml")); err != nil || string(contents) != edited {
				t.Fatalf("stale restore changed the checkout: %v", err)
			}
			call("POST", path+"/restore", map[string]any{"directory": checkout, "restart": false, "preview_digest": preview["preview_digest"]}, 200)
			canonical, err := filepath.EvalSymlinks(checkout)
			if err != nil {
				t.Fatal(err)
			}
			key := sha256.Sum256([]byte(canonical))
			modes := filepath.Join(staging, "projects", fmt.Sprintf("%x", key[:8]), "modes")
			pointer, err := os.ReadFile(filepath.Join(modes, paths.ModePathComponent("review")+".current"))
			if err != nil {
				t.Fatalf("restoring with restart disabled did not publish review mode: %v", err)
			}
			generation := filepath.Join(modes, strings.TrimSpace(string(pointer)))
			if _, err := os.Stat(filepath.Join(generation, ".staged.json")); err != nil {
				t.Fatal(err)
			}
			guidance, err := os.ReadFile(filepath.Join(generation, "plugins", "agentpack-bundle", "_agentpack", "guidance.md"))
			if err != nil || !strings.Contains(string(guidance), guidanceExcerpt) {
				t.Fatalf("restored mode did not publish its authored guidance: %q, %v", guidance, err)
			}
			if contents, err := os.ReadFile(filepath.Join(checkout, "agentpack.toml")); err != nil || !strings.Contains(string(contents), "restored") {
				t.Fatalf("restore did not install the selected manifest: %v", err)
			}
			call("PUT", "/api/projects/settings", map[string]any{"directory": checkout, "servers": []map[string]string{{"name": "fixture", "command": "demo"}}}, 204)
			pack := call("GET", packs+"/"+packID, nil, 200)
			var capturedEdit bool
			for _, value := range pack["revisions"].([]any) {
				capturedEdit = capturedEdit || strings.Contains(value.(map[string]any)["manifest"].(string), "demo")
			}
			if !capturedEdit {
				t.Fatal("project settings edit was not captured in the opted-in Library pack")
			}
		})
	}
}
