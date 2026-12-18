package integration

import (
	"bufio"
	"bytes"
	"context"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/gofrs/flock"
	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/registry"
	packsync "github.com/olegpustovit/agentpack/internal/sync"
)

func TestRustClaudePublicationRecoveryGo(t *testing.T) {
	testRustClaudePublicationRecovery(t, "go")
}

func TestRustClaudePublicationRecoveryRust(t *testing.T) {
	testRustClaudePublicationRecovery(t, "rust")
}

func testRustClaudePublicationRecovery(t *testing.T, backend string) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_PM")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_PM to the candidate PM dylib")
	}
	binary := installFrozenHost(t, host, library)
	var crashHost string
	if unit := os.Getenv("AGENTPACK_RUST_PM_PUBLICATION_TEST"); unit != "" {
		crashHost = installFrozenHost(t, unit, library)
	}
	staging := t.TempDir()
	t.Setenv("AGENTPACK_HOME", t.TempDir())
	t.Setenv("HOME", t.TempDir())
	t.Setenv("CLAUDE_CONFIG_DIR", t.TempDir())
	t.Setenv("AGENTPACK_IMPL_PM", "go")
	t.Setenv("AGENTPACK_STAGING_ROOT", staging)
	t.Cleanup(func() { _ = paths.ReleaseStagingSelections(staging) })
	write := func(t *testing.T, path, text string) {
		t.Helper()
		if err := os.WriteFile(path, []byte(text), 0600); err != nil {
			t.Fatal(err)
		}
	}
	read := func(t *testing.T, path string) []byte {
		t.Helper()
		data, err := os.ReadFile(path)
		if err != nil && !os.IsNotExist(err) {
			t.Fatal(err)
		}
		return data
	}
	source := t.TempDir()
	write(t, filepath.Join(source, "SKILL.md"), "---\nname: recover\ndescription: publication fixture\n---\nVerified content\n")
	key, commit, _, content, err := cache.CopyPackageDirToCache(source, "publication-fixture")
	if err != nil {
		t.Fatal(err)
	}
	executable, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	target := harness.Claude
	options := packsync.SyncOptions{Target: &target, StrictExternal: true}
	service := packsync.NewService()
	cases := []struct {
		point              string
		pending, committed bool
	}{
		{"clean", false, true},
		{"candidate-tree", false, false}, {"before-journal", false, false},
		{"journal-synced", false, false}, {"journal-renamed", true, false}, {"journal", true, false},
		{"materialized-synced", true, false}, {"materialized-renamed", true, false}, {"materialized", true, false},
		{"launch-synced", true, false}, {"launch-renamed", true, false}, {"launch", true, false},
		{"pointer-synced", true, false}, {"pointer-renamed", true, true}, {"pointer", true, true},
		{"journal-removed", false, true}, {"complete", false, true},
	}
	for _, tc := range cases {
		point := tc.point
		if point == "clean" && backend == "rust" {
			continue
		}
		t.Run(point, func(t *testing.T) {
			if point != "clean" && crashHost == "" {
				t.Skip("set AGENTPACK_RUST_PM_PUBLICATION_TEST to the ap-host Rust unit test executable")
			}
			project := t.TempDir()
			if err := manifest.WriteStub(project, "publication", "1.0.0"); err != nil {
				t.Fatal(err)
			}
			lock := lockfile.EmptyForProject(project)
			lock.Packages = []lockfile.Package{{Module: "local/recover", Kind: lockfile.PackageSkill, Owner: "path", Repo: "recover", URL: cache.FileURL(source), CacheKey: key, Commit: commit, ContentHash: content}}
			original, err := lock.SaveBytes(project)
			if err != nil {
				t.Fatal(err)
			}
			if point == "launch" {
				// A target sync publishes materialization without any previous launch record.
				err = service.RestoreFrozenOptions(t.Context(), project, options)
			} else {
				_, _, err = service.SyncForLaunchOptions(t.Context(), project, options)
			}
			if err != nil {
				t.Fatal(err)
			}
			old, held, err := paths.LeaseStagingRoot(project, "default", "")
			if err != nil || old == "" {
				t.Fatalf("borrow old Go stage: %q, %v", old, err)
			}
			defer held()
			modes := filepath.Dir(old)
			pointer := filepath.Join(modes, "default.current")
			candidate := filepath.Join(modes, "default-g-41")
			other, err := paths.LaunchSyncStatePath(project, "default", string(harness.Codex))
			if err != nil {
				t.Fatal(err)
			}
			// The previous Go launch may still be reclaiming unreferenced generations.
			write(t, other, fmt.Sprintf(`{"digest":%q,"root":%q}`, strings.Repeat("a", 64), candidate))
			if err := os.CopyFS(candidate, os.DirFS(old)); err != nil {
				t.Fatal(err)
			}
			write(t, candidate+".lease", "")
			materialized, err := paths.ProjectStateFile(project, "materialized-default-claude.json")
			if err != nil {
				t.Fatal(err)
			}
			launch, err := paths.LaunchSyncStatePath(project, "default", string(target))
			if err != nil {
				t.Fatal(err)
			}
			journal := filepath.Join(filepath.Dir(materialized), "staging-default.publish")
			oldMaterialized, oldLaunch, otherLaunch := read(t, materialized), read(t, launch), read(t, other)
			oldInventory := read(t, filepath.Join(old, ".staged.json"))
			run := func(operation string, tail ...string) ([]byte, error) {
				args := append([]string{"pm", operation, project, project, filepath.Base(candidate)}, tail...)
				return exec.CommandContext(t.Context(), binary, args...).CombinedOutput()
			}
			for _, op := range []struct {
				name string
				args []string
			}{
				{"stage-materialization", nil}, {"stage-launch-state", []string{executable}},
			} {
				if out, err := run(op.name, op.args...); err != nil {
					t.Fatalf("prepare %s: %s (%v)", op.name, out, err)
				}
			}
			newMaterialized := read(t, filepath.Join(candidate, filepath.Base(materialized)))
			newLaunch := read(t, filepath.Join(candidate, filepath.Base(launch)))
			if point == "clean" {
				library, err := registry.New(os.Getenv("AGENTPACK_HOME"))
				if err != nil {
					t.Fatal(err)
				}
				defer library.Close()
				operation := strings.Repeat("a", 32)
				if err := library.GuardArtifactMove(project, operation, true); err != nil {
					t.Fatal(err)
				}
				if _, _, err := packsync.LockDefinition(t.Context(), project); !errors.Is(err, registry.ErrArtifactMovePending) {
					t.Fatalf("Go bypassed the artifact journal: %v", err)
				}
				if out, err := run("publish-claude", executable); err == nil || !bytes.Contains(out, []byte("pending Go definition journal")) {
					t.Fatalf("Rust bypassed the artifact journal: %s (%v)", out, err)
				}
				if err := library.GuardArtifactMove(project, operation, false); err != nil {
					t.Fatal(err)
				}
				candidateLease := flock.New(candidate + ".lease")
				if err := candidateLease.RLock(); err != nil {
					t.Fatal(err)
				}
				if out, err := run("publish-claude", executable); err == nil || !bytes.Contains(out, []byte(".lease")) {
					t.Fatalf("published under a competing candidate lease: %s (%v)", out, err)
				}
				if err := candidateLease.Close(); err != nil {
					t.Fatal(err)
				}
				for range 2 {
					if out, err := run("publish-claude", executable); err != nil {
						t.Fatalf("publish or retry: %s (%v)", out, err)
					}
				}
			} else {
				killClaudePublisher(t, crashHost, project, candidate, executable, pointer, point, tc.pending)
				if tc.pending {
					if _, err := service.Preflight(t.Context(), project, packsync.PreflightOptions{Target: &target}); !errors.Is(err, paths.ErrStagingPublicationPending) {
						t.Fatalf("preflight read interrupted publication: %v", err)
					}
					if _, err := packsync.RecordedStagingRoots(project, "default", target); !errors.Is(err, paths.ErrStagingPublicationPending) {
						t.Fatalf("hook fallback read interrupted records: %v", err)
					}
				}
				if point == "pointer" {
					// Exercise roll-forward with a live record still holding its previous bytes.
					write(t, materialized, string(oldMaterialized))
					// The durable journal stays visible when the next Go process uses another staging root.
					t.Setenv("AGENTPACK_STAGING_ROOT", t.TempDir())
					if _, err := service.Preflight(t.Context(), project, packsync.PreflightOptions{Target: &target}); !errors.Is(err, paths.ErrStagingPublicationPending) {
						t.Fatalf("alternate staging root ignored a pending publication: %v", err)
					}
				}
				for range 2 {
					if backend == "rust" {
						cmd := exec.CommandContext(t.Context(), crashHost, "publication_reader_child", "--ignored")
						cmd.Env = append(os.Environ(), "AGENTPACK_TEST_PUBLICATION_PROJECT_HASH="+filepath.Base(filepath.Dir(materialized)))
						if out, err := cmd.CombinedOutput(); err != nil {
							t.Fatalf("Rust reader recovery: %s (%v)", out, err)
						}
					} else {
						_, release, err := packsync.LockDefinition(t.Context(), project)
						if err != nil {
							t.Fatal(err)
						}
						if err := release(); err != nil {
							t.Fatal(err)
						}
					}
				}
				if point == "pointer" {
					t.Setenv("AGENTPACK_STAGING_ROOT", staging)
				}
			}
			wantRoot, wantMaterialized, wantLaunch := old, oldMaterialized, oldLaunch
			if tc.committed {
				wantRoot, wantMaterialized, wantLaunch = candidate, newMaterialized, newLaunch
			}
			if data := read(t, pointer); string(data) != filepath.Base(wantRoot)+"\n" {
				t.Fatalf("pointer after recovery: %q", data)
			}
			if !bytes.Equal(read(t, materialized), wantMaterialized) || !bytes.Equal(read(t, launch), wantLaunch) || !bytes.Equal(read(t, other), otherLaunch) {
				t.Fatalf("%s recovery left inconsistent records or modified Codex launch state", backend)
			}
			if _, err := os.Lstat(journal); !os.IsNotExist(err) {
				t.Fatalf("completed recovery left a journal: %v", err)
			}
			for _, record := range []string{materialized, launch} {
				if info, err := os.Stat(record); err == nil && info.Mode().Perm() != 0600 {
					t.Fatalf("recovery changed permissions of %s: %v", record, info.Mode())
				}
			}
			paths.ReclaimStagingGenerations(project, "default", func(string) bool { return true })
			if !bytes.Equal(read(t, filepath.Join(old, ".staged.json")), oldInventory) || !bytes.Equal(read(t, paths.LockPath(project)), original) {
				t.Fatal("publication touched the existing lease's generation or pack.lock")
			}
			if err := paths.ReleaseStagingSelections(staging); err != nil {
				t.Fatal(err)
			}
			if root, release, err := paths.LeaseStagingRoot(project, "default", ""); err != nil || root != wantRoot {
				t.Fatalf("Go reader after recovery: %q (%v)", root, err)
			} else if err := release(); err != nil {
				t.Fatal(err)
			}
			if len(wantLaunch) != 0 {
				if _, skipped, err := service.SyncForLaunchOptions(t.Context(), project, options); err != nil || !skipped {
					t.Fatalf("Go failed to reuse the recovered stage: skipped=%t (%v)", skipped, err)
				}
			}
		})
	}
}

