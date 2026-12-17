//go:build linux || darwin

package gateway

import (
	"bytes"
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
	"golang.org/x/oauth2"
)

func TestMCPSealedStorageAndReplication(t *testing.T) {
	ctx := t.Context()
	source, sourceHome := startCredentialGateway(t)
	peer, peerHome := startCredentialGateway(t)
	key := [32]byte{45, 99}
	provision := func(home string) {
		t.Helper()
		dir := filepath.Join(home, "vault-keys")
		if err := os.Mkdir(dir, 0700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(dir, "mesh.key"), key[:], 0600); err != nil {
			t.Fatal(err)
		}
	}
	provision(sourceHome)
	fenced := 0
	fence := func(_ context.Context, local native.SecretCapability, write func() error) error {
		if err := native.CheckSecretWritePreflight(local, []string{"test-peer"}, map[string]native.SecretCapability{"test-peer": native.MeshSecretCapability(&key, true)}); err != nil {
			return err
		}
		fenced++
		return write()
	}
	save := func(g *Gateway, credential mcpCredential) string {
		t.Helper()
		id, err := g.saveMCPCredential(ctx, credential)
		if err != nil {
			t.Fatal(err)
		}
		return id
	}
	load := func(g *Gateway, id string) mcpCredential {
		t.Helper()
		credential, err := g.loadMCPCredential(ctx, id)
		if err != nil {
			t.Fatal(err)
		}
		return credential
	}
	expires := time.Date(2027, time.January, 1, 0, 0, 0, 0, time.UTC)
	legacy := mcpCredential{Account: testBrowserEmail, Kind: mcp.CredentialEnv, Label: "Legacy", State: native.MCPCredentialState{Status: mcpStatusConnected, Env: native.NewMCPEnvironment(map[string]string{"LEGACY_NAME": "fake-legacy-value"})}}
	legacyID := save(source, legacy)
	if row, err := source.store.Credentials().MCP(ctx, legacyID); err != nil || row.Sealed {
		t.Fatal("provisioning a key alone enabled writes", err)
	}
	credential := mcpCredential{Account: testBrowserEmail, Kind: mcp.CredentialOAuth, Match: "https://example.test/mcp", Label: "Sealed",
		Client: native.MCPOAuthClient{ClientID: "fixture", ClientSecret: "fake-client-value", Issuer: "https://issuer.example.test"},
		State: native.MCPCredentialState{Generation: 3, Status: mcpStatusConnected, Headers: native.NewMCPBridgeHeaders(map[string]string{"X-Test": "fake-header-value"}),
			Token: &native.MCPToken{AccessToken: "fake-access-value", RefreshToken: "fake-refresh-value", Expiry: expires}}}
	source.vault.writeFence = func(ctx context.Context, local native.SecretCapability, write func() error) error {
		return native.CheckSecretWritePreflight(local, []string{"test-peer"}, nil)
	}
	if _, err := source.saveMCPCredential(ctx, credential); err == nil {
		t.Fatal("saved with a missing peer handshake")
	}
	if rows, err := source.store.Credentials().MCPForAccount(ctx, testBrowserEmail); err != nil || len(rows) != 1 {
		t.Fatal("denied write altered local rows", err)
	}
	source.vault.writeFence = fence
	if again := save(source, legacy); again != legacyID {
		t.Fatal("legacy replacement changed identity")
	}
	if row, err := source.store.Credentials().MCP(ctx, legacyID); err != nil || row.Sealed {
		t.Fatal("opt-in converted an existing legacy row", err)
	}
	id := save(source, credential)
	if err := source.store.Credentials().SetMCPApproval(ctx, testBrowserEmail, id, "github.com/test/fixture", true); err != nil {
		t.Fatal(err)
	}

	checkNoSecrets := func(data string) {
		t.Helper()
		for _, secret := range []string{"fake-client-value", "fake-header-value", "fake-access-value", "fake-refresh-value", "fake-replacement-value"} {
			if strings.Contains(data, secret) {
				t.Fatal("sealed credential material escaped into stored state or metadata")
			}
		}
	}
	checkRow := func(g *Gateway, revision uint64, generation int64) (state.MCPCredential, mcpSealedCell) {
		t.Helper()
		row, err := g.store.Credentials().MCP(ctx, id)
		var cell mcpSealedCell
		if err != nil || !row.Sealed || row.Client != "" || json.Unmarshal([]byte(row.State), &cell) != nil ||
			cell.Format != vaultSealFormat || cell.Revision != revision || cell.Generation != generation || len(cell.Payload) == 0 {
			t.Fatalf("expected sealed revision %d generation %d: %v", revision, generation, err)
		}
		checkNoSecrets(row.State)
		return row, cell
	}
	var sourceCursor, peerCursor int64
	relay := func(from, to *Gateway, cursor *int64) {
		t.Helper()
		exclude, err := to.store.SiteID(ctx)
		if err != nil {
			t.Fatal(err)
		}
		changes, next, err := from.store.Replicator().Changes(ctx, *cursor, exclude, 4<<20)
		if err != nil {
			t.Fatal(err)
		}
		changes = slices.DeleteFunc(changes, func(change state.Change) bool {
			return change.Table != "mcp_credentials" && change.Table != "mcp_credential_approvals"
		})
		for _, change := range changes {
			if row, _ := state.TextKey(change.PK); row == id {
				checkNoSecrets(string(change.Value.Data))
			}
		}
		if err := to.store.Replicator().Apply(ctx, changes); err != nil {
			t.Fatal(err)
		}
		*cursor = next
	}
	_, initial := checkRow(source, 1, 3)
	relay(source, peer, &sourceCursor)
	checkRow(peer, 1, 3)
	if _, err := peer.loadMCPCredential(ctx, id); err == nil {
		t.Fatal("opened a sealed payload without a local key")
	}
	if _, err := peer.loadCodeMCPCredential(ctx, id); err == nil {
		t.Fatal("Code Mode admitted a sealed credential without a local key")
	}
	for _, credentialID := range []string{legacyID, id} {
		view, err := source.loadCodeMCPCredential(ctx, credentialID)
		if err != nil || view.Account != testBrowserEmail || view.State.Status != mcpStatusConnected {
			t.Fatalf("Code Mode metadata failed for %s: %v", credentialID, err)
		}
		if view.State.Token != nil || !view.State.Headers.IsZero() || !view.State.Env.IsZero() || view.Client.ClientSecret != "" {
			t.Fatal("Code Mode authorization received secret fields")
		}
	}
	var list struct{ Credentials []MCPCredentialInfo }
	localCall(t, peerHome, http.MethodGet, "/api/mcp/credentials", nil, &list)
	for _, want := range []struct{ id, name string }{{legacyID, "LEGACY_NAME"}, {id, "X-Test"}} {
		i := slices.IndexFunc(list.Credentials, func(info MCPCredentialInfo) bool { return info.ID == want.id })
		if i < 0 || !slices.Equal(list.Credentials[i].Names, []string{want.name}) {
			t.Fatal("metadata list omitted a credential or its names")
		}
		if want.id == id && (list.Credentials[i].Issuer != credential.Client.Issuer || !list.Credentials[i].ExpiresAt.Equal(expires) || len(list.Credentials[i].Plugins) != 1) {
			t.Fatal("sealed metadata or approval did not replicate")
		}
	}
	metadata, err := peer.store.Credentials().MCPMetadataForAccount(ctx, testBrowserEmail)
	if err != nil || len(metadata) != 2 {
		t.Fatal("metadata projection failed", err)
	}
	for _, row := range metadata {
		checkNoSecrets(row.Client + row.State)
		if row.Client != "" || strings.Contains(row.State, "sealed_payload") || strings.Contains(row.State, "fake-legacy-value") {
			t.Fatal("metadata projection loaded payload bytes")
		}
	}
	// The peer still has no key. Package approval and revocation need only account ownership.
	const module = "github.com/test/keyless"
	path := "/api/mcp/credentials/" + id + "/approvals"
	approval := map[string]string{"module": module}
	for range 2 {
		localCall(t, peerHome, http.MethodPost, path, approval, nil)
	}
	testBrowserSession(t, peer.auth, "other@example.test", "fixture-other-account")
	for _, method := range []string{http.MethodPost, http.MethodDelete} {
		request := httptest.NewRequest(method, peer.origin.String()+path, strings.NewReader(`{"module":"github.com/test/keyless"}`))
		request.Header.Set("Origin", peer.origin.String())
		request.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "fixture-other-account"})
		response := httptest.NewRecorder()
		peer.Handler().ServeHTTP(response, request)
		if response.Code != http.StatusNotFound {
			t.Fatalf("other account %s approval: %d", method, response.Code)
		}
	}
	assertApproval := func(want bool) {
		t.Helper()
		rows, err := peer.store.Credentials().MCPMetadataForAccount(ctx, testBrowserEmail)
		if err != nil {
			t.Fatal(err)
		}
		i := slices.IndexFunc(rows, func(row state.MCPCredential) bool { return row.ID == id })
		if i < 0 || slices.Contains(rows[i].Plugins, module) != want || !slices.Contains(rows[i].Plugins, "github.com/test/fixture") {
			t.Fatal("unexpected approval state")
		}
	}
	assertApproval(true)
	for range 2 {
		localCall(t, peerHome, http.MethodDelete, path, approval, nil)
	}
	assertApproval(false)
	_, unchanged := checkRow(peer, 1, 3)
	if !bytes.Equal(unchanged.Payload, initial.Payload) {
		t.Fatal("approval changed sealed payload")
	}
	provision(peerHome)
	opened := load(peer, id)
	if opened.Client.ClientSecret != credential.Client.ClientSecret || opened.State.Token == nil || opened.State.Token.RefreshToken != credential.State.Token.RefreshToken || staticHeader(opened.State.Headers, "X-Test") != "fake-header-value" {
		t.Fatal("sealed client and state did not round-trip")
	}
	if _, err := peer.saveMCPCredential(ctx, opened); err == nil {
		t.Fatal("legacy-only writer could replace a sealed row")
	}
	sameGeneration := opened.State
	sameGeneration.Status = mcpStatusNeedsLogin
	if err := peer.writeMCPState(ctx, id, sameGeneration); err == nil {
		t.Fatal("legacy-only writer could update a sealed row")
	}
	checkRow(peer, 1, 3)
	peer.vault.writeFence = fence
	if err := peer.writeMCPState(ctx, id, sameGeneration); err != nil {
		t.Fatal(err)
	}
	_, marked := checkRow(peer, 2, 3)
	if bytes.Equal(initial.Payload, marked.Payload) || load(peer, id).Client.ClientSecret != opened.Client.ClientSecret {
		t.Fatal("same-generation update failed to reseal or lost the client")
	}
	relay(peer, source, &peerCursor)
	row, relayed := checkRow(source, 2, 3)
	if !bytes.Equal(marked.Payload, relayed.Payload) || load(source, id).State.Status != mcpStatusNeedsLogin {
		t.Fatal("same-generation update did not converge as one opaque cell")
	}
	relayed.Revision++
	encoded, err := json.Marshal(relayed)
	if err != nil {
		t.Fatal(err)
	}
	row.State = string(encoded)
	if _, err := source.decodeMCPCredential(row); err == nil {
		t.Fatal("changing the seal revision left the payload readable")
	}
	credential.Client.ClientSecret = "fake-replacement-value"
	credential.State.Generation = 0
	if again := save(source, credential); again != id {
		t.Fatal("relogin changed sealed credential identity")
	}
	checkRow(source, 3, 4)
	if err := source.writeMCPState(ctx, id, sameGeneration); err != nil {
		t.Fatal(err)
	}
	checkRow(source, 3, 4)
	// The peer's later clock cannot beat the higher-generation replacement.
	if err := peer.writeMCPState(ctx, id, sameGeneration); err != nil {
		t.Fatal(err)
	}
	relay(peer, source, &peerCursor)
	checkRow(source, 3, 4)
	relay(source, peer, &sourceCursor)
	checkRow(peer, 3, 4)
	if load(peer, id).Client.ClientSecret != credential.Client.ClientSecret || fenced < 5 {
		t.Fatal("newer generation or write fence was bypassed")
	}
	source.vault.writeFence = nil
	if _, err := NodeRequest(ctx, sourceHome, http.MethodPost, "/api/mcp/credentials/revoke-all"); err == nil {
		t.Fatal("bulk sign-out wrote a sealed row outside the fence")
	}
	checkRow(source, 3, 4)
	source.vault.writeFence = fence
	var signOut map[string]int
	localCall(t, sourceHome, http.MethodPost, "/api/mcp/credentials/revoke-all", nil, &signOut)
	if signOut["revoked"] != 1 {
		t.Fatalf("sealed sign-out did not count the credential: %v", signOut)
	}
	relay(source, peer, &sourceCursor)
	sealedRow, cell := checkRow(peer, 4, 5)
	_, signedOut, err := openSealedMCP(vaultCodec{codec: native.SecretCodec{}, key: &key}, sealedRow)
	if err != nil || cell.Status != mcpStatusNeedsLogin || !cell.ExpiresAt.IsZero() || signedOut.State.Token != nil ||
		staticHeader(signedOut.State.Headers, "X-Test") != "fake-header-value" || signedOut.Client.ClientSecret != credential.Client.ClientSecret {
		t.Fatalf("sealed sign-out did not replicate a compatible envelope: %v", err)
	}
	if err := source.deleteMCPCredential(ctx, testBrowserEmail, id); err != nil {
		t.Fatal(err)
	}
	relay(source, peer, &sourceCursor)
	if _, err := peer.store.Credentials().MCP(ctx, id); !errors.Is(err, sql.ErrNoRows) {
		t.Fatal("sealed credential tombstone did not converge", err)
	}
	if load(peer, legacyID).State.Env.Merge(nil)["LEGACY_NAME"] != "fake-legacy-value" {
		t.Fatal("legacy credential was lost during sealed replication")
	}

	t.Run("refresh holds the fence across token rotation", func(t *testing.T) {
		self, err := source.store.NodeID(ctx)
		if err != nil {
			t.Fatal(err)
		}
		refreshID, fake := mcpDueCredential(t, source, self)
		t.Cleanup(func() { source.vault.writeFence = fence })
		denied := errors.New("test peer is unavailable")
		source.vault.writeFence = func(context.Context, native.SecretCapability, func() error) error { return denied }
		if err := source.refreshMCPToken(ctx, refreshID, 1); !errors.Is(err, denied) || fake.refreshes.Load() != 0 {
			t.Fatal("denied refresh reached the provider", err)
		}
		var held atomic.Bool
		fake.onRefresh = func() {
			if !held.Load() {
				t.Error("provider rotated the token outside the fence")
			}
		}
		source.vault.writeFence = func(_ context.Context, _ native.SecretCapability, write func() error) error {
			held.Store(true)
			defer held.Store(false)
			if err := write(); err != nil {
				return err
			}
			row, err := source.store.Credentials().MCP(ctx, refreshID)
			var cell mcpSealedCell
			if err != nil || row.Client != "" || json.Unmarshal([]byte(row.State), &cell) != nil || cell.Revision != 2 || cell.Generation != 2 {
				t.Fatal("rotated token was not committed sealed under the fence", err)
			}
			return nil
		}
		if err := source.refreshMCPToken(ctx, refreshID, 1); err != nil || fake.refreshes.Load() != 1 {
			t.Fatal("expected one successful fenced renewal", err)
		}
	})
}

