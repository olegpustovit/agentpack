//go:build linux || darwin

package gateway

import (
	"bytes"
	"context"
	"encoding/base64"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/harness/registry"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/state"
	"github.com/olegpustovit/agentpack/internal/vaultfence"
)

func provisionVaultFixture(t *testing.T, home string, key [32]byte) {
	t.Helper()
	dir := filepath.Join(home, "vault-keys")
	if err := os.Mkdir(dir, 0700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "mesh.key"), key[:], 0600); err != nil {
		t.Fatal(err)
	}
}

func relayVaultFixture(t *testing.T, from, to *Gateway, cursor *int64, table string, inspect func(state.Change)) {
	t.Helper()
	ctx := t.Context()
	exclude, err := to.store.SiteID(ctx)
	if err != nil {
		t.Fatal(err)
	}
	changes, next, err := from.store.Replicator().Changes(ctx, *cursor, exclude, 4<<20)
	if err != nil {
		t.Fatal(err)
	}
	changes = slices.DeleteFunc(changes, func(change state.Change) bool { return change.Table != table })
	for _, change := range changes {
		inspect(change)
	}
	if err := to.store.Replicator().Apply(ctx, changes); err != nil {
		t.Fatal(err)
	}
	*cursor = next
}

func TestSealedAgentSignInReplication(t *testing.T) {
	ctx := t.Context()
	source, sourceHome := startCredentialGateway(t)
	peer, peerHome := startCredentialGateway(t)
	key := [32]byte{82, 3}
	provisionVaultFixture(t, sourceHome, key)
	local := filepath.Join(sourceHome, "fixture-token.json")
	remote := filepath.Join(peerHome, "fixture-token.json")
	expiry := time.Date(2030, time.January, 1, 0, 0, 0, 0, time.UTC)
	first := []byte(`{"token":"fake-agent-first"}`)
	renewed := []byte(`{"token":"fake-agent-renewed"}`)
	resumed := []byte(`{"token":"fake-agent-resumed"}`)
	legacy := []byte(`{"token":"fake-agent-legacy"}`)
	held, renewals := false, 0
	agent := registry.Entry{Harness: harness.Harness{Target: harness.Agy}, Login: &harness.LoginSpec{
		Credential: func() string { return local }, FreshnessExpires: true, Freshness: func([]byte) time.Time { return expiry },
		Refresh: func(context.Context, []byte, time.Duration) ([]byte, error) {
			if !held {
				t.Error("provider contacted outside the fence")
			}
			renewals++
			return renewed, nil
		},
	}}
	legacyAgent := registry.Entry{Harness: harness.Harness{Target: harness.Codex}, Login: &harness.LoginSpec{Credential: func() string { return local }}}
	saved := network.Agents
	network.Agents = []registry.Entry{agent, legacyAgent}
	t.Cleanup(func() { network.Agents = saved })
	sealedID, legacyID := agentCredentialKey(agent.Target, local), agentCredentialKey(legacyAgent.Target, local)
	self, err := source.store.NodeID(ctx)
	if err != nil {
		t.Fatal(err)
	}
	check := func(err error) {
		t.Helper()
		if err != nil {
			t.Fatal(err)
		}
	}
	check(source.publishAgentCredential(ctx, legacyID, sharedAgentCredential{Data: legacy, Rev: 1}))
	fence := func(_ context.Context, capability native.SecretCapability, write func() error) error {
		if capability != native.MeshSecretCapability(&key, true) || held {
			t.Fatal("wrong key capability or nested fence")
		}
		held = true
		defer func() { held = false }()
		return write()
	}
	source.vault.writeFence = fence
	check(source.publishAgentCredential(ctx, sealedID, sharedAgentCredential{Data: first, Rev: 1, Node: self}))
	check(source.publishAgentCredential(ctx, legacyID, sharedAgentCredential{Data: legacy, Rev: 2}))

	raw := func(g *Gateway, rev int64, sealRevision uint64, signedIn bool) sealedAgentCell {
		t.Helper()
		value, sealed, err := g.store.Credentials().Agent(ctx, sealedID, false)
		check(err)
		var cell sealedAgentCell
		check(json.Unmarshal(value, &cell))
		if !sealed || cell.Format != vaultSealFormat || cell.Revision != sealRevision || cell.Rev != rev || cell.SignedIn != signedIn || len(cell.Payload) == 0 {
			t.Fatalf("expected sealed sign-in rev %d, seal revision %d", rev, sealRevision)
		}
		return cell
	}
	inspect := func(change state.Change) {
		if id, _ := state.TextKey(change.PK); id == sealedID {
			for _, token := range [][]byte{first, renewed, resumed} {
				if bytes.Contains(change.Value.Data, token) || bytes.Contains(change.Value.Data, []byte(base64.StdEncoding.EncodeToString(token))) {
					t.Fatal("replication contained unsealed agent data")
				}
			}
		}
	}
	var sourceCursor, peerCursor int64
	relayVaultFixture(t, source, peer, &sourceCursor, "agent_credentials", inspect)
	initial := raw(peer, 1, 1, true)
	if _, err := peer.sharedAgentCredential(ctx, sealedID); err == nil {
		t.Fatal("sealed credential opened without a key")
	}
	rows, err := peer.sharedSignIns(ctx)
	check(err)
	if len(rows) != 2 || rows[0].State != "shared" || !rows[0].ExpiresAt.Equal(expiry) || rows[0].PublisherNode != self || rows[1].State != "shared" {
		t.Fatal("mixed sign-in metadata was unavailable without a key")
	}
	metadata, _, err := peer.store.Credentials().Agent(ctx, sealedID, true)
	check(err)
	if strings.Contains(string(metadata), "sealed_payload") {
		t.Fatal("metadata read loaded ciphertext")
	}
	legacyValue, err := peer.sharedAgentCredential(ctx, legacyID)
	check(err)
	if legacyValue.sealed || !bytes.Equal(legacyValue.Data, legacy) || legacyValue.Rev != 2 {
		t.Fatal("existing legacy sign-in did not round-trip")
	}
	provisionVaultFixture(t, peerHome, key)
	tampered := initial
	tampered.SignedIn = false
	encoded, err := json.Marshal(tampered)
	check(err)
	if _, rejected, err := openSealedAgent(vaultCodec{codec: native.InstalledSecretCodec(), key: &key}, sealedID, encoded); err == nil || rejected.Present() {
		t.Fatal("mismatched sealed metadata released a sign-in")
	}
	if installed, err := peer.syncAgentCredential(ctx, agent.Target, agent.Login, remote, "peer", false); err != nil || !installed {
		t.Fatal("sealed sign-in was not installed", err)
	}
	check(os.WriteFile(local, first, 0600))
	source.vault.writeFence = nil
	if _, err := source.syncAgentCredential(ctx, agent.Target, agent.Login, local, self, false); !errors.Is(err, errVaultWriteFence) || renewals != 0 {
		t.Fatal("unfenced renewal reached provider", err)
	}
	loggedOut := false
	if err := source.stopSharingAgentCredential(ctx, agent.Target, agent.Login, func(context.Context) error { loggedOut = true; return nil }); !errors.Is(err, errVaultWriteFence) || loggedOut {
		t.Fatal("unfenced logout performed a provider action", err)
	}
	if err := source.publishAgentCredential(ctx, sealedID, sharedAgentCredential{Data: resumed, Rev: 2}); err == nil {
		t.Fatal("legacy writer replaced a sealed sign-in")
	}
	source.vault.writeFence = fence
	if installed, err := source.syncAgentCredential(ctx, agent.Target, agent.Login, local, self, false); err != nil || !installed || renewals != 1 {
		t.Fatal("expected one fenced renewal", err)
	}
	next := raw(source, 2, 2, true)
	if bytes.Equal(initial.Payload, next.Payload) {
		t.Fatal("agent renewal reused prior ciphertext")
	}
	// The peer's later publication still has the lower sign-in revision.
	peer.vault.writeFence = fence
	check(peer.publishAgentCredential(ctx, sealedID, sharedAgentCredential{Data: resumed, Rev: 1, Node: "peer"}))
	relayVaultFixture(t, peer, source, &peerCursor, "agent_credentials", inspect)
	raw(source, 2, 2, true)
	check(source.stopSharingAgentCredential(ctx, agent.Target, agent.Login, nil))
	relayVaultFixture(t, source, peer, &sourceCursor, "agent_credentials", inspect)
	raw(peer, 3, 3, false)
	rows, err = peer.sharedSignIns(ctx)
	check(err)
	if rows[0].State != "stopped" || !rows[0].ExpiresAt.IsZero() {
		t.Fatal("sealed sign-out was not reflected in metadata")
	}
	if installed, err := peer.syncAgentCredential(ctx, agent.Target, agent.Login, remote, "peer", false); err != nil || installed {
		t.Fatal("signed-out peer installed or republished an old file", err)
	}
	raw(peer, 3, 3, false)
	file, err := os.ReadFile(remote)
	check(err)
	if !bytes.Equal(file, first) {
		t.Fatal("sign-out deleted or replaced the peer's existing file")
	}
	check(os.WriteFile(remote, resumed, 0600))
	_, err = peer.syncAgentCredential(ctx, agent.Target, agent.Login, remote, "peer", true)
	check(err)
	relayVaultFixture(t, peer, source, &peerCursor, "agent_credentials", inspect)
	raw(source, 4, 4, true)
	opened, err := source.sharedAgentCredential(ctx, sealedID)
	check(err)
	if !bytes.Equal(opened.Data, resumed) {
		t.Fatal("explicit sign-in did not resume sealed sharing")
	}
}

