//go:build darwin || linux

package gateway

import (
	"context"
	"net/http"
	"net/url"
	"os"
	"os/user"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/registry"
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
	for _, key := range []string{"HOME", "USERPROFILE", "AGENTPACK_HOME", "CODEX_HOME", "CLAUDE_CONFIG_DIR", "GROK_HOME", "OPENCODE_DATA_DIR", "XDG_CONFIG_HOME", "XDG_DATA_HOME"} {
		dir := os.Getenv(key)
		if dir == "" && key != "HOME" && key != "AGENTPACK_HOME" {
			continue // TestMain clears overrides that fall back to the isolated home.
		}
		if !filepath.IsAbs(dir) {
			t.Fatalf("test requires isolated %s", key)
		}
		resolved, err := filepath.EvalSymlinks(dir)
		if os.IsNotExist(err) {
			resolved = filepath.Clean(dir)
		} else if err != nil {
			t.Fatal(err)
		}
		if relative, err := filepath.Rel(strings.ToLower(realHome), strings.ToLower(resolved)); err == nil && filepath.IsLocal(relative) {
			t.Fatalf("fixture refuses %s inside the login home", key)
		}
	}
	goNode, rustNode, _, base, addr := rustMeshPair(t, false, func(*Gateway) {})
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
		Name: "fixture", Node: id, Directory: t.TempDir(), Operation: strings.Repeat("b", 32), RequestDigest: hash,
		Source: registry.SavedPackageSource{Checkout: hash, Items: []registry.SavedPackageItem{
			{ID: "skill:fixture", Paths: []string{".claude/skills/fixture"}, ContentHash: cache.TreeFilesDigest(files)},
		}},
		Files: files,
	})
	if err != nil {
		t.Fatal(err)
	}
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
}