func TestVaultRefreshLostProviderResponseCannotBeRecoveredFromLocalState(t *testing.T) {
	for _, tc := range []struct {
		name            string
		style           oauth2.AuthStyle
		outcome, status string
		attempts        int32
	}{
		{"known auth style", oauth2.AuthStyleInParams, "token endpoint unreachable", mcpStatusConnected, 1},
		{"auto auth style keeps a lost response ambiguous", oauth2.AuthStyleAutoDetect, "token endpoint unreachable", mcpStatusConnected, 1},
	} {
		t.Run(tc.name, func(t *testing.T) {
			ctx := t.Context()
			g, home := startCredentialGateway(t)
			provisionVaultFixture(t, home, [32]byte{89, 16})
			g.vault.writeFence = func(_ context.Context, _ native.SecretCapability, write func() error) error { return write() }
			self, err := g.store.NodeID(ctx)
			if err != nil {
				t.Fatal(err)
			}
			provider := newFakeMCPAuthServer(t)
			provider.mu.Lock()
			provider.refresh = "rt"
			provider.dropRefreshResponse = true
			provider.mu.Unlock()
			id, err := g.saveMCPCredential(ctx, mcpCredential{Account: testBrowserEmail, Kind: mcp.CredentialOAuth, Match: provider.URL + "/mcp", Label: "fake",
				Client: native.MCPOAuthClient{ClientID: "fake", TokenURL: provider.URL + "/token", AuthStyle: int(tc.style)},
				State:  native.MCPCredentialState{Generation: 1, Status: mcpStatusConnected, Renewer: self, Token: &native.MCPToken{AccessToken: "old", RefreshToken: "rt", IssuedAt: time.Now()}},
			})
			if err != nil {
				t.Fatal(err)
			}
			if err := g.refreshMCPToken(ctx, id, 1); err == nil || !strings.Contains(err.Error(), tc.outcome) {
				t.Fatalf("unexpected provider outcome: %v", err)
			}
			if provider.refreshes.Load() != 1 || provider.refreshAttempts.Load() != tc.attempts {
				t.Fatal("unexpected number of provider calls or rotations")
			}
			reopened, err := state.Open(home)
			if err != nil {
				t.Fatal(err)
			}
			defer reopened.Close()
			restarted := &Gateway{store: reopened, options: GatewayOptions{Home: home}}
			current, err := restarted.loadMCPCredential(ctx, id)
			if err != nil || !current.sealed || current.State.Generation != 1 || current.State.Status != tc.status || current.State.Token == nil || current.State.Token.RefreshToken != "rt" {
				t.Fatalf("publication invented a successful outcome: %v", err)
			}
			if err := restarted.refreshMCPToken(ctx, id, 1); err == nil || !strings.Contains(err.Error(), "requires a mesh write fence") {
				t.Fatalf("restart retried a sealed refresh without a production fence: %v", err)
			}
			if provider.refreshAttempts.Load() != tc.attempts {
				t.Fatal("restart contacted the provider again")
			}
		})
	}
}

