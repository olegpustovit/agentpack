//go:build linux || darwin

package gateway

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"net/http"
	"slices"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestSealedGitHubCloneDelivery(t *testing.T) {
	checkGitHubCloneDelivery(t, func(g *Gateway) {
		provisionVaultFixture(t, g.options.Home, [32]byte{53, 78})
		g.vault.writeFence = func(_ context.Context, _ native.SecretCapability, write func() error) error {
			return write()
		}
	})
}

func TestSealedGitIdentityGitHubLoginAndKeys(t *testing.T) {
	checkGitIdentityGitHubLoginAndKeys(t, func(g *Gateway) {
		provisionVaultFixture(t, g.options.Home, [32]byte{51, 82})
		g.vault.writeFence = func(_ context.Context, _ native.SecretCapability, write func() error) error {
			return write()
		}
	})
}

func TestSealedGitIdentityMachineImport(t *testing.T) {
	checkGitIdentityMachineImport(t, func(g *Gateway) {
		provisionVaultFixture(t, g.options.Home, [32]byte{37, 92})
		g.vault.writeFence = func(_ context.Context, _ native.SecretCapability, write func() error) error {
			return write()
		}
	})
}

func TestSealedGitIdentityGitHubKeyRemoval(t *testing.T) {
	checkGitIdentityGitHubKeyRemoval(t, func(g *Gateway) {
		provisionVaultFixture(t, g.options.Home, [32]byte{81, 92})
		g.vault.writeFence = func(_ context.Context, _ native.SecretCapability, write func() error) error {
			return write()
		}
	})
}