func TestStagedAgentSignInDeliveryKeepsProviderGates(t *testing.T) {
	ctx := t.Context()
	f := startFenceFixture(t)
	source, _ := stageFenceGateway(t, f, "a")
	peer, _ := stageFenceGateway(t, f, "b")
	path := filepath.Join(peer.options.Home, "fixture-auth.json")
	key := agentCredentialKey(harness.Agy, path)
	const value = `{"token":"fake-staged-agent-sign-in"}`
	signIn := sharedAgentCredential{Data: []byte(value), Rev: 4, Node: "a"}
	if err := source.publishAgentCredential(ctx, key, signIn); err != nil {
		t.Fatal(err)
	}
	var cursor int64
	relayVaultFixture(t, source, peer, &cursor, "agent_credentials", func(change state.Change) {
		if bytes.Contains(change.Value.Data, []byte(base64.StdEncoding.EncodeToString(signIn.Data))) {
			t.Fatal("staged sign-in entered replication in plaintext")
		}
	})
	before, sealed, err := peer.store.Credentials().Agent(ctx, key, false)
	if err != nil || !sealed {
		t.Fatalf("read replicated sign-in: %v", err)
	}
	f.partition.Store(true)
	login := &harness.LoginSpec{Credential: func() string { return path }, Refresh: func(context.Context, []byte, time.Duration) ([]byte, error) {
		t.Error("staged file delivery reached the provider refresh callback")
		return nil, nil
	}}
	if installed, err := peer.syncAgentCredential(ctx, harness.Agy, login, path, "b", false); err != nil || !installed {
		t.Fatalf("staged peer did not install its replicated sign-in during partition: %v", err)
	}
	if actual, err := os.ReadFile(path); err != nil || string(actual) != value {
		t.Fatalf("staged peer installed the wrong file: %v", err)
	}
	if installed, err := peer.syncAgentCredential(ctx, harness.Agy, login, path, "b", false); installed || !errors.Is(err, vaultfence.ErrDenied) {
		t.Fatalf("staged refresh did not stay gated: %v", err)
	}
	if err := peer.stopSharingAgentCredential(ctx, harness.Agy, login, func(context.Context) error {
		t.Error("staged logout reached its provider callback")
		return nil
	}); !errors.Is(err, vaultfence.ErrDenied) {
		t.Fatalf("staged logout did not stay gated: %v", err)
	}
	if after, _, err := peer.store.Credentials().Agent(ctx, key, false); err != nil || !bytes.Equal(before, after) {
		t.Fatalf("file delivery changed the replicated revision: %v", err)
	}
}