func TestMCPRotationReservationWithVaultCodec(t *testing.T) {
	ctx := t.Context()
	g, home := startCredentialGateway(t)
	provisionVaultFixture(t, home, [32]byte{89, 17})
	c := g.store.Credentials()
	if err := c.PrepareMCPRotations(ctx); err != nil {
		t.Fatal(err)
	}
	err := g.withVaultReader(func(codec vaultCodec) error {
		seal := func(previous, next state.MCPCredential) (string, error) { return sealMCP(codec, previous, next) }
		id, err := c.SaveMCP(ctx, state.MCPCredential{Account: testBrowserEmail, Kind: mcp.CredentialOAuth, Label: "fake rotation", Client: "{\"client_id\":\"fake-first\"}", State: "{\"generation\":1}"}, "fake-staged-rotation", seal)
		if err != nil {
			return err
		}
		r, err := c.ReserveMCPRotation(ctx, id, 1, 7)
		if err != nil {
			return err
		}
		if err := c.DispatchMCPRotation(ctx, r); err != nil {
			return err
		}
		if err := c.CommitMCPRotation(ctx, r, "{\"generation\":2}", seal); err != nil {
			return err
		}
		r, err = c.ReserveMCPRotation(ctx, id, 2, 7)
		if err != nil {
			return err
		}
		if err := c.DispatchMCPRotation(ctx, r); err != nil {
			return err
		}
		if err := c.SupersedeMCPRotation(ctx, r, "{\"client_id\":\"fake-relogin\"}", "{\"generation\":1}", seal); err != nil {
			return err
		}
		row, err := g.loadMCPCredential(ctx, id)
		if err != nil {
			return err
		}
		if !row.sealed || row.State.Generation != 3 || row.Client.ClientID != "fake-relogin" || g.vault.writeFence != nil {
			return errors.New("staging changed the wrong credential or enabled the writer")
		}
		return nil
	})
	if err != nil {
		t.Fatal(err)
	}
}

