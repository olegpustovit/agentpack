//go:build darwin || linux

package gateway

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"os/exec"
	"os/user"
	"path/filepath"
	"runtime"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestRustLibrarySavedPackageGoParity(t *testing.T) {
	if os.Getenv("AGENTPACK_RUST_PM") == "" {
		t.Skip("requires pinned PM")
	}
	login, err := user.Current()
	if err != nil {
		t.Fatal(err)
	}
	realHome, err := filepath.EvalSymlinks(login.HomeDir)
	if err != nil {
		t.Fatal(err)
	}
	isolated := t.TempDir()
	for _, key := range []string{
		"HOME", "USERPROFILE", "AGENTPACK_HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME", "XDG_RUNTIME_DIR",
		"APPDATA", "LOCALAPPDATA", "CODEX_HOME", "CLAUDE_CONFIG_DIR", "CLAUDE_SECURESTORAGE_CONFIG_DIR", "CURSOR_CONFIG_DIR", "CURSOR_DATA_DIR",
		"GROK_HOME", "OPENCODE_CONFIG_DIR", "OPENCODE_DATA_DIR", "PI_CODING_AGENT_DIR", "ANTIGRAVITY_HOME", "GEMINI_CLI_HOME", "OMP_HOME", "CURSOR_HOME", "OPENCODE_HOME", "OPENCODE_STATE_DIR", "AGY_HOME", "GEMINI_HOME", "GH_CONFIG_DIR",
	} {
		dir := filepath.Join(isolated, key)
		if err := os.Mkdir(dir, 0700); err != nil {
			t.Fatal(err)
		}
		t.Setenv(key, dir)
		resolved, err := filepath.EvalSymlinks(os.Getenv(key))
		if err != nil {
			t.Fatal(err)
		}
		if relative, err := filepath.Rel(strings.ToLower(realHome), strings.ToLower(resolved)); err == nil && filepath.IsLocal(relative) {
			t.Fatalf("fixture refuses %s inside the login home", key)
		}
	}
	t.Setenv("AGENTPACK_STAGING_ROOT", t.TempDir())
	canReload := true
	for _, target := range []string{"AGY", "CLAUDE", "CODEX", "CURSOR", "GROK", "OMP", "OPENCODE"} {
		canReload = canReload && os.Getenv("AGENTPACK_RUST_"+target) != ""
	}
	var identity []goPeerExchange
	var mu sync.Mutex
	goNode, rustNode, _, base, addr := rustMeshPairObserved(t, false, func(w http.ResponseWriter, r *http.Request, next http.Handler) {
		if r.URL.Path != "/api/identity" || os.Getenv("AGENTPACK_RECORD_PARITY") == "" {
			next.ServeHTTP(w, r)
			return
		}
		x := observeGoPeer(w, r, next)
		var data struct{ SavedPackages bool }
		var fields map[string]any
		if err := json.Unmarshal([]byte(x.Body), &fields); err != nil {
			t.Error(err)
		}
		data.SavedPackages = fields["saved_packages"] == true
		x.Body = fmt.Sprintf("{\"saved_packages\":%t}", data.SavedPackages)
		mu.Lock()
		identity = append(identity, x)
		mu.Unlock()
	}, func(*Gateway) {})
	ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
	defer cancel()
	client := &http.Client{Timeout: time.Second}
	defer client.CloseIdleConnections()
	store, err := registry.NewWithStore(goNode.store, filepath.Join(goNode.options.Home, "registry"))
	if err != nil {
		t.Fatal(err)
	}
	files := []cache.TreeFile{
		{Path: "skills/fixture/SKILL.md", Data: []byte("# Saved fixture\n")},
		{Path: "skills/fixture/run.sh", Data: []byte("#!/bin/sh\n"), Executable: true},
	}
	hash := strings.Repeat("a", 64)
	id, err := goNode.store.NodeID(ctx)
	if err != nil {
		t.Fatal(err)
	}
	pkg, err := store.SavePackage(ctx, registry.SavePackageInput{
		Name: "fixture", Node: id, Directory: "/fixture/saved-package", Operation: strings.Repeat("b", 32), RequestDigest: hash,
		Source: registry.SavedPackageSource{Checkout: hash, Items: []registry.SavedPackageItem{
			{ID: "skill:fixture", Paths: []string{".claude/skills/fixture"}, ContentHash: cache.TreeFilesDigest(files)},
		}},
		Files: files,
	})
	if err != nil {
		t.Fatal(err)
	}
	recordOrigin(t, goNode, "origin.json", libraryReplayChange)
	peer, err := url.Parse("http://" + addr)
	if err != nil {
		t.Fatal(err)
	}
	if _, _, err := pullState(ctx, goNode.store, client, peer, nil); err != nil {
		t.Fatal(err)
	}
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, base+"/api/library/replication/sync", strings.NewReader(`{"peer":"go-node"}`))
	if err != nil {
		t.Fatal(err)
	}
	req.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "viewer"})
	req.Header.Set("Origin", base)
	resp, err := client.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	resp.Body.Close()
	if resp.StatusCode != 200 {
		t.Fatalf("Rust peer rejected pull: %d", resp.StatusCode)
	}
	for {
		var available bool
		if err := rustNode.store.Reader.QueryRowContext(ctx, "SELECT EXISTS(SELECT 1 FROM registry_objects WHERE digest=?)", pkg.Revision).Scan(&available); err != nil {
			t.Fatal(err)
		}
		if available {
			break
		}
		runtime.Gosched()
	}
	req, err = http.NewRequestWithContext(ctx, http.MethodGet, peer.String()+"/api/cache/"+pkg.CacheKey+"?hash="+url.QueryEscape(pkg.ContentHash), nil)
	if err != nil {
		t.Fatal(err)
	}
	resp, err = client.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer resp.Body.Close()
	if resp.StatusCode != 200 {
		t.Fatalf("Rust peer rejected saved package: %d", resp.StatusCode)
	}
	received := t.TempDir()
	if err := cache.ExtractPeerTar(resp.Body, received); err != nil {
		t.Fatal(err)
	}
	if digest, err := cache.TreeDigest(received); err != nil || digest != pkg.ContentHash {
		t.Fatalf("Go received a different saved tree digest: %s (%v)", digest, err)
	}
	resp.Body.Close()
	hasScript, err := os.Stat(filepath.Join(received, "skills/fixture/run.sh"))
	if err != nil {
		t.Fatal(err)
	}
	for range 2 {
		req, err := http.NewRequestWithContext(ctx, http.MethodDelete, base+"/api/library/packages/"+pkg.ID, nil)
		if err != nil {
			t.Fatal(err)
		}
		req.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "viewer"})
		req.Header.Set("Origin", base)
		response, err := client.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		var result struct{ Removed bool }
		err = json.NewDecoder(response.Body).Decode(&result)
		response.Body.Close()
		if err != nil || response.StatusCode != 200 || !result.Removed {
			t.Fatalf("Rust saved package deletion: %d, %+v, %v", response.StatusCode, result, err)
		}
	}
	if _, _, err := pullState(ctx, goNode.store, client, peer, nil); err != nil {
		t.Fatal(err)
	}
	if deleted, err := store.AgentpackDeleted(pkg.ID); err != nil || !deleted {
		t.Fatalf("Go did not validate the replicated Rust tombstone: %v, %v", deleted, err)
	}
	if err := store.DeleteSavedPackage(pkg.ID); err != nil {
		t.Fatalf("Go disagrees with Rust on idempotent deletion: %v", err)
	}
	if _, err := store.LookupSavedPackage(pkg.ID, pkg.Commit, true); !errors.Is(err, registry.ErrSavedRemoved) {
		t.Fatalf("Go still offers the removed package: %v", err)
	}
	if _, err := store.LookupSavedPackage(pkg.ID, pkg.Commit, false); err != nil {
		t.Fatalf("removal lost the pinned revision: %v", err)
	}
	if os.Getenv("AGENTPACK_RECORD_PARITY") != "" {
		var concrete []cache.TreeFile
		err := filepath.WalkDir(received, func(path string, entry fs.DirEntry, err error) error {
			if err != nil || entry.IsDir() {
				return err
			}
			info, err := entry.Info()
			if err != nil {
				return err
			}
			name, err := filepath.Rel(received, path)
			if err != nil {
				return err
			}
			body, err := os.ReadFile(path)
			if err != nil {
				return err
			}
			concrete = append(concrete, cache.TreeFile{Path: filepath.ToSlash(name), Data: body, Executable: info.Mode()&0111 != 0})
			return nil
		})
		if err != nil {
			t.Fatal(err)
		}
		recordGoParity(t, "saved.json", []any{map[string]any{"id": pkg.ID, "cache_key": pkg.CacheKey, "revision": pkg.Revision, "content_hash": pkg.ContentHash,
			"executable": hasScript.Mode()&0111 != 0, "files": concrete, "removed": true, "pin_retained": true}})
	}
	runMerge := func(t *testing.T, packID, siblingManifest string, linked bool) {
		ctx := t.Context()
		reference, err := registry.New(t.TempDir())
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { _ = reference.Close() })
		var folded string
		var startingStamp string
		var restarted <-chan error
		for _, destination := range []*registry.Store{store, reference} {
			inputs := registry.CaptureInput{
				ID: packID, Name: "Merge fixture", Project: "fixture-project", SourceNode: "go-node",
				Manifest: []byte("name = 'base'\n"), Lock: []byte("lockfile_version = 2\n"), CreatedAt: time.Unix(1, 0).UTC(),
			}
			_, parent, err := destination.Capture(inputs)
			if err != nil {
				t.Fatal(err)
			}
			if linked && destination == store {
				key := "github.com/fixture/linked-pack"
				folded = paths.FoldedPackRoot(rustNode.options.Home, key)
				if err := rustNode.store.PutProjectPack(ctx, state.ProjectPack{Key: key, Location: "agentpack", AgentpackID: packID, Name: inputs.Name}); err != nil {
					t.Fatal(err)
				}
				if err := os.MkdirAll(folded, 0700); err != nil {
					t.Fatal(err)
				}
				for name, data := range map[string][]byte{"agentpack.toml": inputs.Manifest, "pack.lock": inputs.Lock} {
					if err := os.WriteFile(filepath.Join(folded, name), data, 0600); err != nil {
						t.Fatal(err)
					}
				}
				digest, err := registry.PackDigest(folded, parent.ID)
				if err != nil {
					t.Fatal(err)
				}
				startingStamp = parent.ID + " " + digest + "\n"
				if err := os.WriteFile(filepath.Join(folded, ".project-pack"), []byte(startingStamp), 0600); err != nil {
					t.Fatal(err)
				}
			}
			if linked && destination == store && canReload {
				restarted = recordLinkedPackReload(t, rustNode, folded)
			}
			inputs.ParentIDs = []string{parent.ID}
			inputs.Manifest = []byte("name = 'updated'\n")
			inputs.Label, inputs.CreatedAt = "first", time.Unix(2, 0).UTC()
			_, sibling, err := destination.Capture(inputs)
			if err != nil {
				t.Fatal(err)
			}
			// Capture deduplicates equivalent heads on one node. Insert the concurrent peer object.
			if siblingManifest != "" {
				sibling.Manifest = siblingManifest
			}
			sibling.ID, sibling.Label, sibling.SourceNode, sibling.CreatedAt = "", "second", "other-node", time.Unix(3, 0).UTC()
			data, err := json.Marshal(sibling)
			if err != nil {
				t.Fatal(err)
			}
			digest := sha256.Sum256(data)
			if _, err := destination.StateStore().DB.ExecContext(ctx, "INSERT INTO registry_objects(digest,body) VALUES(?,?)", hex.EncodeToString(digest[:]), string(data)); err != nil {
				t.Fatal(err)
			}
		}
		if pack, _, err := store.Get(packID); err != nil || len(pack.Heads) != 2 {
			t.Fatalf("expected two unmerged heads on the peer: %+v, %v", pack, err)
		}
		if err := reference.MergeHeads(); err != nil {
			t.Fatal(err)
		}
		want, revisions, err := reference.Get(packID)
		if err != nil || len(want.Heads) != 1 || len(want.Revisions) != 4 {
			t.Fatalf("Go merge: %+v, %v", want, err)
		}
		recordOrigin(t, goNode, "origin.json", libraryReplayChange)
		request, err := http.NewRequestWithContext(ctx, http.MethodPost, base+"/api/library/replication/sync", strings.NewReader(`{"peer":"go-node"}`))
		if err != nil {
			t.Fatal(err)
		}
		request.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "viewer"})
		request.Header.Set("Origin", base)
		response, err := client.Do(request)
		if err != nil {
			t.Fatal(err)
		}
		response.Body.Close()
		if response.StatusCode != 200 {
			t.Fatalf("request Library pull: %d", response.StatusCode)
		}
		if restarted != nil {
			select {
			case err := <-restarted:
				if err != nil {
					t.Fatal(err)
				}
			case <-ctx.Done():
				t.Fatal("linked Library revision did not request an idle reload")
			}
		}
		publication, cancel := context.WithTimeout(ctx, 2*time.Second)
		defer cancel()
		for {
			var available bool
			if err := rustNode.store.Reader.QueryRowContext(publication, "SELECT EXISTS(SELECT 1 FROM registry_objects WHERE digest=?)", want.Heads[0]).Scan(&available); err != nil {
				t.Fatalf("Rust did not publish the same revision as Go: %v", err)
			}
			if available && linked {
				stamp, err := os.ReadFile(filepath.Join(folded, ".project-pack"))
				if err != nil {
					t.Fatal(err)
				}
				available = strings.HasPrefix(string(stamp), want.Heads[0]+" ")
			}
			if available {
				break
			}
			runtime.Gosched()
		}
		if linked {
			manifest, err := os.ReadFile(filepath.Join(folded, "agentpack.toml"))
			if err != nil {
				t.Fatal(err)
			}
			for _, revision := range revisions {
				if revision.ID == want.Heads[0] && revision.Manifest != string(manifest) {
					t.Fatalf("linked manifest = %q, want %q", manifest, revision.Manifest)
				}
			}
		}
		if _, _, err := pullState(ctx, goNode.store, client, peer, nil); err != nil {
			t.Fatal(err)
		}
		got, _, err := store.Get(packID)
		if err != nil || len(got.Heads) != 1 || got.Heads[0] != want.Heads[0] {
			t.Fatalf("Go rejected Rust merge: %+v, %v", got, err)
		}
		var manifest string
		for _, revision := range revisions {
			if revision.ID == want.Heads[0] {
				manifest = revision.Manifest
			}
		}
		recordGoParity(t, "merge.json", []any{map[string]any{"id": packID, "head": want.Heads[0], "revisions": len(want.Revisions), "manifest": manifest, "starting_stamp": startingStamp}})
		if linked {
			recordIdleReloadWire(t)
		}
	}
	t.Run("Rust merges equivalent Library heads", func(t *testing.T) {
		runMerge(t, "mergefixture00000000000000000000", "", false)
	})
	t.Run("Rust merges independent Library edits", func(t *testing.T) {
		runMerge(t, "mergefixture00000000000000000001", "name = 'base'\n[modes]\n[modes.focused]\nbase = 'none'\n", true)
	})

	t.Run("Go peer inspects a Rust draft destination", func(t *testing.T) {
		checkout, err := filepath.EvalSymlinks(t.TempDir())
		if err != nil {
			t.Fatal(err)
		}
		for name, data := range map[string]string{"agentpack.toml": "name = 'draft'\n[dependencies]\n", "pack.lock": "lockfile_version = 2\n"} {
			if err := os.WriteFile(filepath.Join(checkout, name), []byte(data), 0600); err != nil {
				t.Fatal(err)
			}
		}
		identity, err := network.FolderIdentity(checkout)
		if err != nil {
			t.Fatal(err)
		}
		now := time.Now()
		if err := session.UpsertSession(t.Context(), rustNode.store.DB, session.SessionInfo{
			ID: "session-library-draft", Directory: checkout, DefinitionRoot: checkout, FolderID: identity,
			NodeID: "rust-node", Transport: "acp", Harness: "codex", Mode: "default", StartedAt: now, LastUsed: now, EndedAt: now,
		}); err != nil {
			t.Fatal(err)
		}
		draft, err := store.SaveDraft(registry.DraftInput{
			Node: "rust-node", Directory: checkout, FolderIdentity: identity,
			Item: "github.com/fixture/skill@" + strings.Repeat("a", 40), Reason: "fixture",
		})
		if err != nil {
			t.Fatal(err)
		}
		data, err := json.Marshal(draft)
		if err != nil {
			t.Fatal(err)
		}
		request, err := http.NewRequestWithContext(t.Context(), http.MethodPost, peer.String()+"/api/library/draft-state", strings.NewReader(string(data)))
		if err != nil {
			t.Fatal(err)
		}
		request.Header.Set("Content-Type", "application/json")
		response, err := client.Do(request)
		if err != nil {
			t.Fatal(err)
		}
		defer response.Body.Close()
		var state registry.DraftState
		if err := json.NewDecoder(response.Body).Decode(&state); err != nil || response.StatusCode != 200 {
			t.Fatalf("Rust draft state on the mesh: %d, %v", response.StatusCode, err)
		}
		want, err := store.DraftStateOf(draft, checkout)
		if err != nil {
			t.Fatal(err)
		}
		want.Reachable, want.FolderIdentity = true, identity
		wantJSON, _ := json.Marshal(want)
		gotJSON, _ := json.Marshal(state)
		if string(wantJSON) != string(gotJSON) || state.CurrentDiff == nil {
			t.Fatalf("Go draft state %s differs from Rust %s", wantJSON, gotJSON)
		}
	})

	t.Run("Rust collects a replicated project tombstone", func(t *testing.T) {
		ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
		defer cancel()
		const packID = "mergefixture00000000000000000002"
		_, revision, err := store.Capture(registry.CaptureInput{
			ID: packID, Name: "Collect fixture", SourceNode: "go-node", Project: "fixture-project",
			Manifest: []byte("name = 'obsolete'\n"), Lock: []byte("lockfile_version = 2\n"),
		})
		if err != nil {
			t.Fatal(err)
		}
		tombstone, err := store.DeleteAgentpack(packID)
		if err != nil {
			t.Fatal(err)
		}
		request, err := http.NewRequestWithContext(ctx, http.MethodPost, base+"/api/library/replication/sync", strings.NewReader("{\"peer\":\"go-node\"}"))
		if err != nil {
			t.Fatal(err)
		}
		request.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "viewer"})
		request.Header.Set("Origin", base)
		response, err := client.Do(request)
		if err != nil {
			t.Fatal(err)
		}
		response.Body.Close()
		if response.StatusCode != 200 {
			t.Fatalf("request Library pull: %d", response.StatusCode)
		}
		for {
			var received, retained bool
			err := rustNode.store.Reader.QueryRowContext(ctx, "SELECT EXISTS(SELECT 1 FROM registry_tombstones WHERE digest=?), EXISTS(SELECT 1 FROM registry_objects WHERE digest=?)", tombstone.ID, revision.ID).Scan(&received, &retained)
			if err != nil {
				t.Fatalf("Rust did not collect the tombstoned project: %v", err)
			}
			if received && !retained {
				break
			}
			time.Sleep(10 * time.Millisecond)
		}
	})

	t.Run("Rust authors and Go reads", func(t *testing.T) {
		ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
		defer cancel()
		t.Setenv("GIT_CONFIG_GLOBAL", os.DevNull)
		t.Setenv("GIT_CONFIG_NOSYSTEM", "1")
		checkout, err := filepath.EvalSymlinks(t.TempDir())
		if err != nil {
			t.Fatal(err)
		}
		git := exec.CommandContext(ctx, "git", "init", "-q")
		git.Dir = checkout
		if out, err := git.CombinedOutput(); err != nil {
			t.Fatalf("git init: %v %s", err, out)
		}
		const content = "# Authored by the Rust gateway\n"
		const location = ".claude/skills/authored/SKILL.md"
		path := filepath.Join(checkout, filepath.FromSlash(location))
		if err := os.MkdirAll(filepath.Dir(path), 0700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, []byte(content), 0600); err != nil {
			t.Fatal(err)
		}
		folder, err := network.FolderIdentity(checkout)
		if err != nil {
			t.Fatal(err)
		}
		if err := session.UpsertSession(ctx, rustNode.store.DB, session.SessionInfo{ID: "library-author", Directory: checkout, FolderID: folder, NodeID: "rust-node", Transport: "acp", Harness: "codex", Mode: "default", StartedAt: time.Now(), LastUsed: time.Now()}); err != nil {
			t.Fatal(err)
		}
		hash := cache.TreeFilesDigest([]cache.TreeFile{{Path: "skills/authored/SKILL.md", Data: []byte(content)}})
		body, err := json.Marshal(map[string]any{"directory": checkout, "name": "fixture-rust", "operation_id": strings.Repeat("d", 32), "items": []map[string]string{{"id": "skill:authored", "content_hash": hash}}})
		if err != nil {
			t.Fatal(err)
		}
		request, err := http.NewRequestWithContext(ctx, http.MethodPost, base+"/api/library/packages", strings.NewReader(string(body)))
		if err != nil {
			t.Fatal(err)
		}
		request.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "viewer"})
		request.Header.Set("Origin", base)
		response, err := client.Do(request)
		if err != nil {
			t.Fatal(err)
		}
		var authored registry.SavedPackage
		err = json.NewDecoder(response.Body).Decode(&authored)
		response.Body.Close()
		if response.StatusCode != 200 || err != nil || authored.ID == "" {
			t.Fatalf("Rust did not author package: %d, %v", response.StatusCode, err)
		}
		if _, _, err := pullState(ctx, goNode.store, client, peer, nil); err != nil {
			t.Fatal(err)
		}
		pin, err := store.LookupSavedPackage(authored.ID, authored.Commit, true)
		if err != nil || pin.ContentHash != authored.ContentHash {
			t.Fatalf("Go rejected replicated Rust pin: %+v, %v", pin, err)
		}
		request, err = http.NewRequestWithContext(ctx, http.MethodGet, peer.String()+"/api/cache/"+authored.CacheKey+"?hash="+url.QueryEscape(authored.ContentHash), nil)
		if err != nil {
			t.Fatal(err)
		}
		response, err = client.Do(request)
		if err != nil {
			t.Fatal(err)
		}
		defer response.Body.Close()
		if response.StatusCode != 200 {
			t.Fatalf("Rust peer did not serve its authored bytes: %d", response.StatusCode)
		}
		received := t.TempDir()
		if err := cache.ExtractPeerTar(response.Body, received); err != nil {
			t.Fatal(err)
		}
		if b, err := os.ReadFile(filepath.Join(received, "skills", "authored", "SKILL.md")); err != nil || string(b) != content {
			t.Fatalf("Go got a different authored skill: %v", err)
		}
		mu.Lock()
		defer mu.Unlock()
		recordGoParity(t, "peer.json", identity)
		recordGoParity(t, "authored.json", []any{map[string]any{"location": location, "content": content, "input": json.RawMessage(strings.ReplaceAll(string(body), checkout, "$CHECKOUT")), "status": http.StatusOK, "content_hash": pin.ContentHash}})
	})
}

