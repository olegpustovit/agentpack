package gateway

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/http/httptest"
	"net/url"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/gateway/projectartifacts"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
	"github.com/olegpustovit/agentpack/internal/state/statetest"
)

func TestVaultHistoryServing(t *testing.T) {
	ctx := t.Context()
	source := statetest.Open(t, t.TempDir())
	relayHome := t.TempDir()
	relay, err := state.Open(relayHome)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = relay.Close() }()
	reader := statetest.Open(t, t.TempDir())
	site, err := source.SiteID(ctx)
	if err != nil {
		t.Fatal(err)
	}
	key := [32]byte{43, 4}
	capability := native.MeshSecretCapability(&key, true)
	wrongKey := native.MeshSecretCapability(&[32]byte{44, 5}, true)
	legacy := []byte("{\"rev\":1}")
	if err := source.Credentials().PublishAgentSignIn(ctx, "legacy", native.AgentSignIn{Rev: 1}, nil); err != nil {
		t.Fatal(err)
	}
	before, err := source.Replicator().Position(ctx, site)
	if err != nil || before == 0 {
		t.Fatalf("invalid initial position %d: %v", before, err)
	}
	prefix, _, err := source.Replicator().LogPage(ctx, site, 0, syncPageLimit-1024)
	if err != nil {
		t.Fatal(err)
	}
	publishSealed := func(id string, key *[32]byte) {
		t.Helper()
		envelope, err := (vaultCodec{key: key}).seal(agentSealRecord(id), 0, legacy)
		if err != nil {
			t.Fatal(err)
		}
		body, err := json.Marshal(sealedAgentCell{vaultEnvelope: envelope, Rev: 1})
		if err != nil {
			t.Fatal(err)
		}
		if err := source.Credentials().PublishAgentSignIn(ctx, id, native.AgentSignIn{Rev: 1}, func([]byte) ([]byte, error) { return body, nil }); err != nil {
			t.Fatal(err)
		}
	}
	publishSealed("sealed", &key)
	sealedSeq, err := source.Replicator().Position(ctx, site)
	if err != nil || sealedSeq <= before {
		t.Fatalf("invalid sealed position %d: %v", sealedSeq, err)
	}
	if _, err := source.DB.ExecContext(ctx, "DELETE FROM agent_credentials WHERE key='sealed'"); err != nil {
		t.Fatal(err)
	}

	makeGateway := func(store *state.Store) *Gateway {
		t.Helper()
		library := replicaStore(t)
		for _, peer := range []string{"legacy", "ready", "other", "upgraded"} {
			if err := library.EnrollPeer(peer); err != nil {
				t.Fatal(err)
			}
		}
		return &Gateway{store: store, options: GatewayOptions{Library: projectartifacts.LibraryOptions{Store: library}}}
	}
	sourceGW := makeGateway(source)
	relayGW := makeGateway(relay)
	t.Cleanup(func() {
		if err := sourceGW.cleanStateTransfers(time.Time{}); err != nil {
			t.Error(err)
		}
	})
	var onReadyProbe func()
	ready := capability
	configureProbe := func(g *Gateway) {
		g.vault.probeReaders = func(_ context.Context, _ mesh.SharingConfig, peers []string, schema int) (map[string]native.SecretCapability, error) {
			if len(peers) != 1 || schema != replicationVersion {
				t.Fatal("probe was not scoped to the requester and schema")
			}
			switch peers[0] {
			case "ready":
				if onReadyProbe != nil {
					onReadyProbe()
				}
				return map[string]native.SecretCapability{"ready": ready}, nil
			case "upgraded":
				return map[string]native.SecretCapability{"upgraded": capability}, nil
			case "other":
				return map[string]native.SecretCapability{"other": wrongKey}, nil
			default:
				return map[string]native.SecretCapability{"ready": capability}, nil
			}
		}
	}
	configureProbe(sourceGW)
	configureProbe(relayGW)
	serve := func(g *Gateway, peer string) http.HandlerFunc {
		mux := http.NewServeMux()
		g.registerStateSync(mux)
		return func(w http.ResponseWriter, r *http.Request) {
			// This is the verified identity slot set by ServePeer.
			mux.ServeHTTP(w, r.WithContext(context.WithValue(r.Context(), replicaPeerKey{}, peer)))
		}
	}
	request := func(g *Gateway, peer, query string, status int) stateChangePage {
		t.Helper()
		req := httptest.NewRequest(http.MethodGet, fmt.Sprintf("/api/sync/log?schema=%d&%s", replicationVersion, query), nil)
		req.Header.Set("X-Agentpack-Peer", "ready")
		w := httptest.NewRecorder()
		serve(g, peer)(w, req)
		if w.Code != status {
			t.Fatalf("peer %s received HTTP %d, want %d", peer, w.Code, status)
		}
		var page stateChangePage
		if status == http.StatusNotFound || status == http.StatusForbidden {
			return page
		}
		if err := json.Unmarshal(w.Body.Bytes(), &page); err != nil {
			t.Fatal(err)
		}
		if status == http.StatusConflict && (page.Next != 0 || page.Reset || page.Transfer != nil || len(page.Changes) != 0 || len(page.Data) != 0) {
			t.Fatal("refusal disclosed changes or a cursor")
		}
		return page
	}
	normal := fmt.Sprintf("origin=%x&after=%d", site, before)
	oversized := normal + "&max_bytes=2"
	if page := request(sourceGW, "legacy", fmt.Sprintf("origin=%x&after=0&max_bytes=%d", site, len(prefix)), http.StatusOK); page.Next != before {
		t.Fatal("legacy peer missed a page that precedes sealed history")
	}
	request(sourceGW, "", normal, http.StatusForbidden)
	request(sourceGW, "legacy", normal, http.StatusConflict)
	request(sourceGW, "legacy", oversized, http.StatusConflict)
	request(sourceGW, "other", normal, http.StatusConflict)
	onReadyProbe = func() {
		// Commit an incompatible batch while the earlier page is being authorized.
		publishSealed("concurrent", &[32]byte{44, 5})
	}
	full := request(sourceGW, "ready", fmt.Sprintf("origin=%x&after=0", site), http.StatusOK)
	onReadyProbe = nil
	latest, err := source.Replicator().Position(ctx, site)
	if err != nil || full.Next <= sealedSeq || full.Next >= latest {
		t.Fatalf("authorization did not preserve the checked page snapshot: %d / %d / %d (%v)", sealedSeq, full.Next, latest, err)
	}
	request(sourceGW, "ready", fmt.Sprintf("origin=%x&after=%d", site, full.Next), http.StatusConflict)
	if rejected, err := relay.Replicator().ApplyLog(ctx, full.Changes, site, full.Next); err != nil || len(rejected) != 0 {
		t.Fatalf("seed relay: %v, rejected %d", err, len(rejected))
	}
	if value, _, err := relay.Credentials().Agent(ctx, "sealed", true); err != nil || value != nil {
		t.Fatal("relay still has a live sealed row")
	}

	checkRelay := func(g *Gateway) {
		t.Helper()
		request(g, "legacy", normal, http.StatusConflict)
		request(g, "legacy", oversized, http.StatusConflict)
		request(g, "other", oversized, http.StatusConflict)
		approved := request(g, "ready", oversized, http.StatusOK)
		if approved.Transfer == nil || approved.Next != sealedSeq || len(approved.Changes) != 0 {
			t.Fatal("oversized response lost its batch boundary")
		}
		chunk := "transfer=" + approved.Transfer.ID + "&offset=0"
		request(g, "legacy", chunk, http.StatusNotFound)
		ready = wrongKey
		request(g, "ready", chunk, http.StatusConflict)
		ready = capability
		if page := request(g, "ready", chunk, http.StatusOK); len(page.Data) == 0 || page.Next != sealedSeq {
			t.Fatal("approved chunk missing data")
		}
		if err := g.cleanStateTransfers(time.Time{}); err != nil {
			t.Fatal(err)
		}
	}
	checkRelay(relayGW)
	if err := relay.Close(); err != nil {
		t.Fatal(err)
	}
	relay, err = state.Open(relayHome)
	if err != nil {
		t.Fatal(err)
	}
	relayGW = makeGateway(relay)
	configureProbe(relayGW)
	checkRelay(relayGW)

	pull := func(peer string) error {
		t.Helper()
		server := httptest.NewServer(serve(relayGW, peer))
		defer server.Close()
		target, err := url.Parse(server.URL)
		if err != nil {
			t.Fatal(err)
		}
		_, _, err = pullState(ctx, reader, server.Client(), target, nil)
		return err
	}
	if err := pull("legacy"); !errors.Is(err, errSyncNeedsUpdate) {
		t.Fatalf("legacy pull: %v", err)
	}
	if position, err := reader.Replicator().Position(ctx, site); err != nil || position != 0 {
		t.Fatalf("refused pull advanced to %d: %v", position, err)
	}
	if err := pull("upgraded"); err != nil {
		t.Fatal(err)
	}
	if position, err := reader.Replicator().Position(ctx, site); err != nil || position != full.Next {
		t.Fatalf("upgraded retry ended at %d: %v", position, err)
	}
}

func TestVaultHistoryRouteRequiresDirectMeshRequest(t *testing.T) {
	row := routeIndex()["GET /api/sync/log"]
	handler := (&Gateway{}).serveRoute(row, http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		w.WriteHeader(http.StatusNoContent)
	}))
	for _, tc := range []struct {
		caller callerKind
		query  string
		status int
	}{
		{callerCLI, "?node=ready", http.StatusForbidden},
		{callerPeer, "?node=ready", http.StatusForbidden},
		{callerPeer, "", http.StatusNoContent},
	} {
		req := httptest.NewRequest(http.MethodGet, "/api/sync/log"+tc.query, nil)
		req = req.WithContext(withCaller(session.WithActor(req.Context(), session.Actor{Kind: "peer"}), tc.caller))
		w := httptest.NewRecorder()
		handler.ServeHTTP(w, req)
		if w.Code != tc.status {
			t.Fatalf("caller %v query %q got %d, want %d", tc.caller, tc.query, w.Code, tc.status)
		}
	}
}