func staticHeader(headers native.MCPBridgeHeaders, name string) string {
	target := make(http.Header)
	headers.Apply(target)
	return target.Get(name)
}

func sealedStaticSetup(t *testing.T) func(*Gateway) {
	return func(g *Gateway) {
		provisionVaultFixture(t, g.options.Home, [32]byte{37, 91})
		g.vault.writeFence = func(_ context.Context, _ native.SecretCapability, write func() error) error { return write() }
	}
}

func TestMCPSealedStaticDelivery(t *testing.T) {
	setup := sealedStaticSetup(t)
	t.Run("bridge", func(t *testing.T) { checkStaticMCPBridge(t, setup) })
	t.Run("project", func(t *testing.T) { checkOwnersOnlyVaultMatch(t, setup) })
}

func TestSealedProjectAppsOwnerAndVaultBoundary(t *testing.T) {
	checkProjectAppsOwnerAndVaultBoundary(t, sealedStaticSetup(t))
}

func TestMCPSealedStaticRemovalNeedsNoKey(t *testing.T) {
	ctx := t.Context()
	source, sourceHome := startCredentialGateway(t)
	peer, peerHome := startCredentialGateway(t)
	key := [32]byte{51, 94}
	provisionVaultFixture(t, sourceHome, key)
	source.vault.writeFence = func(_ context.Context, _ native.SecretCapability, write func() error) error { return write() }
	var ids []string
	for _, credential := range []mcpCredential{
		{Account: testBrowserEmail, Kind: mcp.CredentialHeader, Label: "Fixture header", State: native.MCPCredentialState{Headers: native.NewMCPBridgeHeaders(map[string]string{"X-Test": "fake header"})}},
		{Account: testBrowserEmail, Kind: mcp.CredentialEnv, Label: "Fixture env", State: native.MCPCredentialState{Env: native.NewMCPEnvironment(map[string]string{"FAKE_TOKEN": "fake env"})}},
	} {
		id, err := source.saveMCPCredential(ctx, credential)
		if err != nil {
			t.Fatal(err)
		}
		ids = append(ids, id)
		if err := source.store.Credentials().SetMCPApproval(ctx, testBrowserEmail, id, "github.com/test/fixture", true); err != nil {
			t.Fatal(err)
		}
	}
	relay := func(from, to *Gateway) {
		t.Helper()
		exclude, err := to.store.SiteID(ctx)
		if err != nil {
			t.Fatal(err)
		}
		changes, _, err := from.store.Replicator().Changes(ctx, 0, exclude, 4<<20)
		if err != nil {
			t.Fatal(err)
		}
		changes = slices.DeleteFunc(changes, func(change state.Change) bool {
			return change.Table != "mcp_credentials" && change.Table != "mcp_credential_approvals"
		})
		if err := to.store.Replicator().Apply(ctx, changes); err != nil {
			t.Fatal(err)
		}
	}
	relay(source, peer)
	testBrowserSession(t, peer.auth, "other@example.test", "fixture-other-account")
	for _, id := range ids {
		row, err := peer.store.Credentials().MCP(ctx, id)
		if err != nil || !row.Sealed {
			t.Fatalf("fixture is not sealed: %v", err)
		}
		if _, err := peer.loadMCPCredential(ctx, id); err == nil {
			t.Fatal("fixture opened without a key")
		}
		path := "/api/mcp/credentials/" + id
		request := httptest.NewRequest(http.MethodDelete, peer.origin.String()+path, nil)
		request.Header.Set("Origin", peer.origin.String())
		request.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "fixture-other-account"})
		response := httptest.NewRecorder()
		peer.Handler().ServeHTTP(response, request)
		if response.Code != http.StatusNotFound {
			t.Fatalf("cross-account delete status: %d", response.Code)
		}
		localCall(t, peerHome, http.MethodDelete, path, nil, nil)
		if _, err := peer.store.Credentials().MCP(ctx, id); !errors.Is(err, sql.ErrNoRows) {
			t.Fatalf("keyless delete left the row: %v", err)
		}
	}
	relay(peer, source)
	for _, id := range ids {
		if _, err := source.store.Credentials().MCP(ctx, id); !errors.Is(err, sql.ErrNoRows) {
			t.Fatalf("missing replicated tombstone: %v", err)
		}
		for _, node := range []*Gateway{source, peer} {
			var count int
			if err := node.store.Reader.QueryRowContext(ctx, "SELECT count(*) FROM mcp_credential_approvals WHERE credential_id=?", id).Scan(&count); err != nil || count != 0 {
				t.Fatalf("deletion left approvals: %d %v", count, err)
			}
		}
	}
}

