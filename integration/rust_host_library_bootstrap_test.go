package integration

import (
	"net/http"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/cache"
)

func TestRustLibraryBootstrapGoParity(t *testing.T) {
	root, goHome, rustHome, host, db := projectParityHomes(t)
	pm := os.Getenv("AGENTPACK_RUST_PM")
	if pm == "" {
		t.Skip("requires pinned PM")
	}
	t.Setenv("AGENTPACK_IMPL_PM", "go")
	rust := installBrowserParity(t, root, host, db)
	installProjectParityLibrary(t, root, "pm", pm)
	checkout := filepath.Join(root, "recent-library-project")
	if err := os.Mkdir(checkout, 0700); err != nil {
		t.Fatal(err)
	}
	for name, data := range map[string]string{"agentpack.toml": "name = 'fixture'\n[dependencies]\n", "pack.lock": "lockfile_version = 2\n"} {
		if err := os.WriteFile(filepath.Join(checkout, name), []byte(data), 0600); err != nil {
			t.Fatal(err)
		}
	}
	for _, home := range []string{goHome, rustHome} {
		seedProjectPackageSession(t, home, checkout, time.Now())
		t.Setenv("AGENTPACK_HOME", home)
		for _, key := range []string{"intact-skill", "missing-skill"} {
			entry := cache.EntryRecord{Kind: "skill", SourceURL: "https://github.com/fixture/skills", Owner: "Fixture", Repo: "Skills", Path: key, Commit: strings.Repeat("a", 40)}
			if err := cache.UpsertEntry(key, entry, nil); err != nil {
				t.Fatal(err)
			}
		}
		entry, err := cache.EntryDir("intact-skill")
		if err != nil {
			t.Fatal(err)
		}
		if err := os.Mkdir(entry, 0700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(entry, "SKILL.md"), []byte("---\nname: fixture\n---\n"), 0600); err != nil {
			t.Fatal(err)
		}
	}
	t.Setenv("AGENTPACK_HOME", goHome)
	socket := filepath.Join(root, "offline.sock")
	goURL := startProjectCommandGateway(t, CompiledGoCLI(t), goHome, socket)
	rustURL := startProjectCommandGateway(t, rust, rustHome, socket)
	client := &http.Client{Timeout: 4 * time.Second}
	t.Cleanup(client.CloseIdleConnections)
	for _, path := range []string{"/api/library/packages", "/api/library/agentpacks?include=revisions"} {
		read := func(base string) map[string]any {
			t.Helper()
			response := projectParityRequest(t, client, base, "GET", path, "", "owner", "")
			if response.code != 200 {
				t.Fatalf("%s: %+v", path, response)
			}
			rows := response.body.([]any)
			if len(rows) != 1 {
				t.Fatalf("%s: expected one row, got %+v", path, rows)
			}
			row := rows[0].(map[string]any)
			if row["module"] != nil {
				if row["module"] != "github.com/fixture/skills/intact-skill" {
					t.Fatalf("unexpected imported cache row: %+v", row)
				}
				return row
			}
			pack := row["agentpack"].(map[string]any)
			revisions := row["revisions"].([]any)
			rev := revisions[0].(map[string]any)
			if len(revisions) != 1 || pack["name"] != filepath.Base(checkout) || rev["project"] != checkout || rev["id"] != pack["heads"].([]any)[0] {
				t.Fatalf("unexpected captured checkout: %+v", row)
			}
			return map[string]any{"pack_id": pack["id"], "source_node": rev["source_node"], "project": rev["project"], "mode": rev["mode"]}
		}
		want, got := read(goURL), read(rustURL)
		if !reflect.DeepEqual(want, got) || !reflect.DeepEqual(got, read(rustURL)) {
			t.Fatalf("%s: Go %+v, Rust %+v", path, want, got)
		}
	}
}