func recordLinkedPackReload(t *testing.T, gateway *Gateway, folded string) <-chan error {
	t.Helper()
	const id = "session-linked-pack-reload"
	token := network.RandomToken()
	restarted := make(chan error, 1)
	worker := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Authorization") != "Bearer "+token {
			http.Error(w, "unauthorized", http.StatusUnauthorized)
			return
		}
		switch r.URL.Path {
		case "/state":
			fmt.Fprint(w, `{"running":true,"interactive":true}`)
		case "/restart":
			check := func() error {
				if r.Method != http.MethodPost || r.URL.Query().Get("when") != "idle" || r.Header.Get("Idempotency-Key") == "" {
					return errors.New("linked revision did not request an idempotent idle restart")
				}
				bundle, err := paths.StagingBundleDir(folded, "default", "plugins")
				if err != nil {
					return err
				}
				if _, err := os.Stat(filepath.Join(bundle, "..", "..", ".staged.json")); err != nil {
					return fmt.Errorf("reloaded before publishing the reconciled stage: %w", err)
				}
				return nil
			}
			select {
			case restarted <- check():
				recordGoParity(t, "reload.json", []string{r.Method, r.URL.RequestURI()})
			default:
			}
			fmt.Fprint(w, `{"deferred":true}`)
		default:
			http.NotFound(w, r)
		}
	}))
	t.Cleanup(worker.Close)
	dir := filepath.Join(gateway.options.Home, "network", "sessions", id)
	if err := os.MkdirAll(dir, 0700); err != nil {
		t.Fatal(err)
	}
	if err := network.PublishWorkerEndpoint(dir, network.WorkerRecord{ID: id, Address: worker.Listener.Addr().String(), Secret: token}); err != nil {
		t.Fatal(err)
	}
	folder, err := network.FolderIdentity(folded)
	if err != nil {
		t.Fatal(err)
	}
	now := time.Now()
	if err := session.UpsertSession(t.Context(), gateway.store.DB, session.SessionInfo{
		ID: id, Directory: folded, DefinitionRoot: folded, FolderID: folder,
		ProjectKey: "github.com/fixture/linked-pack", Transport: "acp", Harness: "codex",
		Mode: "default", StartedAt: now, LastUsed: now,
		StartedBy: &session.Actor{Kind: "browser", User: testBrowserEmail, Incarnation: "mesh-owner"},
	}); err != nil {
		t.Fatal(err)
	}
	return restarted
}