func TestMCPSealedOAuthDeletionRevokesReplicatedSnapshot(t *testing.T) {
	ctx := t.Context()
	source, sourceHome := startCredentialGateway(t)
	peer, peerHome := startCredentialGateway(t)
	for _, g := range []*Gateway{source, peer} {
		provisionVaultFixture(t, g.options.Home, [32]byte{12, 49})
		g.vault.writeFence = func(_ context.Context, _ native.SecretCapability, write func() error) error { return write() }
	}

	const oldToken = "fake-removed-refresh"
	const newToken = "fake-replacement-refresh"
	const secret = "fake-client/secret"
	started, release, completed := make(chan struct{}), make(chan struct{}), make(chan struct{})
	var attempts atomic.Int32
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if attempts.Add(1) != 1 {
			t.Error("provider received an extra revocation")
			return
		}
		if err := r.ParseForm(); err != nil || r.Form.Get("token") != oldToken || r.Form.Get("token_type_hint") != "refresh_token" || r.Form.Has("client_id") {
			t.Error("provider did not receive the removed credential's refresh token")
		}
		if id, password, ok := r.BasicAuth(); !ok || id != "fake+client" || password != "fake-client%2Fsecret" {
			t.Error("provider did not receive the removed credential's client authentication")
		}
		rows, err := peer.store.Credentials().MCPForAccount(r.Context(), testBrowserEmail)
		if err != nil || len(rows) != 0 {
			t.Errorf("provider request preceded deletion commit: rows=%d err=%v", len(rows), err)
		}
		close(started)
		<-release
		w.WriteHeader(http.StatusBadGateway)
		close(completed)
	}))
	defer server.Close()
	defer close(release)

	credential := mcpCredential{Kind: mcp.CredentialOAuth, Label: "OAuth removal", Account: testBrowserEmail,
		Client: native.MCPOAuthClient{ClientID: "fake client", ClientSecret: secret, RevocationURL: server.URL},
		State:  native.MCPCredentialState{Generation: 1, Token: &native.MCPToken{RefreshToken: oldToken}}}
	save := func(g *Gateway) string {
		t.Helper()
		id, err := g.saveMCPCredential(ctx, credential)
		if err != nil {
			t.Fatal(err)
		}
		return id
	}
	relay := func(from, to *Gateway) {
		t.Helper()
		site, err := to.store.SiteID(ctx)
		if err != nil {
			t.Fatal(err)
		}
		changes, _, err := from.store.Replicator().Changes(ctx, 0, site, 4<<20)
		if err != nil {
			t.Fatal(err)
		}
		changes = slices.DeleteFunc(changes, func(c state.Change) bool { return c.Table != "mcp_credentials" })
		for _, c := range changes {
			for _, value := range []string{oldToken, newToken, secret} {
				if bytes.Contains(c.Value.Data, []byte(value)) {
					t.Fatal("OAuth secret appeared in replication")
				}
			}
		}
		if err := to.store.Replicator().Apply(ctx, changes); err != nil {
			t.Fatal(err)
		}
	}
	id := save(source)
	relay(source, peer)
	original, err := source.store.Credentials().MCP(ctx, id)
	if err != nil {
		t.Fatal(err)
	}
	replica, err := peer.store.Credentials().MCP(ctx, id)
	if err != nil || !replica.Sealed || replica.Client != "" || replica.State != original.State {
		t.Fatalf("peer did not receive the original ciphertext: %v", err)
	}

	const abortDelete = "CREATE TRIGGER test_oauth_delete_abort BEFORE DELETE ON mcp_credentials BEGIN SELECT RAISE(ABORT, 'fixture delete failure'); END"
	if _, err := peer.store.DB.ExecContext(ctx, abortDelete); err != nil {
		t.Fatal(err)
	}
	if err := peer.deleteMCPCredential(ctx, testBrowserEmail, id); err == nil || !strings.Contains(err.Error(), "fixture delete failure") {
		t.Fatalf("expected injected deletion failure, got %v", err)
	}
	if got, err := peer.store.Credentials().MCP(ctx, id); err != nil || got.State != replica.State || attempts.Load() != 0 {
		t.Fatalf("failed deletion changed the replica or contacted the provider: %v", err)
	}
	select {
	case <-started:
		t.Fatal("rolled-back deletion dispatched provider revocation")
	case <-time.After(100 * time.Millisecond):
	}
	if _, err := peer.store.DB.ExecContext(ctx, "DROP TRIGGER test_oauth_delete_abort"); err != nil {
		t.Fatal(err)
	}

	localCall(t, peerHome, http.MethodDelete, "/api/mcp/credentials/"+id, nil, nil)
	select {
	case <-started:
	case <-time.After(4 * time.Second):
		t.Fatal("fake provider did not receive revocation")
	}
	credential.State.Token.RefreshToken = newToken
	replacementID := save(peer)
	if replacementID == id {
		t.Fatal("replacement reused the removed row")
	}
	relay(peer, source)
	if _, err := source.store.Credentials().MCP(ctx, id); !errors.Is(err, sql.ErrNoRows) {
		t.Fatalf("removal did not replicate: %v", err)
	}
	select {
	case release <- struct{}{}:
	case <-time.After(4 * time.Second):
		t.Fatal("fake provider did not finish revocation")
	}
	<-completed
	var list struct{ Credentials []MCPCredentialInfo }
	localCall(t, sourceHome, http.MethodGet, "/api/mcp/credentials", nil, &list)
	if replacement, err := source.loadMCPCredential(ctx, replacementID); err != nil || !replacement.sealed || replacement.State.Token == nil || replacement.State.Token.RefreshToken != newToken || len(list.Credentials) != 1 || list.Credentials[0].ID != replacementID {
		t.Fatalf("failed provider revocation disturbed the replacement: %v", err)
	}
}

