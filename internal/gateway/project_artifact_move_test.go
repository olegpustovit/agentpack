package gateway

import (
	"bytes"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/gateway/projectartifacts"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/staging"
	packSync "github.com/olegpustovit/agentpack/internal/sync"
)

func TestMoveAndPutBackArtifacts(t *testing.T) {
	for _, folded := range []bool{false, true} {
		name := "repo"
		if folded {
			name = "folded"
		}
		t.Run(name, func(t *testing.T) {
			checkout := gitRepo(t)
			home := t.TempDir()
			t.Setenv("AGENTPACK_HOME", home)
			stagingRoot := t.TempDir()
			t.Setenv("AGENTPACK_STAGING_ROOT", stagingRoot)
			t.Cleanup(func() {
				if err := paths.ReleaseStagingSelections(stagingRoot); err != nil {
					t.Error(err)
				}
			})
			library, err := registry.New(home)
			if err != nil {
				t.Fatal(err)
			}
			defer library.Close()
			g := &Gateway{store: library.StateStore(), options: GatewayOptions{Home: home, Library: projectartifacts.LibraryOptions{Store: library}}}
			ctx := session.WithActor(t.Context(), session.LocalActor("local"))
			node, err := g.nodeID(ctx)
			if err != nil {
				t.Fatal(err)
			}
			identity, err := network.FolderIdentity(checkout)
			if err != nil {
				t.Fatal(err)
			}
			if err := session.UpsertSession(ctx, g.store.DB, session.SessionInfo{ID: "artifact-source", NodeID: node, FolderID: identity, Directory: checkout, Harness: "claude", Mode: "default", Transport: "terminal"}); err != nil {
				t.Fatal(err)
			}
			if err := session.EndSession(ctx, g.store.DB, "artifact-source", session.TerminalState{}); err != nil {
				t.Fatal(err)
			}
			skill := ".claude/skills/artifact-test/SKILL.md"
			write(t, filepath.Join(checkout, skill), "---\nname: artifact-test\ndescription: Check artifact transactions\n---\n\n[helper](bin/run.sh)\n")
			script := filepath.Join(checkout, ".claude/skills/artifact-test/bin/run.sh")
			write(t, script, "#!/bin/sh\nexit 0\n")
			if err := os.Chmod(script, 0o755); err != nil {
				t.Fatal(err)
			}
			alias := filepath.Join(checkout, ".agents/skills")
			if err := os.MkdirAll(filepath.Dir(alias), 0o755); err != nil {
				t.Fatal(err)
			}
			if err := os.Symlink(filepath.FromSlash("../.claude/skills"), alias); err != nil {
				t.Skipf("symlink unavailable: %v", err)
			}
			if !folded {
				write(t, paths.ManifestPath(checkout), "name='example'\n[dependencies]\n")
				write(t, paths.LockPath(checkout), "lockfile_version=2\n")
				git(t, checkout, "add", paths.ManifestName, paths.LockfileName)
			}
			git(t, checkout, "add", ".claude", ".agents")
			git(t, checkout, "commit", "-m", "add skill")
			items, err := staging.DiscoverProjectArtifacts(checkout)
			if err != nil || len(items) != 1 || items[0].ContentHash == "" {
				t.Fatalf("discovery = %+v, %v", items, err)
			}
			mux := http.NewServeMux()
			g.projectsService().Register(mux)
			call := func(method, path string, input map[string]any, status int, out any) {
				t.Helper()
				body, err := json.Marshal(input)
				if err != nil {
					t.Fatal(err)
				}
				request := httptest.NewRequestWithContext(ctx, method, path, bytes.NewReader(body))
				response := httptest.NewRecorder()
				mux.ServeHTTP(response, request)
				if response.Code != status {
					t.Fatalf("%s %s: %d %s", method, path, response.Code, response.Body.String())
				}
				if out != nil {
					if err := json.Unmarshal(response.Body.Bytes(), out); err != nil {
						t.Fatal(err)
					}
				}
			}
			const extract = "/api/projects/artifacts/extract"
			const putBack = "/api/projects/artifacts/put-back"
			listing := "/api/projects/artifacts?directory=" + url.QueryEscape(checkout)
			in := map[string]any{"directory": checkout, "items": []map[string]string{{"id": items[0].ID, "content_hash": items[0].ContentHash}}, "name": "artifact-test", "operation_id": strings.Repeat("1", 32)}
			var preview struct {
				Paths      []string
				Definition string
				Digest     string `json:"preview_digest"`
			}
			call(http.MethodPost, extract, in, http.StatusOK, &preview)
			if len(preview.Paths) != 2 || preview.Definition != name {
				t.Fatalf("preview: %+v", preview)
			}
			in["preview_digest"] = preview.Digest
			var moved struct{ Module, Receipt string }
			call(http.MethodPost, extract, in, http.StatusOK, &moved)
			if _, err := os.Lstat(filepath.Join(checkout, skill)); !errors.Is(err, os.ErrNotExist) {
				t.Fatalf("skill still present: %v", err)
			}
			if _, err := os.Stat(alias); err != nil {
				t.Fatalf("alias lost target: %v", err)
			}
			var inventory struct{ Extracted []struct{ Module string } }
			call(http.MethodGet, listing, nil, http.StatusOK, &inventory)
			if len(inventory.Extracted) != 1 || inventory.Extracted[0].Module != moved.Module {
				t.Fatalf("receipts: %+v", inventory.Extracted)
			}
			var replay struct{ Receipt string }
			call(http.MethodPost, extract, in, http.StatusOK, &replay)
			if replay.Receipt != moved.Receipt {
				t.Fatalf("replay: %+v", replay)
			}
			if !folded {
				filename := filepath.Join(library.ArtifactTransactions(checkout), moved.Receipt+".json")
				data, err := os.ReadFile(filename)
				if err != nil {
					t.Fatal(err)
				}
				var journal map[string]json.RawMessage
				if err := json.Unmarshal(data, &journal); err != nil {
					t.Fatal(err)
				}
				var after [2]struct {
					Bytes []byte
					Mode  os.FileMode
				}
				if err := json.Unmarshal(journal["After"], &after); err != nil {
					t.Fatal(err)
				}
				journal["Phase"] = json.RawMessage(`"prepared"`)
				prepared, err := json.Marshal(journal)
				if err != nil {
					t.Fatal(err)
				}
				if err := os.WriteFile(filename, prepared, 0o600); err != nil {
					t.Fatal(err)
				}
				if err := library.GuardArtifactMove(checkout, moved.Receipt, true); err != nil {
					t.Fatal(err)
				}
				if _, release, err := packSync.LockDefinition(ctx, checkout); !errors.Is(err, registry.ErrArtifactMovePending) {
					if release != nil {
						release()
					}
					t.Fatalf("ordinary launch acquired a partially edited definition: %v", err)
				}
				edited := append(append([]byte(nil), after[0].Bytes...), []byte("\n# later user edit\n")...)
				if err := os.WriteFile(paths.ManifestPath(checkout), edited, after[0].Mode); err != nil {
					t.Fatal(err)
				}
				var refused struct{ Code string }
				call(http.MethodPost, extract, in, http.StatusConflict, &refused)
				if refused.Code != "source_changed" {
					t.Fatalf("unexpected recovery error: %s", refused.Code)
				}
				if actual, err := os.ReadFile(paths.ManifestPath(checkout)); err != nil || string(actual) != string(edited) {
					t.Fatalf("later edit lost: %v", err)
				}
				if err := os.WriteFile(paths.ManifestPath(checkout), after[0].Bytes, after[0].Mode); err != nil {
					t.Fatal(err)
				}
				if err := os.WriteFile(filename, data, 0o600); err != nil {
					t.Fatal(err)
				}
				if err := library.GuardArtifactMove(checkout, moved.Receipt, false); err != nil {
					t.Fatal(err)
				}
			}
			if folded {
				git(t, checkout, "commit", "-m", "remove local skill")
			}
			put := map[string]any{"directory": checkout, "operation_id": strings.Repeat("2", 32), "receipt": moved.Receipt}
			call(http.MethodPost, putBack, put, http.StatusOK, &preview)
			put["preview_digest"] = preview.Digest
			var result struct{ Restored bool }
			call(http.MethodPost, putBack, put, http.StatusOK, &result)
			if !result.Restored {
				t.Fatal("artifact was not restored")
			}
			restored, err := staging.DiscoverProjectArtifacts(checkout)
			if err != nil || len(restored) != 1 || restored[0].ContentHash != items[0].ContentHash {
				t.Fatalf("restored: %+v %v", restored, err)
			}
			root := checkout
			if folded {
				key, _, _, err := projectartifacts.PackIdentity(ctx, g.store, checkout)
				if err != nil {
					t.Fatal(err)
				}
				root = paths.FoldedPackRoot(home, key)
			}
			locked, err := lockfile.Load(root)
			if err != nil || len(locked.Packages) != 0 {
				t.Fatalf("lock = %+v %v", locked, err)
			}
			inventory.Extracted = nil
			call(http.MethodGet, listing, nil, http.StatusOK, &inventory)
			if len(inventory.Extracted) != 0 {
				t.Fatalf("closed receipt: %+v", inventory.Extracted)
			}
			if diff := git(t, checkout, "diff", "--cached", "--name-only"); diff != "" {
				t.Fatalf("unexpected staged paths: %s", diff)
			}
		})
	}
}
