//go:build linux || darwin

package gateway

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/registry"
)

func TestStagedVaultReadinessDoesNotEnableWrites(t *testing.T) {
	g, home := startCredentialGateway(t)
	g.options.Library.Store = replicaStore(t)
	if err := mesh.WriteSharingConfig(g.store, mesh.SharingConfig{Enabled: false}); err != nil {
		t.Fatal(err)
	}
	key := [32]byte{91, 4}
	directory := filepath.Join(home, "vault-keys")
	if err := os.Mkdir(directory, 0700); err != nil {
		t.Fatal(err)
	}
	path := filepath.Join(directory, "mesh.key")
	hello := func() mesh.PeerHello {
		t.Helper()
		reply := httptest.NewRecorder()
		request := httptest.NewRequest(http.MethodGet, "/peer", nil)
		g.ServePeer(reply, request, &mesh.Peer{ID: "verified-test-node"}, mesh.Identity{})
		var answer mesh.PeerHello
		if reply.Code != http.StatusOK || json.Unmarshal(reply.Body.Bytes(), &answer) != nil || answer.Schema != replicationVersion {
			t.Fatal("invalid peer response")
		}
		return answer
	}
	if answer := hello(); answer.VaultSecrets != nil {
		t.Fatal("unconfigured gateway advertised vault capability")
	}
	g.options.StageVaultReadiness = true
	if answer := hello(); answer.VaultSecrets != nil {
		t.Fatal("unprovisioned gateway advertised vault capability")
	}
	if err := os.WriteFile(path, key[:], 0600); err != nil {
		t.Fatal(err)
	}
	if answer := hello(); answer.VaultSecrets == nil || answer.VaultSecrets.SecretCapability != native.MeshSecretCapability(&key, true) || answer.VaultSecrets.ReaderRevision != mesh.VaultReaderRevision {
		t.Fatal("staged gateway did not advertise its provisioned reader")
	}
	if peerRoute(http.MethodGet, replicationPrefix+"vault-readiness") {
		t.Fatal("owner readiness check was routed to mesh callers")
	}
	var readiness struct {
		Readers bool   `json:"readers_ready"`
		Writes  *bool  `json:"sealed_writes_enabled"`
		Reason  string `json:"reason"`
	}
	if err := g.options.Library.Store.EnrollOwnMachine("registry-only"); err != nil {
		t.Fatal(err)
	}
	localCall(t, home, http.MethodGet, replicationPrefix+"vault-readiness", nil, &readiness)
	if !readiness.Readers || readiness.Writes == nil || *readiness.Writes {
		t.Fatal("local-only reader readiness was mistaken for a write authorization")
	}
	if err := g.options.Library.Store.EnrollPeer("absent"); err != nil {
		t.Fatal(err)
	}
	enrolled, err := g.vaultMeshPeers(t.Context())
	if err != nil || !slices.Equal(enrolled, []string{"absent"}) {
		t.Fatal("misread the full local mesh enrollment", err)
	}
	localCall(t, home, http.MethodGet, replicationPrefix+"vault-readiness", nil, &readiness)
	if readiness.Readers || readiness.Writes == nil || *readiness.Writes || !strings.Contains(readiness.Reason, "absent") {
		t.Fatal("an enrolled node without a fresh handshake did not block readiness")
	}
	// The verified probe results cover the original local enrollment only.
	capability := native.MeshSecretCapability(&key, true)
	if err := g.checkVaultReadiness(t.Context(), func(_ context.Context, _ mesh.SharingConfig, peers []string, schema int) (map[string]native.SecretCapability, error) {
		if !slices.Equal(peers, []string{"absent"}) || schema != replicationVersion {
			t.Fatal("readiness probe did not use the enrolled set and local schema")
		}
		return map[string]native.SecretCapability{"absent": capability}, nil
	}); err != nil {
		t.Fatal(err)
	}
	if err := g.checkVaultReadiness(t.Context(), func(_ context.Context, _ mesh.SharingConfig, _ []string, _ int) (map[string]native.SecretCapability, error) {
		if err := g.options.Library.Store.EnrollPeer("added-during-probe"); err != nil {
			t.Fatal(err)
		}
		return map[string]native.SecretCapability{"absent": capability, "added-during-probe": capability}, nil
	}); err == nil || !strings.Contains(err.Error(), "enrollment changed") {
		t.Fatal("readiness accepted a changed local enrollment")
	}
	id, err := g.saveMCPCredential(t.Context(), mcpCredential{Account: testBrowserEmail, Kind: mcp.CredentialEnv, Label: "fake", State: native.MCPCredentialState{Env: native.NewMCPEnvironment(map[string]string{"FAKE": "test"})}})
	if err != nil {
		t.Fatal(err)
	}
	if row, err := g.store.Credentials().MCP(t.Context(), id); err != nil || row.Sealed {
		t.Fatal("reader staging enabled sealed writes", err)
	}
}

// A can reach B, but only B can see C. A's readiness remains advisory when B
// admits C while A is checking its original membership.
func TestVaultReadinessCannotSeeEnrollmentBeyondAPartition(t *testing.T) {
	ctx := t.Context()
	a, home := startCredentialGateway(t)
	a.options.StageVaultReadiness = true
	a.options.Library.Store = replicaStore(t)
	b := replicaStore(t)
	key := [32]byte{89, 15}
	provisionVaultFixture(t, home, key)
	if err := a.options.Library.Store.EnrollMeshPeer(ctx, "b", registry.EnrollOnContact); err != nil {
		t.Fatal(err)
	}
	err := a.checkVaultReadiness(ctx, func(ctx context.Context, _ mesh.SharingConfig, peers []string, _ int) (map[string]native.SecretCapability, error) {
		if !slices.Equal(peers, []string{"b"}) {
			t.Fatal("unexpected local membership")
		}
		if err := b.EnrollMeshPeer(ctx, "c", registry.EnrollOnContact); err != nil {
			return nil, err
		}
		return map[string]native.SecretCapability{"b": native.MeshSecretCapability(&key, true)}, nil
	})
	if err != nil {
		t.Fatal(err)
	}
	if c, err := b.Peer("c"); err != nil || !c.Mesh || a.MeshPeer("c") {
		t.Fatalf("fixture did not create an enrollment visible only to B: %v", err)
	}
	if a.vault.writeFence != nil {
		t.Fatal("advisory local readiness enabled a writer")
	}
}