func TestLegacyMCPRefreshProviderAndPeerParity(t *testing.T) {
	for _, tc := range []struct {
		name     string
		lost     bool
		rejected bool
		replaced bool
	}{
		{name: "rotated"},
		{name: "lost response", lost: true},
		{name: "terminal rejection", rejected: true},
		{name: "new login wins", replaced: true},
	} {
		t.Run(tc.name, func(t *testing.T) {
			ctx := t.Context()
			g, _ := startCredentialGateway(t)
			peer, peerHome := startCredentialGateway(t)
			provider := newFakeMCPAuthServer(t)
			const beforeToken = "fake-legacy-before-refresh"
			const replacementToken = "fake-legacy-new-login"
			const clientSecret = "fake-legacy-client-secret"
			credential := mcpCredential{
				Account: testBrowserEmail, Kind: mcp.CredentialOAuth, Label: "fake legacy parity",
				Client: native.MCPOAuthClient{ClientID: "fixture", ClientSecret: clientSecret, TokenURL: provider.URL + "/token"},
				State: native.MCPCredentialState{Generation: 3, Status: mcpStatusConnected,
					Token: &native.MCPToken{RefreshToken: beforeToken, AccessToken: "old-access"}},
			}
			id, err := g.saveMCPCredential(ctx, credential)
			if err != nil {
				t.Fatal(err)
			}
			provider.mu.Lock()
			provider.refresh = beforeToken
			provider.dropRefreshResponse = tc.lost
			if tc.rejected {
				provider.refresh = "another-grant"
			}
			if tc.replaced {
				provider.onRefresh = func() {
					replacement := credential
					replacement.State.Token = &native.MCPToken{RefreshToken: replacementToken, AccessToken: "new-login-access"}
					if got, err := g.saveMCPCredential(ctx, replacement); err != nil || got != id {
						t.Errorf("replacement login did not update the row: %v", err)
					}
				}
			}
			provider.mu.Unlock()

			before, err := g.store.Credentials().MCP(ctx, id)
			if err != nil {
				t.Fatal(err)
			}
			var cursor int64
			relayVaultFixture(t, g, peer, &cursor, "mcp_credentials", func(state.Change) {})
			err = g.refreshMCPToken(ctx, id, 3)
			switch {
			case tc.lost:
				if err == nil || err.Error() != "MCP token refresh failed: token endpoint unreachable" {
					t.Fatalf("lost response did not stay ambiguous: %v", err)
				}
			case tc.rejected:
				if !errors.Is(err, errMCPNeedsLogin) {
					t.Fatalf("terminal rejection did not require a login: %v", err)
				}
			case err != nil:
				t.Fatal(err)
			}
			if provider.refreshAttempts.Load() != 1 {
				t.Fatalf("provider dispatches = %d, want one", provider.refreshAttempts.Load())
			}
			after, err := g.store.Credentials().MCP(ctx, id)
			if err != nil || after.Sealed || after.Client != before.Client || tc.lost && after.State != before.State {
				t.Fatalf("legacy row representation or ambiguous state changed: %v", err)
			}
			relayVaultFixture(t, g, peer, &cursor, "mcp_credentials", func(state.Change) {})
			peerRow, err := peer.store.Credentials().MCP(ctx, id)
			if err != nil || peerRow.Sealed || peerRow.Client != after.Client || peerRow.State != after.State {
				t.Fatalf("peer did not receive the exact legacy row: %v", err)
			}
			// The original full legacy reader can still open the refreshed state.
			oldReader, err := peer.loadMCPCredential(ctx, id)
			wantGeneration, wantStatus, wantToken, wantAccess := int64(4), mcpStatusConnected, "rt-1", "at-1"
			switch {
			case tc.lost:
				wantGeneration, wantToken, wantAccess = 3, beforeToken, "old-access"
			case tc.rejected:
				wantGeneration, wantStatus, wantToken, wantAccess = 3, mcpStatusNeedsLogin, beforeToken, "old-access"
			case tc.replaced:
				wantToken, wantAccess = replacementToken, "new-login-access"
			}
			if err != nil || oldReader.State.Generation != wantGeneration || oldReader.State.Status != wantStatus || oldReader.State.Token == nil || oldReader.State.Token.RefreshToken != wantToken {
				t.Fatalf("legacy reader lost the winning generation or grant: %v", err)
			}
			data, err := NodeRequest(ctx, peerHome, http.MethodGet, "/api/mcp/credentials/"+id+"/secret")
			var bridge mcpBridgeSecret
			if err != nil || json.Unmarshal(data, &bridge) != nil || bridge.Generation != wantGeneration || bridge.Status != wantStatus || bridgeAuthorization(bridge) != "Bearer "+wantAccess {
				t.Fatalf("peer bridge did not deliver the expected access token: %v", err)
			}
			if bytes.Contains(data, []byte(wantToken)) || bytes.Contains(data, []byte(clientSecret)) || provider.refreshAttempts.Load() != 1 {
				t.Fatal("peer bridge disclosed a provider credential or contacted the provider")
			}
		})
	}
}

