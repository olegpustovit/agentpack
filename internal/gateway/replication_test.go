package gateway

import (
	"errors"
	"net/http"
	"net/http/httptest"
	"net/url"
	"reflect"
	"strconv"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/state"
	"github.com/olegpustovit/agentpack/internal/state/statetest"
)

func replicaStore(t *testing.T) *registry.Store {
	t.Helper()
	home := t.TempDir()
	statetest.Seed(t, home)
	store, err := registry.New(home)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		if err := store.Close(); err != nil {
			t.Error(err)
		}
	})
	return store
}

func registryGateway(t *testing.T, node, caller string) (*Gateway, *httptest.Server) {
	t.Helper()
	g, _ := identityGateway(t, t.TempDir(), nil)
	if err := g.store.BindNode(t.Context(), node); err != nil {
		t.Fatal(err)
	}
	store, err := registry.New(g.options.Home)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		if err := store.Close(); err != nil {
			t.Error(err)
		}
	})
	g.options.Library.Store = store
	return g, syncPeerServer(t, g, caller)
}

// Simulate the tailnet identity at the boundary, then use the real gateway
// route, authentication and page handlers over HTTP.
func syncPeerServer(t *testing.T, g *Gateway, caller string) *httptest.Server {
	t.Helper()
	var identity mesh.Identity
	identity.Node.StableID = caller
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		g.ServePeer(w, r, nil, identity)
	}))
	t.Cleanup(server.Close)
	return server
}

func pullRegistry(t *testing.T, to *Gateway, server *httptest.Server) error {
	t.Helper()
	target, _ := url.Parse(server.URL)
	_, _, err := pullState(t.Context(), to.auth.store, server.Client(), target, nil)
	// The gateway's replication consumer merges heads; run it inline so the test sees its result.
	to.replicationApplied(t.Context(), to.store.Replicator().TakeChanged())
	return err
}

func TestLibraryUsesStatePagesAndConcurrentConflictResolution(t *testing.T) {
	a, aServer := registryGateway(t, "a", "b")
	b, bServer := registryGateway(t, "b", "a")
	pack, revision, err := a.options.Library.Store.Capture(registry.CaptureInput{Name: "Example", Project: "/a", Manifest: []byte("name='example'\n"), Lock: []byte("lockfile_version=2\n")})
	if err != nil {
		t.Fatal(err)
	}
	if err := b.options.Library.Store.EnrollPeer("a"); err != nil {
		t.Fatal(err)
	}
	// The listener admits only verified, allowed identities, so the source pairs b on first contact.
	if err := pullRegistry(t, b, aServer); err != nil {
		t.Fatal(err)
	}
	if !a.MeshPeer("b") {
		t.Fatal("a verified peer was not paired on first contact")
	}
	got, revisions, err := b.options.Library.Store.Get(pack.ID)
	if err != nil || got.Name != "Example" || len(revisions) != 1 || revisions[0].ID != revision.ID {
		t.Fatalf("replica: %+v %+v %v", got, revisions, err)
	}
	for name, g := range map[string]*Gateway{"left": a, "right": b} {
		if _, _, err := g.options.Library.Store.Capture(registry.CaptureInput{ID: pack.ID, Project: "/" + name, Manifest: []byte("name='" + name + "'\n"), Lock: []byte("lockfile_version=2\n")}); err != nil {
			t.Fatal(err)
		}
	}
	if err := pullRegistry(t, b, aServer); err != nil {
		t.Fatal(err)
	}
	if err := pullRegistry(t, a, bServer); err != nil {
		t.Fatal(err)
	}
	left, err := a.options.Library.Store.Conflict(pack.ID)
	if err != nil || len(left.Fields) == 0 {
		t.Fatalf("conflict: %+v %v", left, err)
	}
	right, err := b.options.Library.Store.Conflict(pack.ID)
	if err != nil || !reflect.DeepEqual(left, right) {
		t.Fatalf("conflicts differ: %+v %+v %v", left, right, err)
	}
	choices := map[string]string{}
	for _, field := range left.Fields {
		choices[field.Path] = left.Heads[0]
	}
	if _, err := b.options.Library.Store.Resolve(pack.ID, left.Heads, choices, "b"); err != nil {
		t.Fatal(err)
	}
	if err := pullRegistry(t, a, bServer); err != nil {
		t.Fatal(err)
	}
	if heads, err := a.options.Library.Store.Heads(pack.ID); err != nil || len(heads) != 1 {
		t.Fatalf("resolved heads: %v %v", heads, err)
	}
	if _, err := b.options.Library.Store.DeleteAgentpack(pack.ID); err != nil {
		t.Fatal(err)
	}
	if err := pullRegistry(t, a, bServer); err != nil {
		t.Fatal(err)
	}
	if _, _, err := a.options.Library.Store.Get(pack.ID); !errors.Is(err, registry.ErrNotFound) {
		t.Fatal("deletion did not replicate", err)
	}
}