func killClaudePublisher(t *testing.T, binary, project, candidate, executable, pointer, point string, pending bool) {
	t.Helper()
	ctx, cancel := context.WithTimeout(t.Context(), 15*time.Second)
	defer cancel()
	cmd := exec.CommandContext(ctx, binary, "publication_child", "--ignored", "--nocapture")
	cmd.Env = append(os.Environ(),
		"AGENTPACK_TEST_PUBLICATION_PROJECT="+project,
		"AGENTPACK_TEST_PUBLICATION_GENERATION="+filepath.Base(candidate),
		"AGENTPACK_TEST_PUBLICATION_EXECUTABLE="+executable,
		"AGENTPACK_TEST_PUBLICATION_KILL="+point,
	)
	log, err := cmd.StdoutPipe()
	if err != nil {
		t.Fatal(err)
	}
	cmd.Stderr = cmd.Stdout
	if err := cmd.Start(); err != nil {
		t.Fatal(err)
	}
	defer func() { _ = cmd.Process.Kill(); _ = cmd.Wait() }()
	scanner := bufio.NewScanner(log)
	var output []string
	for scanner.Scan() && scanner.Text() != "publication checkpoint "+point {
		output = append(output, scanner.Text())
	}
	if scanner.Text() != "publication checkpoint "+point {
		t.Fatalf("publisher missed %s: %s (%v)", point, strings.Join(output, "\n"), scanner.Err())
	}
	guard := flock.New(pointer + ".lock")
	if acquired, err := guard.TryRLock(); acquired || err != nil {
		_ = guard.Close()
		t.Fatalf("publication checkpoint was exposed without the exclusive guard: %t, %v", acquired, err)
	}
	_ = guard.Close()
	if err := cmd.Process.Kill(); err != nil {
		t.Fatal(err)
	}
	if err := cmd.Wait(); err == nil {
		t.Fatal("expected the publisher to die before cleanup")
	}
	_, release, err := paths.LeaseStagingRoot(project, "default", "")
	if release != nil {
		err = errors.Join(err, release())
	}
	if !pending && err != nil || pending && !errors.Is(err, paths.ErrStagingPublicationPending) {
		t.Fatalf("Go reader after kill at %s: %v", point, err)
	}
}