func TestSealedStaticMCPDeliveryAndMetadataIsolation(t *testing.T) {
	ctx := t.Context()
	g, home := startCredentialGateway(t)
	key := [32]byte{88, 19, 42}
	keyDir := filepath.Join(home, "vault-keys")
	if err := os.Mkdir(keyDir, 0700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(keyDir, "mesh.key"), key[:], 0600); err != nil {
		t.Fatal(err)
	}
	g.vault.writeFence = func(_ context.Context, _ native.SecretCapability, write func() error) error {
		return write()
	}
	if _, err := g.store.DB.Exec("UPDATE users SET incarnation = ? WHERE email=?", "fixture-owner", testBrowserEmail); err != nil {
		t.Fatal(err)
	}

	const linear = "https://mcp.linear.app/mcp"
	headerCred, err := newStaticMCPCredential(testBrowserEmail, mcp.CredentialHeader, linear, "Linear", native.NewMCPEnvironment(map[string]string{"Authorization": "Bearer fixture-hdr"}))
	if err != nil {
		t.Fatal(err)
	}
	headerID, err := g.saveMCPCredential(ctx, headerCred)
	if err != nil {
		t.Fatal(err)
	}
	envCred, err := newStaticMCPCredential(testBrowserEmail, mcp.CredentialEnv, "", "OpenRouter", native.NewMCPEnvironment(map[string]string{"OPENROUTER_API_KEY": "fixture-env-val"}))
	if err != nil {
		t.Fatal(err)
	}
	envID, err := g.saveMCPCredential(ctx, envCred)
	if err != nil {
		t.Fatal(err)
	}

	// Insert an unrelated sealed OAuth row with an unreadable ciphertext to prove
	// static delivery, project matching, and agent secrets never open OAuth rows.
	nodeID, err := g.store.NodeID(ctx)
	if err != nil {
		t.Fatal(err)
	}
	brokenOAuth := `{"seal_format":1,"seal_revision":1,"payload":"AQID","generation":1,"status":"connected"}`
	if _, err := g.store.DB.ExecContext(ctx, "INSERT INTO mcp_credentials(id,match,kind,label,account,client,state,created_node,created_at) VALUES (?,?,?,?,?,?,?,?,?)",
		"mcpc-broken-oauth", "https://broken.example.test/mcp", mcp.CredentialOAuth, "Broken", testBrowserEmail, "", brokenOAuth, nodeID, 1); err != nil {
		t.Fatal(err)
	}

	// Bridge delivery of sealed header credential works via op 14 / Go fallback.
	data, err := NodeRequest(ctx, home, http.MethodGet, "/api/mcp/credentials/"+headerID+"/secret")
	if err != nil {
		t.Fatal(err)
	}
	var bridge mcpBridgeSecret
	if json.Unmarshal(data, &bridge) != nil || bridgeAuthorization(bridge) != "Bearer fixture-hdr" {
		t.Fatalf("sealed static header bridge mismatch: %s", data)
	}

	// Project app secret lookup (bound and owner-matched) ignores the broken OAuth row.
	if val, ok := g.appSecret(ctx, testBrowserEmail, envID, "OPENROUTER_API_KEY"); !ok || val.IsZero() {
		t.Fatal("bound sealed env appSecret failed")
	}
	if val, ok := g.appSecret(ctx, testBrowserEmail, "", "OPENROUTER_API_KEY"); !ok || val.IsZero() {
		t.Fatal("matched sealed env appSecret failed despite unrelated broken OAuth row")
	}

	// Session agentSecrets delivers named sealed env without touching broken OAuth row.
	actor := session.BrowserActor(testBrowserEmail)
	info := session.SessionInfo{ID: "sess-static-sealed", Harness: "codex", Transport: "acp", Directory: t.TempDir(), StartedBy: &actor}
	if err := session.UpsertSession(ctx, g.store.DB, info); err != nil {
		t.Fatal(err)
	}
	g.noteNamedSecrets(ctx, actor, info, "please use OpenRouter for this")
	prepared, err := g.agentSecrets(ctx, info.ID, true, true)
	if err != nil {
		t.Fatalf("agentSecrets failed with unrelated broken OAuth row: %v", err)
	}
	body, err := json.Marshal(prepared)
	if err != nil || !bytes.Contains(body, []byte("fixture-env-val")) {
		t.Fatalf("agentSecrets did not deliver named sealed env: %v", err)
	}

	// Remove the mesh key: metadata-only paths (noteNamedSecrets, validateProjectLogin) still succeed.
	if err := os.Remove(filepath.Join(keyDir, "mesh.key")); err != nil {
		t.Fatal(err)
	}
	info2 := session.SessionInfo{ID: "sess-static-nokey", Harness: "codex", Transport: "acp", Directory: t.TempDir(), StartedBy: &actor}
	g.noteNamedSecrets(ctx, actor, info2, "please use OPENROUTER_API_KEY")
	g.chatSecretsMu.Lock()
	gotNamed := slices.Clone(g.chatSecrets[info2.ID])
	g.chatSecretsMu.Unlock()
	if !slices.Contains(gotNamed, envID) {
		t.Fatalf("noteNamedSecrets needed the mesh key: got %v, want %s", gotNamed, envID)
	}
	req := httptest.NewRequest(http.MethodPut, "/api/projects/mcp-login", nil)
	rec := httptest.NewRecorder()
	if canonical, ok := g.validateProjectLogin(rec, req, testBrowserEmail, linear, headerID); !ok || canonical != linear {
		t.Fatalf("validateProjectLogin needed the mesh key: ok=%t status=%d", ok, rec.Code)
	}
}