func TestSealedGitIdentityReplication(t *testing.T) {
	ctx := t.Context()
	source, sourceHome := startCredentialGateway(t)
	peer, peerHome := startCredentialGateway(t)
	account := testBrowserEmail
	key := [32]byte{48, 77}
	provisionVaultFixture(t, sourceHome, key)
	check := func(err error) {
		t.Helper()
		if err != nil {
			t.Fatal(err)
		}
	}
	create := func(g *Gateway, name string, secret native.GitIdentitySecret) GitIdentityInfo {
		t.Helper()
		info, err := g.CreateGitIdentity(ctx, account, GitIdentityInput{Name: name, Email: strings.ToLower(name) + "@example.test"}, secret)
		check(err)
		return info
	}
	legacy := create(source, "Legacy", native.GitIdentitySecret{GHLogin: "legacy-user", GHToken: native.NewGitHubToken("fake-legacy-github-token")})
	if row, err := source.store.Credentials().GitIdentity(ctx, account, legacy.ID); err != nil || row.Sealed {
		t.Fatal("key provisioning enabled sealed writes", err)
	}
	fenced := 0
	fence := func(_ context.Context, capability native.SecretCapability, write func() error) error {
		if capability != native.MeshSecretCapability(&key, true) {
			t.Fatal("wrong Git identity key capability")
		}
		fenced++
		return write()
	}
	source.vault.writeFence = fence
	_, public, err := native.GenerateGitIdentityKey()
	check(err)
	sealed := create(source, "Sealed", native.GitIdentitySecret{SSHPrivate: native.NewSSHPrivateKey("fixture-not-a-real-private-key"), SSHPublic: public,
		GHToken: native.NewGitHubToken("fake-first-github-token"), GHLogin: "fixture-user", GHVerifiedEmails: []string{"verified@example.test"},
		GHNoreply: "noreply@example.test", GHScopes: []string{"repo"}, GHSSHAliases: []string{"github-fixture"}, KeyOnGitHub: true})
	check(source.store.Credentials().SetGitIdentityDefault(ctx, account, sealed.ID))

	raw := func(g *Gateway, revision uint64, generation int64, connected bool) sealedGitIdentity {
		t.Helper()
		var value string
		check(g.store.Reader.QueryRowContext(ctx, "SELECT secret FROM git_identities WHERE id=?", sealed.ID).Scan(&value))
		var cell sealedGitIdentity
		check(json.Unmarshal([]byte(value), &cell))
		if cell.Format != vaultSealFormat || cell.Revision != revision || cell.Generation != generation || cell.GHConnected != connected || len(cell.Payload) == 0 {
			t.Fatalf("expected sealed Git revision %d with generation %d", revision, generation)
		}
		if strings.Contains(value, "gh_token") || strings.Contains(value, "ssh_private") {
			t.Fatal("sealed Git row contained a clear secret field")
		}
		return cell
	}
	inspect := func(change state.Change) {
		if id, _ := state.TextKey(change.PK); id == sealed.ID && change.Column == "secret" {
			for _, forbidden := range []string{"fixture-not-a-real-private-key", "fake-first-github-token", "fake-newer-github-token", "fake-stale-github-token"} {
				if strings.Contains(string(change.Value.Data), forbidden) {
					t.Fatal("replication exposed sealed Git material")
				}
			}
		}
	}
	var sourceCursor, peerCursor int64
	first := raw(source, 1, 1, true)
	relayVaultFixture(t, source, peer, &sourceCursor, "git_identities", inspect)
	raw(peer, 1, 1, true)
	if _, err := peer.gitCredentials().GitIdentity(ctx, account, sealed.ID); err == nil {
		t.Fatal("sealed Git identity opened without a key")
	}
	var listing struct{ Identities []GitIdentityInfo }
	localCall(t, peerHome, http.MethodGet, "/api/git-identities", nil, &listing)
	i := slices.IndexFunc(listing.Identities, func(row GitIdentityInfo) bool { return row.ID == sealed.ID })
	if i < 0 || len(listing.Identities) != 2 {
		t.Fatal("mixed Git identities were not listed without the key")
	}
	info := listing.Identities[i]
	if info.GitHub == nil || !info.GitHub.Connected || info.GitHub.Login != "fixture-user" ||
		!slices.Equal(info.GitHub.Scopes, []string{"repo"}) || info.Key == nil || info.Key.PublicKey != public || !info.Key.OnGitHub ||
		!slices.Equal(info.GitHubSSHAliases, []string{"github-fixture"}) {
		t.Fatal("public Git metadata was lost")
	}
	github, err := peer.store.Credentials().ConnectedGitHubIdentities(ctx, account)
	check(err)
	if len(github) != 2 || !slices.ContainsFunc(github, func(info state.GitHubIdentityInfo) bool { return info.ID == sealed.ID && info.Login == "fixture-user" }) {
		t.Fatal("metadata-only GitHub listing lost a sealed connection")
	}
	_, selected, err := peer.resolveGitIdentity(ctx, account, session.SessionInfo{GitIdentity: &legacy.ID}, false)
	check(err)
	if selected.Material.Token.Digest() != native.NewGitHubToken("fake-legacy-github-token").Digest() {
		t.Fatal("an unrelated sealed row prevented explicit legacy selection")
	}
	provisionVaultFixture(t, peerHome, key)
	actor := session.BrowserActor(account)
	check(session.UpsertSession(ctx, peer.store.DB, session.SessionInfo{ID: "sealed-git-delivery", Transport: "acp", StartedBy: &actor, GitIdentity: &sealed.ID}))
	checkPeerDelivery := func(want string) {
		t.Helper()
		var delivered network.AgentSecrets
		localCall(t, peerHome, http.MethodGet, "/api/sessions/sealed-git-delivery/agent-env?git=1", nil, &delivered)
		if delivered.Env["GH_TOKEN"] != want || delivered.Env["GIT_SSH_COMMAND"] == "" || !slices.Equal(delivered.Credentials, []string{sealed.ID}) {
			t.Fatal("local worker did not receive the replicated Git identity")
		}
	}
	checkPeerDelivery("fake-first-github-token")
	read := func(g *Gateway) state.GitIdentity {
		t.Helper()
		row, err := g.gitCredentials().GitIdentity(ctx, account, sealed.ID)
		check(err)
		return row
	}
	if row := read(peer); row.Secret.GHToken != native.NewGitHubToken("fake-first-github-token") || row.Secret.SSHPrivate != native.NewSSHPrivateKey("fixture-not-a-real-private-key") {
		t.Fatal("Go rollback reader lost the sealed Git payload")
	}
	if err := peer.updateGitIdentitySecret(ctx, account, sealed.ID, func(*native.GitIdentitySecret) error {
		t.Error("an unfenced write reached the edit")
		return nil
	}); err == nil {
		t.Fatal("unfenced reader modified a sealed Git identity")
	}
	if err := peer.publishGitIdentityKeys(ctx, account, sealed.ID); !errors.Is(err, errVaultWriteFence) {
		t.Fatal("unfenced key upload did not stop at preflight", err)
	}
	peer.vault.writeFence = fence
	check(source.updateGitIdentitySecret(ctx, account, sealed.ID, func(secret *native.GitIdentitySecret) error {
		secret.GHScopes = append(secret.GHScopes, "read:org")
		return nil
	}))
	check(source.updateGitIdentitySecret(ctx, account, sealed.ID, func(secret *native.GitIdentitySecret) error {
		secret.GHToken = native.NewGitHubToken("fake-newer-github-token")
		return nil
	}))
	check(peer.updateGitIdentitySecret(ctx, account, sealed.ID, func(secret *native.GitIdentitySecret) error {
		secret.GHToken = native.NewGitHubToken("fake-stale-github-token")
		return nil
	}))
	relayVaultFixture(t, peer, source, &peerCursor, "git_identities", inspect)
	latest := raw(source, 3, 3, true)
	if string(first.Payload) == string(latest.Payload) {
		t.Fatal("Git credential update reused its envelope")
	}
	relayVaultFixture(t, source, peer, &sourceCursor, "git_identities", inspect)
	raw(peer, 3, 3, true)
	checkPeerDelivery("fake-newer-github-token")
	if read(peer).Secret.GHToken != native.NewGitHubToken("fake-newer-github-token") {
		t.Fatal("stale Git generation won")
	}
	check(peer.updateGitIdentitySecret(ctx, account, sealed.ID, func(secret *native.GitIdentitySecret) error {
		secret.GHToken, secret.GHScopes, secret.KeyOnGitHub = native.GitHubToken{}, nil, false
		return nil
	}))
	relayVaultFixture(t, peer, source, &peerCursor, "git_identities", inspect)
	raw(source, 4, 4, false)
	if row := read(source); row.Secret.GHToken.Present() || row.Secret.SSHPublic != public || !slices.Equal(row.Secret.GHSSHAliases, []string{"github-fixture"}) || fenced < 5 {
		t.Fatal("disconnect damaged independent SSH settings or bypassed the fence")
	}
	github, err = source.store.Credentials().ConnectedGitHubIdentities(ctx, account)
	check(err)
	if len(github) != 1 || github[0].ID != legacy.ID {
		t.Fatal("disconnected sealed identity remained in connected metadata")
	}
	check(source.store.Credentials().DeleteGitIdentity(ctx, account, sealed.ID))
	relayVaultFixture(t, source, peer, &sourceCursor, "git_identities", inspect)
	if _, err := peer.store.Credentials().GitIdentityMetadata(ctx, account, sealed.ID); !errors.Is(err, sql.ErrNoRows) {
		t.Fatal("sealed Git identity tombstone did not converge", err)
	}
}