func libraryReplayChange(c state.Change) bool {
	return c.Table == "registry_objects" || c.Table == "registry_heads" || c.Table == "registry_tombstones"
}

// The Go worker client supplies the wire reference; the replay checks that Rust sends it only after staging.
func recordIdleReloadWire(t *testing.T) {
	t.Helper()
	if os.Getenv("AGENTPACK_RECORD_PARITY") == "" {
		return
	}
	home := t.TempDir()
	const id = "session-library-reload-fixture"
	secret := strings.Repeat("a", 64)
	captured := make(chan []string, 1)
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Authorization") != "Bearer "+secret || r.Header.Get("Idempotency-Key") == "" {
			http.Error(w, "wrong caller", 403)
			return
		}
		captured <- []string{r.Method, r.URL.RequestURI()}
		fmt.Fprint(w, `{"deferred":true}`)
	}))
	defer server.Close()
	root := filepath.Join(home, "network", "sessions", id)
	if err := os.MkdirAll(root, 0700); err != nil {
		t.Fatal(err)
	}
	if err := network.PublishWorkerEndpoint(root, network.WorkerRecord{ID: id, Address: server.Listener.Addr().String(), Secret: secret}); err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithTimeout(t.Context(), time.Second)
	defer cancel()
	if deferred, err := network.RestartWorkerWhenIdle(ctx, home, id, "restart-fixture-operation"); err != nil || !deferred {
		t.Fatal(deferred, err)
	}
	recordGoParity(t, "reload.json", <-captured)
}
