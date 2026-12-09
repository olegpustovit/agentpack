package gateway

import (
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"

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
			t.Setenv("AGENTPACK_STAGING_ROOT", t.TempDir())
			library, err := registry.New(home)
			if err != nil {
				t.Fatal(err)
			}
			defer library.Close()
			g := &Gateway{store: library.StateStore(), options: GatewayOptions{Home: home, Library: LibraryOptions{Store: library}}}
			ctx := session.WithActor(t.Context(), session.BrowserActor("owner@example.test"))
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
			in := extractPackageRequest{projectPackageRequest: projectPackageRequest{Directory: checkout, Items: []projectPackageSelection{{ID: items[0].ID, ContentHash: items[0].ContentHash}}, Name: "artifact-test", OperationID: strings.Repeat("1", 32)}}
			value, err := g.extractProjectArtifacts(ctx, in)
			if err != nil {
				t.Fatalf("preview: %v", err)
			}
			preview := value.(artifactMovePreview)
			if len(preview.Paths) != 2 || preview.Definition != name {
				t.Fatalf("preview: %+v", preview)
			}
			in.PreviewDigest = preview.PreviewDigest
			value, err = g.extractProjectArtifacts(ctx, in)
			if err != nil {
				t.Fatalf("move: %v", err)
			}
			moved := value.(artifactMoveResult)
			if _, err := os.Lstat(filepath.Join(checkout, skill)); !errors.Is(err, os.ErrNotExist) {
				t.Fatalf("skill still present: %v", err)
			}
			if _, err := os.Stat(alias); err != nil {
				t.Fatalf("alias lost target: %v", err)
			}
			receipts, err := g.artifactExtractions(checkout)
			if err != nil || len(receipts) != 1 || receipts[0].Module != moved.Module {
				t.Fatalf("receipts: %+v %v", receipts, err)
			}
			if value, err := g.extractProjectArtifacts(ctx, in); err != nil || value.(artifactMoveResult).Receipt != moved.Receipt {
				t.Fatalf("replay: %+v %v", value, err)
			}
			if !folded {
				journal, err := g.readArtifactJournal(checkout, moved.Receipt)
				if err != nil {
					t.Fatal(err)
				}
				journal.Phase = "prepared"
				if err := g.writeArtifactJournal(journal); err != nil {
					t.Fatal(err)
				}
				if err := g.guardArtifactMove(journal, true); err != nil {
					t.Fatal(err)
				}
				if _, release, err := packSync.LockDefinition(ctx, checkout); !errors.Is(err, registry.ErrArtifactMovePending) {
					if release != nil {
						release()
					}
					t.Fatalf("ordinary launch acquired a partially edited definition: %v", err)
				}
				edited := append(append([]byte(nil), journal.After[0].Bytes...), []byte("\n# later user edit\n")...)
				if err := os.WriteFile(paths.ManifestPath(checkout), edited, journal.After[0].Mode); err != nil {
					t.Fatal(err)
				}
				if _, err := g.extractProjectArtifacts(ctx, in); !errors.Is(err, registry.ErrPreviewChanged) {
					t.Fatalf("recovery replaced a later edit: %v", err)
				}
				if actual, err := os.ReadFile(paths.ManifestPath(checkout)); err != nil || string(actual) != string(edited) {
					t.Fatalf("later edit lost: %v", err)
				}
				if err := os.WriteFile(paths.ManifestPath(checkout), journal.After[0].Bytes, journal.After[0].Mode); err != nil {
					t.Fatal(err)
				}
				journal.Phase = "done"
				if err := g.writeArtifactJournal(journal); err != nil {
					t.Fatal(err)
				}
				if err := g.guardArtifactMove(journal, false); err != nil {
					t.Fatal(err)
				}
			}
			if folded {
				git(t, checkout, "commit", "-m", "remove local skill")
			}
			put := putBackPackageRequest{Directory: checkout, OperationID: strings.Repeat("2", 32), Receipt: moved.Receipt}
			value, err = g.putBackProjectArtifacts(ctx, put)
			if err != nil {
				t.Fatalf("put back preview: %v", err)
			}
			put.PreviewDigest = value.(artifactMovePreview).PreviewDigest
			if value, err := g.putBackProjectArtifacts(ctx, put); err != nil || !value.(artifactPutBackResult).Restored {
				t.Fatalf("put back: %+v %v", value, err)
			}
			restored, err := staging.DiscoverProjectArtifacts(checkout)
			if err != nil || len(restored) != 1 || restored[0].ContentHash != items[0].ContentHash {
				t.Fatalf("restored: %+v %v", restored, err)
			}
			dir, err := g.artifactMoveDestination(ctx, checkout)
			if err != nil {
				t.Fatal(err)
			}
			locked, err := lockfile.Load(dir.Root)
			if err != nil || len(locked.Packages) != 0 {
				t.Fatalf("lock = %+v %v", locked, err)
			}
			if receipts, err := g.artifactExtractions(checkout); err != nil || len(receipts) != 0 {
				t.Fatalf("closed receipt: %+v %v", receipts, err)
			}
			if diff := git(t, checkout, "diff", "--cached", "--name-only"); diff != "" {
				t.Fatalf("unexpected staged paths: %s", diff)
			}
		})
	}
}