func TestLibraryStatePageQuarantinesChangedDigestAndAdvancesCursor(t *testing.T) {
	a, server := registryGateway(t, "a", "b")
	b, _ := registryGateway(t, "b", "a")
	if err := a.options.Library.Store.EnrollPeer("b"); err != nil {
		t.Fatal(err)
	}
	if err := b.options.Library.Store.EnrollPeer("a"); err != nil {
		t.Fatal(err)
	}
	_, revision, err := a.options.Library.Store.Capture(registry.CaptureInput{Name: "Digest", Project: "/a", Manifest: []byte("name='digest'\n"), Lock: []byte("lockfile_version=2\n")})
	if err != nil {
		t.Fatal(err)
	}
	if err := pullRegistry(t, b, server); err != nil {
		t.Fatal(err)
	}
	site, err := a.auth.store.SiteID(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	cursor, err := b.auth.store.Replicator().Position(t.Context(), site)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := a.auth.store.DB.Exec("UPDATE registry_objects SET body='{}' WHERE digest=?", revision.ID); err != nil {
		t.Fatal(err)
	}
	if err := pullRegistry(t, b, server); err != nil {
		t.Fatal(err)
	}
	if after, err := b.auth.store.Replicator().Position(t.Context(), site); err != nil || after <= cursor {
		t.Fatalf("quarantine did not advance cursor: %d %d %v", cursor, after, err)
	}
	var rejected int
	if err := b.auth.store.Reader.QueryRow("SELECT count(*) FROM sync_quarantine WHERE peer=? AND version>?", site, cursor).Scan(&rejected); err != nil || rejected != 1 {
		t.Fatalf("quarantined rows: %d %v", rejected, err)
	}
	var body string
	if err := b.auth.store.Reader.QueryRow("SELECT body FROM registry_objects WHERE digest=?", revision.ID).Scan(&body); err != nil || !strings.Contains(body, "digest") {
		t.Fatalf("valid local object overwritten: %s %v", body, err)
	}
}

func TestReplicationIdentityCannotBeSuppliedInHeaders(t *testing.T) {
	g, _ := registryGateway(t, "local-node", "claimed")
	if err := g.options.Library.Store.EnrollPeer("claimed"); err != nil {
		t.Fatal(err)
	}
	mux := http.NewServeMux()
	g.registerStateSync(mux)
	request := httptest.NewRequest("GET", "/api/sync/log?schema=1", nil)
	request.Header.Set("X-Agentpack-Peer", "claimed")
	request.Header.Set("Authorization", "Bearer local-secret")
	response := httptest.NewRecorder()
	mux.ServeHTTP(response, request)
	if response.Code != http.StatusForbidden {
		t.Fatal("invented identity admitted", response.Code)
	}
	for _, method := range []string{"GET", "POST", "DELETE"} {
		if peerRoute(method, replicationPrefix+"peers") || peerRoute(method, replicationPrefix+"sync") {
			t.Fatal("peer administration exposed to peer channel")
		}
	}
}

func TestStateSyncInventoryRequiresVerifiedPeer(t *testing.T) {
	g, server := registryGateway(t, "local-node", "mesh-peer")
	if err := g.options.Library.Store.EnrollPeer("mesh-peer"); err != nil {
		t.Fatal(err)
	}
	path := "/api/sync/log?schema=" + strconv.Itoa(replicationVersion)
	request := httptest.NewRequest(http.MethodGet, g.origin.String()+path, nil)
	request.Header.Set("Authorization", "Bearer "+g.local.Secret)
	request.Header.Set("X-Agentpack-Peer", "mesh-peer")
	response := httptest.NewRecorder()
	g.Handler().ServeHTTP(response, request)
	if response.Code != http.StatusForbidden {
		t.Fatalf("local bearer with a claimed peer ID: got %d", response.Code)
	}
	for _, tc := range []struct {
		name    string
		account string
		status  int
	}{
		{"verified mesh peer", "", http.StatusOK},
		{"unknown forwarded account", "absent@example.com", http.StatusForbidden},
	} {
		t.Run(tc.name, func(t *testing.T) {
			request, err := http.NewRequestWithContext(t.Context(), http.MethodGet, server.URL+path, nil)
			if err != nil {
				t.Fatal(err)
			}
			if tc.account != "" {
				request.Header.Set("X-Agentpack-User", tc.account)
			}
			response, err := server.Client().Do(request)
			if err != nil {
				t.Fatal(err)
			}
			defer response.Body.Close()
			if response.StatusCode != tc.status {
				t.Fatalf("got %d, want %d", response.StatusCode, tc.status)
			}
		})
	}
}

func TestDiscoveredPeersEnrollAutomatically(t *testing.T) {
	g, _ := registryGateway(t, "nSelf", "")
	// An unclaimed gateway pairs with every discovered peer, not only the first one it joins.
	mesh.EnrollDiscovered(t.Context(), g.options.Library.Store, []mesh.Node{{ID: "nPeer", Name: "gigacomp", Online: true}, {ID: "nOther"}}, g.replicationChanged)
	if !g.MeshPeer("nPeer") || !g.MeshPeer("nOther") {
		t.Fatal("a discovered peer was not paired")
	}
	mesh.EnrollDiscovered(t.Context(), g.options.Library.Store, []mesh.Node{{ID: "nPeer"}}, g.replicationChanged)
	peers, err := g.options.Library.Store.ListPeers()
	if err != nil || len(peers) != 2 {
		t.Fatalf("peers = %v, %v", peers, err)
	}
	if err := g.options.Library.Store.RemovePeer("nPeer"); err != nil {
		t.Fatal(err)
	}
	mesh.EnrollDiscovered(t.Context(), g.options.Library.Store, []mesh.Node{{ID: "nPeer"}}, g.replicationChanged)
	if g.MeshPeer("nPeer") {
		t.Fatal("a removed peer was paired again")
	}
	server := syncPeerServer(t, g, "nPeer")
	response, err := server.Client().Get(server.URL + "/api/sync/log?schema=" + strconv.Itoa(replicationVersion))
	if err != nil {
		t.Fatal(err)
	}
	response.Body.Close()
	if response.StatusCode != http.StatusForbidden || g.MeshPeer("nPeer") {
		t.Fatal("a removed peer was paired again on contact", response.StatusCode)
	}
}

func TestUnclaimedGatewayJoinsOnlyAPeerWithAccounts(t *testing.T) {
	g, _ := registryGateway(t, "nSelf", "")
	if _, err := g.store.DB.Exec("DELETE FROM users"); err != nil {
		t.Fatal(err)
	}
	var joinPeer string
	read := func() string {
		t.Helper()
		if err := g.store.Reader.QueryRow("SELECT join_peer FROM local_node WHERE id=1").Scan(&joinPeer); err != nil {
			t.Fatal(err)
		}
		return joinPeer
	}
	// Two fresh gateways must not wait on each other's accounts.
	mesh.EnrollDiscovered(t.Context(), g.options.Library.Store, []mesh.Node{{ID: "nFresh"}}, g.replicationChanged)
	if !g.MeshPeer("nFresh") || read() != "" {
		t.Fatalf("fresh peer: mesh=%v join=%q", g.MeshPeer("nFresh"), joinPeer)
	}
	mesh.EnrollDiscovered(t.Context(), g.options.Library.Store, []mesh.Node{{ID: "nOwner", Claimed: true}}, g.replicationChanged)
	if !g.MeshPeer("nOwner") || read() != "nOwner" {
		t.Fatalf("claimed peer: mesh=%v join=%q", g.MeshPeer("nOwner"), joinPeer)
	}
}

func TestPullerRestartsWhenSourceCursorIsAhead(t *testing.T) {
	src, srcServer := registryGateway(t, "a", "b")
	dst, _ := registryGateway(t, "b", "a")
	for _, g := range []*Gateway{src, dst} {
		if err := g.options.Library.Store.EnrollPeer(map[*Gateway]string{src: "b", dst: "a"}[g]); err != nil {
			t.Fatal(err)
		}
	}
	if _, err := src.auth.store.DB.Exec("INSERT INTO sessions(id,name) VALUES ('kept','kept')"); err != nil {
		t.Fatal(err)
	}
	site, _ := src.auth.store.SiteID(t.Context())
	// The destination saw versions a restored source no longer has.
	if _, err := dst.auth.store.DB.ExecContext(t.Context(), "INSERT INTO peer_positions(origin,seq) VALUES (?,?)", site, 1<<40); err != nil {
		t.Fatal(err)
	}
	if err := pullRegistry(t, dst, srcServer); err != nil {
		t.Fatal(err)
	}
	var name string
	if err := dst.auth.store.Reader.QueryRow("SELECT name FROM sessions WHERE id='kept'").Scan(&name); err != nil {
		t.Fatalf("puller did not restart from the beginning: %v", err)
	}
	if cursor, _ := dst.auth.store.Replicator().Position(t.Context(), site); cursor >= 1<<40 {
		t.Fatalf("cursor stayed ahead: %d", cursor)
	}
}

// During a handover both stores may name themselves Main; the one that released its epoch stops.
func TestOnlyTheUnreleasedMainRefreshesAndPushes(t *testing.T) {
	oldMain, oldServer := registryGateway(t, "a", "b")
	newMain, _ := registryGateway(t, "b", "a")
	if err := oldMain.options.Library.Store.EnrollPeer("b"); err != nil {
		t.Fatal(err)
	}
	for _, g := range []*Gateway{oldMain, newMain} {
		if err := g.store.SetMain(t.Context(), state.MainState{}, g.options.Home); err != nil {
			t.Fatal(err)
		}
	}
	roles, _ := oldMain.auth.store.Main(t.Context())
	response, err := oldServer.Client().Post(oldServer.URL+"/api/sync/main/release", "application/json", strings.NewReader(`{"epoch":`+strconv.FormatInt(roles.Epoch, 10)+`}`))
	if err != nil {
		t.Fatal(err)
	}
	response.Body.Close()
	if response.StatusCode != http.StatusOK {
		t.Fatalf("release: HTTP %d", response.StatusCode)
	}
	acting := 0
	for node, g := range map[string]*Gateway{"a": oldMain, "b": newMain} {
		roles, err := g.store.Main(t.Context())
		if err != nil || roles.MainNode != node {
			t.Fatalf("%s: %+v %v", node, roles, err)
		}
		_, may, err := g.mcpRenewal(t.Context(), mcpCredential{CreatedNode: "c"}, time.Now())
		if err != nil {
			t.Fatal(err)
		}
		if may != roles.ActsAsMain(node) {
			t.Fatalf("%s: refresh %v, acts as Main %v", node, may, roles.ActsAsMain(node))
		}
		if may {
			acting++
		}
	}
	if acting != 1 {
		t.Fatalf("%d gateways act as Main", acting)
	}
	if acts, _ := oldMain.auth.store.Main(t.Context()); acts.ActsAsMain("a") {
		t.Fatal("released Main still acts")
	}
}
