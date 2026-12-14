package mesh

import (
	"encoding/json"
	"os"
	"path/filepath"
	"testing"

	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestCacheLocationsAdvertiseOnlyUnchangedVerifiedTrees(t *testing.T) {
	home := t.TempDir()
	store, err := state.Open(home)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = store.Close() })
	transfer := CacheTransfer{Home: home, Store: store}
	if err := store.BindNode(t.Context(), "node-local"); err != nil {
		t.Fatal(err)
	}
	key := cache.ComputeKey("verified-tree")
	root := filepath.Join(home, "cache", key)
	if err := os.MkdirAll(root, 0755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(root, "SKILL.md"), []byte("checked bytes"), 0644); err != nil {
		t.Fatal(err)
	}
	metadata, _, err := paths.TreeMetadata(root)
	if err != nil {
		t.Fatal(err)
	}
	digest, err := cache.TreeDigest(root)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(filepath.Join(home, "verified"), 0755); err != nil {
		t.Fatal(err)
	}
	stamp, _ := json.Marshal(map[string]string{"content_hash": digest, "metadata": metadata})
	if err := os.WriteFile(filepath.Join(home, "verified", key+".json"), stamp, 0644); err != nil {
		t.Fatal(err)
	}
	missing := cache.ComputeKey("missing")
	if err := os.WriteFile(filepath.Join(home, "verified", missing+".json"), stamp, 0644); err != nil {
		t.Fatal(err)
	}
	if _, err := store.DB.Exec(`INSERT INTO cache_locations(cache_key,node_id,content_hash) VALUES (?,'peer','peer hash'),(?,'node-local','stale')`, missing, missing); err != nil {
		t.Fatal(err)
	}
	if err := transfer.AdvertiseLocations(t.Context()); err != nil {
		t.Fatal(err)
	}
	var hash string
	var size, verified int64
	if err := store.Reader.QueryRow("SELECT content_hash,size,verified_at FROM cache_locations WHERE node_id='node-local' AND cache_key=?", key).Scan(&hash, &size, &verified); err != nil || hash != digest || size != int64(len("checked bytes")) || verified == 0 {
		t.Fatalf("advertisement %s %d %d %v", hash, size, verified, err)
	}
	version, err := store.DBVersion(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	if err := transfer.AdvertiseLocations(t.Context()); err != nil {
		t.Fatal(err)
	}
	unchanged, err := store.DBVersion(t.Context())
	if err != nil || unchanged != version {
		t.Fatalf("unchanged scan churned state: %d -> %d %v", version, unchanged, err)
	}
	if err := os.WriteFile(filepath.Join(root, "SKILL.md"), []byte("changed bytes outside verification"), 0644); err != nil {
		t.Fatal(err)
	}
	if err := transfer.AdvertiseLocations(t.Context()); err != nil {
		t.Fatal(err)
	}
	var local, peer int
	if err := store.Reader.QueryRow("SELECT count(*) FROM cache_locations WHERE node_id='node-local'").Scan(&local); err != nil {
		t.Fatal(err)
	}
	if err := store.Reader.QueryRow("SELECT count(*) FROM cache_locations WHERE node_id='peer'").Scan(&peer); err != nil {
		t.Fatal(err)
	}
	if local != 0 || peer != 1 {
		t.Fatalf("stale pruning touched peers: local=%d peer=%d", local, peer)
	}
}
