//go:build linux || darwin

package mesh

import (
	"context"
	"crypto/tls"
	"encoding/hex"
	"os"
	"path/filepath"
	"slices"
	"testing"

	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/state"
	"github.com/olegpustovit/agentpack/internal/state/statetest"
	"github.com/olegpustovit/agentpack/internal/vaultfence"
)

func TestVaultAuthorityRolloutRequiresEveryEnrolledPeer(t *testing.T) {
	ctx := t.Context()
	home := t.TempDir()
	store := statetest.Open(t, home)
	if err := store.BindNode(ctx, "a"); err != nil {
		t.Fatal(err)
	}
	library, err := registry.NewWithStore(store, filepath.Join(home, "registry"))
	if err != nil {
		t.Fatal(err)
	}
	for _, id := range []string{"b", "c"} {
		if err := library.EnrollPeer(id); err != nil {
			t.Fatal(err)
		}
	}
	dir := filepath.Join(home, "vault-keys")
	if err := os.Mkdir(dir, 0700); err != nil {
		t.Fatal(err)
	}
	key := [32]byte{71, 3}
	if err := os.WriteFile(filepath.Join(dir, "mesh.key"), key[:], 0600); err != nil {
		t.Fatal(err)
	}
	capability := native.MeshSecretCapability(&key, true)
	reader := vaultfence.Reader{SecretCapability: capability, Revision: VaultReaderRevision}
	pin := [32]byte{5}
	client, err := vaultfence.NewClient("https://authority.example.test", "authority", "a", reader, &tls.Config{}, pin)
	if err != nil {
		t.Fatal(err)
	}
	if err := library.StageMeshAuthority(ctx, client); err != nil {
		t.Fatal(err)
	}
	roster := []string{"a", "b", "c"}
	wantPin := hex.EncodeToString(pin[:])
	capabilities := map[string]native.SecretCapability{"b": capability}
	probe := func(_ context.Context, _ SharingConfig, peers []string, schema int, pin, digest string) (map[string]native.SecretCapability, error) {
		if !slices.Equal(peers, []string{"b", "c"}) || schema != state.ReplicationVersion || pin != wantPin || digest != vaultRosterFingerprint(roster) {
			t.Fatalf("unexpected probe: %v %v %v %v", peers, schema, pin, digest)
		}
		return capabilities, nil
	}
	if err := checkVaultRollout(ctx, home, "a", wantPin, roster, capability, library, probe); err == nil {
		t.Fatal("unprovisioned peer passed rollout")
	}
	capabilities["c"] = native.MeshSecretCapability(&[32]byte{72}, true)
	if err := checkVaultRollout(ctx, home, "a", wantPin, roster, capability, library, probe); err == nil {
		t.Fatal("mismatched key passed rollout")
	}
	capabilities["c"] = capability
	if err := checkVaultRollout(ctx, home, "a", wantPin, roster, capability, library, probe); err != nil {
		t.Fatal(err)
	}
	if err := checkVaultRollout(ctx, home, "a", wantPin, roster[:2], capability, library, probe); err == nil {
		t.Fatal("authority omitted an enrolled peer")
	}
}
