//go:build linux || darwin

package gateway

import (
	"bytes"
	"context"
	"crypto/ed25519"
	"crypto/rand"
	"crypto/sha256"
	"crypto/tls"
	"crypto/x509"
	"crypto/x509/pkix"
	"database/sql"
	"encoding/hex"
	"encoding/json"
	"encoding/pem"
	"errors"
	"io"
	"log"
	"math/big"
	"net"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync/atomic"
	"syscall"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/state"
	"github.com/olegpustovit/agentpack/internal/vaultfence"
	"golang.org/x/oauth2"
)

var fenceTestKey = [32]byte{107, 14}

type fenceFixture struct {
	verifyRollout func(context.Context, []string, vaultfence.Reader) error
	t             *testing.T
	home          string
	reader        vaultfence.Reader
	store         *state.Store
	authority     atomic.Pointer[vaultfence.Authority]
	dropFinish    atomic.Bool
	partition     atomic.Bool
	rootDER       []byte
	roots         *x509.CertPool
	issue         func(string, x509.ExtKeyUsage) tls.Certificate
	endpoint      string
	pin           [32]byte
}

func startFenceFixture(t *testing.T) *fenceFixture {
	return startQualifiedFenceFixture(t, func(context.Context, []string, vaultfence.Reader) error { return nil })
}

func startQualifiedFenceFixture(t *testing.T, verify func(context.Context, []string, vaultfence.Reader) error) *fenceFixture {
	t.Helper()
	ctx := t.Context()
	f := &fenceFixture{t: t, verifyRollout: verify, home: t.TempDir(), reader: vaultfence.Reader{SecretCapability: native.MeshSecretCapability(&fenceTestKey, true), Revision: mesh.VaultReaderRevision}}
	caPublic, caKey, err := ed25519.GenerateKey(rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	now := time.Now()
	ca := &x509.Certificate{SerialNumber: big.NewInt(1), Subject: pkix.Name{CommonName: "fake mesh CA"}, NotBefore: now.Add(-time.Hour), NotAfter: now.Add(time.Hour), KeyUsage: x509.KeyUsageCertSign, BasicConstraintsValid: true, IsCA: true}
	der, err := x509.CreateCertificate(rand.Reader, ca, ca, caPublic, caKey)
	if err != nil {
		t.Fatal(err)
	}
	root, err := x509.ParseCertificate(der)
	if err != nil {
		t.Fatal(err)
	}
	f.roots = x509.NewCertPool()
	f.roots.AddCert(root)
	f.rootDER = der
	var serial int64 = 1
	f.issue = func(id string, usage x509.ExtKeyUsage) tls.Certificate {
		t.Helper()
		serial++
		pub, key, err := ed25519.GenerateKey(rand.Reader)
		if err != nil {
			t.Fatal(err)
		}
		tpl := &x509.Certificate{SerialNumber: big.NewInt(serial), Subject: pkix.Name{CommonName: id, Organization: []string{"same fake account"}}, NotBefore: ca.NotBefore, NotAfter: ca.NotAfter, IPAddresses: []net.IP{net.ParseIP("127.0.0.1")}, KeyUsage: x509.KeyUsageDigitalSignature, ExtKeyUsage: []x509.ExtKeyUsage{usage}}
		leaf, err := x509.CreateCertificate(rand.Reader, tpl, root, pub, caKey)
		if err != nil {
			t.Fatal(err)
		}
		parsed, err := x509.ParseCertificate(leaf)
		if err != nil {
			t.Fatal(err)
		}
		return tls.Certificate{Certificate: [][]byte{leaf}, PrivateKey: key, Leaf: parsed}
	}
	f.store, err = state.Open(f.home)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := vaultfence.Open(ctx, f.store, "authority", f.reader); err == nil {
		t.Fatal("ordinary open bootstrapped authority")
	}
	a, err := vaultfence.Initialize(ctx, f.store, "authority", f.reader)
	if err != nil {
		t.Fatal(err)
	}
	if err := a.ReplaceMembers(ctx, 1, []vaultfence.Member{{ID: "a", Reader: f.reader}, {ID: "b", Reader: f.reader}, {ID: "c", Reader: f.reader}}); err != nil {
		t.Fatal(err)
	}
	f.authority.Store(a)
	t.Cleanup(func() { _ = f.store.Close() })
	server := f.server(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if f.partition.Load() {
			http.Error(w, "partition", http.StatusServiceUnavailable)
			return
		}
		if f.dropFinish.Load() {
			body, err := io.ReadAll(r.Body)
			if err != nil {
				http.Error(w, "fixture", http.StatusBadRequest)
				return
			}
			if bytes.Contains(body, []byte(`"Action":"finish"`)) {
				http.Error(w, "partition", http.StatusServiceUnavailable)
				return
			}
			r.Body = io.NopCloser(bytes.NewReader(body))
		}
		f.authority.Load().QualifiedHandler(f.verifyRollout).ServeHTTP(w, r)
	}))
	f.endpoint = server.URL
	f.pin = sha256.Sum256(server.TLS.Certificates[0].Leaf.RawSubjectPublicKeyInfo)
	return f
}

func (f *fenceFixture) server(handler http.Handler) *httptest.Server {
	server := httptest.NewUnstartedServer(handler)
	server.Config.ErrorLog = log.New(io.Discard, "", 0)
	server.TLS = &tls.Config{Certificates: []tls.Certificate{f.issue("authority", x509.ExtKeyUsageServerAuth)}, ClientAuth: tls.RequireAndVerifyClientCert, ClientCAs: f.roots}
	server.StartTLS()
	f.t.Cleanup(server.Close)
	return server
}

func (f *fenceFixture) client(cert, actor, endpoint string, pin [32]byte) *vaultfence.Client {
	f.t.Helper()
	client, err := vaultfence.NewClient(endpoint, "authority", actor, f.reader, &tls.Config{RootCAs: f.roots, Certificates: []tls.Certificate{f.issue(cert, x509.ExtKeyUsageClientAuth)}}, pin)
	if err != nil {
		f.t.Fatal(err)
	}
	return client
}

func (f *fenceFixture) restart() {
	f.t.Helper()
	if err := f.store.Close(); err != nil {
		f.t.Fatal(err)
	}
	var err error
	f.store, err = state.Open(f.home)
	if err != nil {
		f.t.Fatal(err)
	}
	a, err := vaultfence.Open(f.t.Context(), f.store, "authority", f.reader)
	if err != nil {
		f.t.Fatal(err)
	}
	f.authority.Store(a)
}

func stageFenceGateway(t *testing.T, f *fenceFixture, id string) (*Gateway, *vaultfence.Client) {
	t.Helper()
	g, home := startCredentialGateway(t)
	if err := g.store.BindNode(t.Context(), id); err != nil {
		t.Fatal(err)
	}
	provisionVaultFixture(t, home, fenceTestKey)
	library, err := registry.NewWithStore(g.store, filepath.Join(home, "registry"))
	if err != nil {
		t.Fatal(err)
	}
	g.options.Library.Store = library
	client := f.client(id, id, f.endpoint, f.pin)
	if err := library.StageMeshAuthority(t.Context(), client); err != nil {
		t.Fatal(err)
	}
	if err := g.store.Credentials().PrepareMCPRotations(t.Context()); err != nil {
		t.Fatal(err)
	}
	if err := g.store.Credentials().PrepareMCPLogins(t.Context()); err != nil {
		t.Fatal(err)
	}
	return g, client
}

func TestVaultAuthorityPeerIdentityAndReplay(t *testing.T) {
	ctx := t.Context()
	f := startFenceFixture(t)
	a := f.client("a", "a", f.endpoint, f.pin)
	b := f.client("b", "b", f.endpoint, f.pin)
	impostor := f.client("b", "a", f.endpoint, f.pin)
	var fakeCalled atomic.Bool
	spoof := f.server(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		fakeCalled.Store(true)
		f.authority.Load().QualifiedHandler(f.verifyRollout).ServeHTTP(w, r)
	}))
	wrongServer := f.client("a", "a", spoof.URL, f.pin)
	op := vaultfence.NewOperation(vaultfence.Rotation, "mcp:fake", 1)
	if _, err := wrongServer.Begin(ctx, op); !errors.Is(err, vaultfence.ErrUnavailable) || fakeCalled.Load() {
		t.Fatalf("same CA replaced pinned authority: %v", err)
	}
	g, err := a.Begin(ctx, op)
	if err != nil {
		t.Fatal(err)
	}
	if err := impostor.Start(ctx, g); err == nil {
		t.Fatal("same-account node impersonated holder")
	}
	if err := b.Start(ctx, g); !errors.Is(err, vaultfence.ErrState) {
		t.Fatalf("member reused another member's lease: %v", err)
	}
	wrong := g
	wrong.Epoch++
	if err := a.Start(ctx, wrong); !errors.Is(err, vaultfence.ErrState) {
		t.Fatalf("wrong epoch dispatched: %v", err)
	}
	if err := a.Start(ctx, g); err != nil {
		t.Fatal(err)
	}
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	f.restart()
	if err := a.Start(ctx, g); !errors.Is(err, vaultfence.ErrState) {
		t.Fatalf("restart allowed redispatch: %v", err)
	}
	if err := a.Cancel(ctx, g); !errors.Is(err, vaultfence.ErrState) {
		t.Fatalf("canceled ambiguous dispatch: %v", err)
	}
	if err := a.Authorize(ctx, g); err != nil {
		t.Fatal(err)
	}
	if err := a.Finish(ctx, g); err != nil {
		t.Fatal(err)
	}
	if err := a.Authorize(ctx, g); !errors.Is(err, vaultfence.ErrState) {
		t.Fatalf("finished lease could publish again: %v", err)
	}
	if _, err := b.Begin(ctx, vaultfence.NewOperation(vaultfence.Rotation, "mcp:fake", 1)); !errors.Is(err, vaultfence.ErrState) {
		t.Fatalf("stale replica began a fresh lease: %v", err)
	}
	if replay, err := a.Begin(ctx, op); err != nil || replay.Phase != vaultfence.Finished {
		t.Fatalf("completed ID reopened: %+v %v", replay, err)
	}
}

func TestVaultAuthorityFencesEnrollmentPaths(t *testing.T) {
	ctx := t.Context()
	f := startFenceFixture(t)
	b, _ := stageFenceGateway(t, f, "b")
	a := f.client("a", "a", f.endpoint, f.pin)
	lib := b.options.Library.Store
	wrongPin := f.pin
	wrongPin[0] ^= 1
	if err := lib.StageMeshAuthority(ctx, f.client("b", "b", f.endpoint, wrongPin)); !errors.Is(err, vaultfence.ErrDenied) {
		t.Fatalf("staged binding was repinned: %v", err)
	}
	detached, err := registry.NewWithStore(b.store, filepath.Join(b.options.Home, "registry"))
	if err != nil {
		t.Fatal(err)
	}
	if err := detached.EnrollMeshPeer(ctx, "c", registry.EnrollAccountJoin); !errors.Is(err, vaultfence.ErrUnavailable) {
		t.Fatalf("unconfigured CLI handle bypassed the durable binding: %v", err)
	}
	if err := detached.RemovePeer("c"); !errors.Is(err, vaultfence.ErrUnavailable) {
		t.Fatalf("unconfigured handle removed a peer: %v", err)
	}
	grant, err := a.Begin(ctx, vaultfence.NewOperation(vaultfence.Rotation, "mcp:fake", 1))
	if err != nil {
		t.Fatal(err)
	}
	if err := a.Start(ctx, grant); err != nil {
		t.Fatal(err)
	}
	if mesh.EnrollContact(ctx, lib, "c", func() { t.Error("first contact bypassed active rotation") }) {
		t.Fatal("first contact admitted during rotation")
	}
	mesh.EnrollDiscovered(ctx, lib, []mesh.Node{{ID: "c", Claimed: true}}, func() { t.Error("discovery bypassed active rotation") })
	for _, mode := range []registry.MeshEnrollment{registry.EnrollOwnerAdd, registry.EnrollAccountJoin} {
		if err := lib.EnrollMeshPeer(ctx, "c", mode); !errors.Is(err, vaultfence.ErrBusy) {
			t.Fatalf("enrollment mode %d bypassed rotation: %v", mode, err)
		}
	}
	if err := lib.RemoveMeshPeer(ctx, "c"); !errors.Is(err, vaultfence.ErrBusy) {
		t.Fatalf("removal bypassed rotation: %v", err)
	}
	if err := f.authority.Load().ReplaceMembers(ctx, 2, []vaultfence.Member{{ID: "a", Reader: f.reader}}); !errors.Is(err, vaultfence.ErrBusy) {
		t.Fatalf("roster change bypassed rotation: %v", err)
	}
	if err := a.Finish(ctx, grant); err != nil {
		t.Fatal(err)
	}
	f.partition.Store(true)
	if err := lib.EnrollMeshPeer(ctx, "c", registry.EnrollOwnerAdd); !errors.Is(err, vaultfence.ErrUnavailable) {
		t.Fatalf("partition admitted a peer: %v", err)
	}
	f.partition.Store(false)
	if err := lib.EnrollMeshPeer(ctx, "unqualified", registry.EnrollOwnerAdd); !errors.Is(err, vaultfence.ErrDenied) {
		t.Fatalf("owner Add bypassed the authority roster: %v", err)
	}
	if err := lib.EnrollMeshPeer(ctx, "c", registry.EnrollOwnerAdd); err != nil {
		t.Fatal(err)
	}
	b.vault.probeReaders = func(context.Context, mesh.SharingConfig, []string, int) (map[string]native.SecretCapability, error) {
		return map[string]native.SecretCapability{"c": f.reader.SecretCapability}, nil
	}
	peerCtx := context.WithValue(ctx, replicaPeerKey{}, "c")
	if err := b.authorizeVaultHistory(peerCtx, "c", f.reader.SecretCapability); err != nil {
		t.Fatal(err)
	}
	f.partition.Store(true)
	if err := b.authorizeVaultHistory(peerCtx, "c", f.reader.SecretCapability); !errors.Is(err, errVaultHistoryReader) {
		t.Fatalf("partition served sealed history: %v", err)
	}
	f.partition.Store(false)
	if err := f.authority.Load().ReplaceMembers(ctx, 3, []vaultfence.Member{{ID: "a", Reader: f.reader}, {ID: "b", Reader: f.reader}}); err != nil {
		t.Fatal(err)
	}
	if err := b.authorizeVaultHistory(peerCtx, "c", f.reader.SecretCapability); !errors.Is(err, errVaultHistoryReader) {
		t.Fatalf("removed roster member still served by relay: %v", err)
	}
	if err := lib.RemoveMeshPeer(ctx, "c"); err != nil {
		t.Fatal(err)
	}
	if b.MeshPeer("c") {
		t.Fatal("approved removal did not clear local mesh enrollment")
	}

}

func TestVaultAuthorityMCPProviderPartition(t *testing.T) {
	ctx := t.Context()
	f := startFenceFixture(t)
	g, a := stageFenceGateway(t, f, "a")
	b := f.client("b", "b", f.endpoint, f.pin)
	provider := newFakeMCPAuthServer(t)
	provider.refresh = "rt"
	id := "fake-staged-mcp"
	c := g.store.Credentials()
	if err := g.withVaultReader(func(codec vaultCodec) error {
		_, err := c.SaveMCP(ctx, state.MCPCredential{Account: testBrowserEmail, Kind: mcp.CredentialOAuth, Label: "fixture", Client: "{\"client_id\":\"fake\",\"token_url\":\"" + provider.URL + "/token\",\"auth_style\":" + "1" + "}", State: "{\"generation\":1,\"renewer\":\"a\",\"token\":{\"refresh_token\":\"rt\"}}"}, id, func(previous, next state.MCPCredential) (string, error) { return sealMCP(codec, previous, next) })
		return err
	}); err != nil {
		t.Fatal(err)
	}
	if _, err := NodeRequest(ctx, g.options.Home, http.MethodDelete, "/api/mcp/credentials/"+id); err == nil {
		t.Fatal("staged OAuth deletion bypassed provider guard")
	}
	if _, err := NodeRequest(ctx, g.options.Home, http.MethodPost, "/api/mcp/credentials/revoke-all"); err == nil {
		t.Fatal("staged bulk OAuth revocation bypassed provider guard")
	}
	initial, err := g.loadMCPCredential(ctx, id)
	if err != nil || initial.Client.AuthStyle != int(oauth2.AuthStyleInParams) {
		t.Fatalf("invalid fake OAuth fixture: %v", err)
	}
	f.partition.Store(true)
	if err := g.refreshMCPToken(ctx, id, 1); !errors.Is(err, vaultfence.ErrUnavailable) || provider.refreshAttempts.Load() != 0 {
		t.Fatalf("provider touched before authority dispatch: %v", err)
	}
	f.partition.Store(false)
	if err := g.refreshMCPToken(ctx, id, 1); err != nil {
		t.Fatal(err)
	}
	if row, err := g.loadMCPCredential(ctx, id); err != nil || row.State.Generation != 2 || provider.refreshAttempts.Load() != 1 {
		t.Fatalf("successful rotation did not publish once: %v", err)
	}
	provider.mu.Lock()
	provider.onRefresh = func() { f.partition.Store(true) }
	provider.mu.Unlock()
	if err := g.refreshMCPToken(ctx, id, 2); !errors.Is(err, vaultfence.ErrUnavailable) {
		t.Fatalf("partition after provider allowed commit: %v", err)
	}
	if row, err := g.loadMCPCredential(ctx, id); err != nil || row.State.Generation != 2 || provider.refreshAttempts.Load() != 2 {
		t.Fatalf("ambiguous response advanced credential: %v", err)
	}
	if r, err := c.MCPRotation(ctx, id); err != nil || !r.Dispatched {
		t.Fatalf("lost local dispatch: %+v %v", r, err)
	}
	f.restart()
	f.partition.Store(false)
	holder, pending, err := f.authority.Load().Pending(ctx)
	r, rerr := c.MCPRotation(ctx, id)
	if err != nil || rerr != nil || holder != "a" || pending.Phase != vaultfence.Started || pending.ID != r.OperationID {
		t.Fatalf("restart lost linked operations: %+v %+v %v %v", pending, r, err, rerr)
	}
	if _, err := b.Begin(ctx, vaultfence.NewOperation(vaultfence.Rotation, "mcp:"+id, 2)); !errors.Is(err, vaultfence.ErrBusy) {
		t.Fatalf("competing node took ambiguous refresh: %v", err)
	}
	if err := a.Cancel(ctx, pending); !errors.Is(err, vaultfence.ErrState) {
		t.Fatalf("ambiguous refresh canceled: %v", err)
	}
	if err := g.refreshMCPToken(ctx, id, 2); !errors.Is(err, vaultfence.ErrBusy) || provider.refreshAttempts.Load() != 2 {
		t.Fatalf("ambiguous refresh retried: %v", err)
	}
	if _, err := c.CommittedMCPRotation(ctx, testBrowserEmail, id); !errors.Is(err, sql.ErrNoRows) {
		t.Fatalf("an earlier commit masked the unknown provider outcome: %v", err)
	}
	if _, err := c.MCPRotation(ctx, "never-reserved"); !errors.Is(err, sql.ErrNoRows) {
		t.Fatal(err)
	}
}

func TestVaultAuthorityIncompleteRollout(t *testing.T) {
	ctx := t.Context()
	var ready atomic.Bool
	f := startQualifiedFenceFixture(t, func(_ context.Context, roster []string, reader vaultfence.Reader) error {
		if !slices.Equal(roster, []string{"a", "b", "c"}) || reader.Revision != mesh.VaultReaderRevision || !ready.Load() {
			return errors.New("member missing or unprovisioned")
		}
		return nil
	})
	a := f.client("a", "a", f.endpoint, f.pin)
	op := vaultfence.NewOperation(vaultfence.Rotation, "mcp:fake", 1)
	if _, err := a.Begin(ctx, op); !errors.Is(err, vaultfence.ErrUnavailable) {
		t.Fatalf("unprovisioned member accepted: %v", err)
	}
	if _, _, err := f.authority.Load().Pending(ctx); !errors.Is(err, sql.ErrNoRows) {
		t.Fatalf("incomplete rollout left a reservation: %v", err)
	}
	ready.Store(true)
	g, err := a.Begin(ctx, op)
	if err != nil {
		t.Fatal(err)
	}
	ready.Store(false)
	if err := a.Start(ctx, g); !errors.Is(err, vaultfence.ErrUnavailable) {
		t.Fatalf("dispatch permitted after readiness loss: %v", err)
	}
	ready.Store(true)
	if err := a.Start(ctx, g); err != nil {
		t.Fatal(err)
	}
	ready.Store(false)
	if err := a.Authorize(ctx, g); !errors.Is(err, vaultfence.ErrUnavailable) {
		t.Fatalf("publication permitted after readiness loss: %v", err)
	}
	f.restart()
	if _, pending, err := f.authority.Load().Pending(ctx); err != nil || pending != (vaultfence.Grant{Operation: op, Epoch: g.Epoch, Phase: vaultfence.Started}) {
		t.Fatalf("ambiguous outcome lost after reopen: %v %v", pending, err)
	}
}

func TestVaultAuthorityProvisionAndReattach(t *testing.T) {
	ctx := t.Context()
	f := startFenceFixture(t)
	g, home := startCredentialGateway(t)
	if err := g.store.BindNode(ctx, "a"); err != nil {
		t.Fatal(err)
	}
	provisionVaultFixture(t, home, fenceTestKey)
	cert := f.issue("a", x509.ExtKeyUsageClientAuth)
	write := func(name string, body []byte) string {
		t.Helper()
		file := filepath.Join(home, name)
		if err := os.WriteFile(file, body, 0600); err != nil {
			t.Fatal(err)
		}
		return file
	}
	memberKey, err := x509.MarshalPKCS8PrivateKey(cert.PrivateKey)
	if err != nil {
		t.Fatal(err)
	}
	p := map[string]any{
		"authorityID": "authority", "endpoint": f.endpoint, "pin": hex.EncodeToString(f.pin[:]),
		"member": map[string]string{
			"certificate": write("member.pem", pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: cert.Certificate[0]})),
			"key":         write("member-key.pem", pem.EncodeToMemory(&pem.Block{Type: "PRIVATE KEY", Bytes: memberKey})),
			"ca":          write("ca.pem", pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: f.rootDER})),
		},
	}
	data, err := json.Marshal(p)
	if err != nil {
		t.Fatal(err)
	}
	file := write("vault.json", data)
	library, err := registry.NewWithStore(g.store, filepath.Join(home, "registry"))
	if err != nil {
		t.Fatal(err)
	}
	closeProvision, err := mesh.StartVaultProvision(ctx, home, file, "a", library)
	if err != nil {
		t.Fatal(err)
	}
	if err := closeProvision(); err != nil {
		t.Fatal(err)
	}
	reopened, err := registry.NewWithStore(g.store, filepath.Join(home, "registry"))
	if err != nil {
		t.Fatal(err)
	}
	if _, err := reopened.VaultAuthority(ctx); !errors.Is(err, vaultfence.ErrUnavailable) {
		t.Fatalf("fresh registry bypassed binding: %v", err)
	}
	closeProvision, err = mesh.StartVaultProvision(ctx, home, file, "a", reopened)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = closeProvision() })
	client, err := reopened.VaultAuthority(ctx)
	if err != nil {
		t.Fatal(err)
	}
	if err := client.Serve(ctx, "b"); err != nil {
		t.Fatal(err)
	}
	if _, err := mesh.StartVaultProvision(ctx, home, file, "b", reopened); !errors.Is(err, vaultfence.ErrDenied) {
		t.Fatalf("wrong local node certificate accepted: %v", err)
	}
	serverKey := f.issue("fixed-authority", x509.ExtKeyUsageServerAuth)
	private, err := x509.MarshalPKCS8PrivateKey(serverKey.PrivateKey)
	if err != nil {
		t.Fatal(err)
	}
	pin := sha256.Sum256(serverKey.Leaf.RawSubjectPublicKeyInfo)
	p["pin"] = hex.EncodeToString(pin[:])
	server := map[string]any{
		"stateHome": filepath.Join(home, "new-authority"), "listen": "127.0.0.1:0",
		"tls": map[string]string{
			"certificate": write("server.pem", pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: serverKey.Certificate[0]})),
			"key":         write("server-key.pem", pem.EncodeToMemory(&pem.Block{Type: "PRIVATE KEY", Bytes: private})),
			"ca":          filepath.Join(home, "ca.pem"),
		},
	}
	p["server"] = server
	writeAuthority := func() string {
		t.Helper()
		data, err := json.Marshal(p)
		if err != nil {
			t.Fatal(err)
		}
		return write("authority.json", data)
	}
	file = writeAuthority()
	if err := mesh.InitializeVaultProvision(ctx, home, file, []string{"a", "b"}); err != nil {
		t.Fatal(err)
	}
	if err := mesh.InitializeVaultProvision(ctx, home, file, []string{"a", "b"}); err == nil {
		t.Fatal("authority reinitialized")
	}
	g2, home2 := startCredentialGateway(t)
	if err := g2.store.BindNode(ctx, "a"); err != nil {
		t.Fatal(err)
	}
	provisionVaultFixture(t, home2, fenceTestKey)
	library2, err := registry.NewWithStore(g2.store, filepath.Join(home2, "registry"))
	if err != nil {
		t.Fatal(err)
	}
	var closeServer func() error
	for range 3 {
		listener, listenErr := net.Listen("tcp", "127.0.0.1:0")
		if listenErr != nil {
			t.Fatal(listenErr)
		}
		address := listener.Addr().String()
		p["endpoint"], server["listen"] = "https://"+address, address
		file = writeAuthority()
		if err := listener.Close(); err != nil {
			t.Fatal(err)
		}
		// Another listener can claim the ephemeral port before production binds it.
		closeServer, err = mesh.StartVaultProvision(ctx, home2, file, "a", library2)
		if !errors.Is(err, syscall.EADDRINUSE) {
			break
		}
	}
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = closeServer() })
	client2, err := library2.VaultAuthority(ctx)
	if err != nil {
		t.Fatal(err)
	}
	if err := client2.Serve(ctx, "b"); err != nil {
		t.Fatalf("provisioned authority did not serve authenticated client: %v", err)
	}
	op := vaultfence.NewOperation(vaultfence.Write, "vault", 0)
	if _, err := client2.Begin(ctx, op); !errors.Is(err, vaultfence.ErrUnavailable) {
		t.Fatalf("production handler accepted an incomplete roster: %v", err)
	}
}

func TestVaultAuthorityRejectsReadinessFromChangedEpoch(t *testing.T) {
	ctx := t.Context()
	started := make(chan struct{})
	release := make(chan struct{})
	f := startQualifiedFenceFixture(t, func(ctx context.Context, _ []string, _ vaultfence.Reader) error {
		close(started)
		select {
		case <-release:
			return nil
		case <-ctx.Done():
			return ctx.Err()
		}
	})
	a := f.client("a", "a", f.endpoint, f.pin)
	result := make(chan error, 1)
	go func() { _, err := a.Begin(ctx, vaultfence.NewOperation(vaultfence.Write, "vault", 0)); result <- err }()
	select {
	case <-started:
	case err := <-result:
		t.Fatalf("rollout did not run: %v", err)
	case <-ctx.Done():
		t.Fatal(ctx.Err())
	}
	err := f.authority.Load().ReplaceMembers(ctx, 2, []vaultfence.Member{{ID: "a", Reader: f.reader}, {ID: "b", Reader: f.reader}})
	close(release)
	if err != nil {
		t.Fatal(err)
	}
	if err := <-result; !errors.Is(err, vaultfence.ErrState) {
		t.Fatalf("stale readiness authorized a write: %v", err)
	}
	if _, _, err := f.authority.Load().Pending(ctx); !errors.Is(err, sql.ErrNoRows) {
		t.Fatalf("stale readiness created a reservation: %v", err)
	}
}

func TestVaultAuthorityRecoversCommittedMCPRotation(t *testing.T) {
	ctx := t.Context()
	f := startFenceFixture(t)
	g, a := stageFenceGateway(t, f, "a")
	other, b := stageFenceGateway(t, f, "b")
	provider := newFakeMCPAuthServer(t)
	provider.refresh = "rt"
	credential := mcpCredential{
		Account: testBrowserEmail, Kind: mcp.CredentialOAuth, Label: "fake recovered rotation",
		Client: native.MCPOAuthClient{ClientID: "fake", TokenURL: provider.URL + "/token", AuthStyle: int(oauth2.AuthStyleInParams)},
		State:  native.MCPCredentialState{Generation: 1, Renewer: "a", Token: &native.MCPToken{RefreshToken: "rt"}},
	}
	id, err := g.saveMCPCredential(ctx, credential)
	if err != nil {
		t.Fatal(err)
	}
	f.dropFinish.Store(true)
	if err := g.refreshMCPToken(ctx, id, 1); !errors.Is(err, vaultfence.ErrUnavailable) {
		t.Fatalf("expected lost finish: %v", err)
	}
	f.restart()
	f.dropFinish.Store(false)
	_, pending, err := f.authority.Load().Pending(ctx)
	if err != nil || pending.Generation != 1 || pending.Phase != vaultfence.Started {
		t.Fatalf("authority lost pending commit: %v %v", pending, err)
	}
	restarted, err := state.Open(g.options.Home)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = restarted.Close() })
	receipt, err := restarted.Credentials().CommittedMCPRotation(ctx, testBrowserEmail, id)
	if err != nil || receipt.OperationID != pending.ID || receipt.MembershipEpoch != pending.Epoch {
		t.Fatalf("local receipt failed reopen: %v %v", receipt, err)
	}
	if _, err := restarted.Credentials().CommittedMCPRotation(ctx, "other@example.test", id); !errors.Is(err, sql.ErrNoRows) {
		t.Fatalf("receipt exposed to another account: %v", err)
	}
	var cursor int64
	relayVaultFixture(t, g, other, &cursor, "mcp_credentials", func(change state.Change) {
		for _, secret := range []string{"rt-1", "at-1"} {
			if bytes.Contains(change.Value.Data, []byte(secret)) {
				t.Fatal("renewed provider token appeared in replication")
			}
		}
	})
	sourceRow, err := g.store.Credentials().MCP(ctx, id)
	if err != nil {
		t.Fatal(err)
	}
	peerRow, err := other.store.Credentials().MCP(ctx, id)
	if err != nil || !peerRow.Sealed || peerRow.Client != "" || peerRow.State != sourceRow.State {
		t.Fatalf("peer did not receive the exact rotated ciphertext: %v", err)
	}
	peerSecret, err := other.freshMCPSecret(ctx, id, 0)
	if err != nil || peerSecret.Generation != 2 || bridgeAuthorization(peerSecret) != "Bearer at-1" || provider.refreshAttempts.Load() != 1 {
		t.Fatalf("peer could not deliver the rotated access token: %v", err)
	}
	if _, err := other.store.Credentials().CommittedMCPRotation(ctx, testBrowserEmail, id); !errors.Is(err, sql.ErrNoRows) {
		t.Fatalf("replication conferred recovery authority: %v", err)
	}
	if _, err := b.Begin(ctx, vaultfence.NewOperation(vaultfence.Rotation, "mcp:"+id, 2)); !errors.Is(err, vaultfence.ErrBusy) {
		t.Fatalf("competing node bypassed pending recovery: %v", err)
	}
	path := "/api/mcp/credentials/" + id + "/finish-rotation"
	var reply struct {
		Operation  string `json:"operation_id"`
		Generation int64  `json:"reserved_generation"`
	}
	for range 2 {
		localCall(t, g.options.Home, http.MethodPost, path, nil, &reply)
		if reply.Operation != pending.ID || reply.Generation != 1 {
			t.Fatalf("unexpected recovery receipt: %+v", reply)
		}
	}
	if _, _, err := f.authority.Load().Pending(ctx); !errors.Is(err, sql.ErrNoRows) {
		t.Fatalf("recovered operation still pending: %v", err)
	}
	if _, err := a.Begin(ctx, vaultfence.NewOperation(vaultfence.Rotation, "mcp:"+id, 1)); !errors.Is(err, vaultfence.ErrState) {
		t.Fatalf("recovered generation reopened: %v", err)
	}
	if got, err := g.loadMCPCredential(ctx, id); err != nil || got.State.Generation != 2 || provider.refreshAttempts.Load() != 1 {
		t.Fatalf("recovery altered credential or replayed provider: %v", err)
	}
}

func TestVaultAuthorityConvertsAgreedLegacyMCP(t *testing.T) {
	ctx := t.Context()
	f := startFenceFixture(t)
	if err := f.authority.Load().ReplaceMembers(ctx, 2, []vaultfence.Member{{ID: "a", Reader: f.reader}, {ID: "b", Reader: f.reader}}); err != nil {
		t.Fatal(err)
	}
	a, _ := stageFenceGateway(t, f, "a")
	b, _ := stageFenceGateway(t, f, "b")
	if err := a.options.Library.Store.EnrollPeer("b"); err != nil {
		t.Fatal(err)
	}
	if err := b.options.Library.Store.EnrollPeer("a"); err != nil {
		t.Fatal(err)
	}
	provider := newFakeMCPAuthServer(t)
	provider.refresh = "fake-legacy-refresh"
	const id = "fake-legacy-to-seal"
	const legacyToken = "fake-legacy-refresh"
	c := a.store.Credentials()
	_, err := c.SaveMCP(ctx, state.MCPCredential{
		Account: testBrowserEmail, Kind: mcp.CredentialOAuth, Label: "Fake legacy OAuth", CreatedNode: "a",
		Client: `{"client_id":"fake","client_secret":"fake-client","auth_style":1,"token_url":"` + provider.URL + `/token","future":"keep-client"}`,
		State:  `{"generation":1,"status":"connected","renewer":"a","token":{"refresh_token":"` + legacyToken + `"},"future":"keep-state"}`,
	}, id, nil)
	if err != nil {
		t.Fatal(err)
	}
	if err := c.SetMCPApproval(ctx, testBrowserEmail, id, "github.com/test/fake", true); err != nil {
		t.Fatal(err)
	}
	proof := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != mcpProofPath || r.Method != http.MethodPost {
			t.Error("incorrect proof route")
			http.NotFound(w, r)
			return
		}
		b.serveMCPConversionProof(w, r.WithContext(context.WithValue(r.Context(), replicaPeerKey{}, "a")))
	}))
	defer proof.Close()
	target := func(context.Context, string) (*url.URL, error) { return url.Parse(proof.URL) }
	if err := a.convertLegacyMCP(ctx, testBrowserEmail, id, target); !errors.Is(err, errMCPConversionPeer) {
		t.Fatalf("conversion with missing peer row: %v", err)
	}
	if _, _, err := f.authority.Load().Pending(ctx); !errors.Is(err, sql.ErrNoRows) {
		t.Fatalf("failed proof stranded authority grant: %v", err)
	}
	var cursor int64
	relayVaultFixture(t, a, b, &cursor, "mcp_credentials", func(state.Change) {})
	if err := a.convertLegacyMCP(ctx, "other@example.test", id, target); !errors.Is(err, errMCPCredentialNotFound) {
		t.Fatalf("other account converted row: %v", err)
	}
	changedTarget := func(probeCtx context.Context, node string) (*url.URL, error) {
		row, err := c.MCP(probeCtx, id)
		if err != nil {
			return nil, err
		}
		if _, err := c.SetMCPState(probeCtx, id, strings.Replace(row.State, "keep-state", "keep-state-updated", 1), nil, nil); err != nil {
			return nil, err
		}
		return target(probeCtx, node)
	}
	if err := a.convertLegacyMCP(ctx, testBrowserEmail, id, changedTarget); !errors.Is(err, state.ErrMCPConversionChanged) {
		t.Fatalf("conversion overwrote changed local state: %v", err)
	}
	if err := a.convertLegacyMCP(ctx, testBrowserEmail, id, target); !errors.Is(err, errMCPConversionPeer) {
		t.Fatalf("conversion ignored stale peer state: %v", err)
	}
	relayVaultFixture(t, a, b, &cursor, "mcp_credentials", func(state.Change) {})
	if err := a.convertLegacyMCP(ctx, testBrowserEmail, id, target); err != nil {
		t.Fatal(err)
	}
	if err := a.convertLegacyMCP(ctx, testBrowserEmail, id, target); err != nil {
		t.Fatalf("retry: %v", err)
	}
	if provider.refreshAttempts.Load() != 0 {
		t.Fatal("conversion touched provider")
	}
	row, err := c.MCP(ctx, id)
	var cell mcpSealedCell
	if err != nil || !row.Sealed || row.Client != "" || json.Unmarshal([]byte(row.State), &cell) != nil || cell.Revision != 1 || cell.Generation != 1 {
		t.Fatalf("converted row malformed: %v", err)
	}
	if err := a.withVaultReader(func(codec vaultCodec) error {
		var raw struct {
			Client json.RawMessage
			State  json.RawMessage
		}
		record := mcpSealRecord(row)
		record.Revision = cell.Revision
		plain, err := codec.codec.Open(record, codec.key, cell.Payload)
		if err != nil {
			return err
		}
		defer clear(plain)
		if err := json.Unmarshal(plain, &raw); err != nil {
			return err
		}
		if !bytes.Contains(raw.Client, []byte("keep-client")) || !bytes.Contains(raw.State, []byte("keep-state")) {
			t.Fatal("conversion dropped legacy fields")
		}
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	relayVaultFixture(t, a, b, &cursor, "mcp_credentials", func(change state.Change) {
		if bytes.Contains(change.Value.Data, []byte(legacyToken)) || bytes.Contains(change.Value.Data, []byte("fake-client")) {
			t.Fatal("conversion emitted plaintext")
		}
	})
	got, err := b.loadMCPCredential(ctx, id)
	if err != nil || !got.sealed || got.State.Token == nil || got.State.Token.RefreshToken != legacyToken {
		t.Fatalf("peer could not read converted credential: %v", err)
	}
	metadata, err := c.MCPMetadataForAccount(ctx, testBrowserEmail)
	if err != nil || len(metadata) != 1 || !slices.Equal(metadata[0].Plugins, []string{"github.com/test/fake"}) {
		t.Fatalf("conversion lost approvals: %v", err)
	}
	if err := a.refreshMCPToken(ctx, id, 1); err != nil || provider.refreshAttempts.Load() != 1 {
		t.Fatalf("converted credential failed fenced renewal: %v", err)
	}
}

func TestVaultAuthorityMCPRefreshKeepsDispatchedSnapshot(t *testing.T) {
	for _, tc := range []struct {
		name     string
		conflict string
	}{
		{name: "lost provider response"},
		{name: "same-generation change", conflict: `{"generation":1,"status":"needs_login","renewer":"a","token":{"refresh_token":"fake-before-refresh"}}`},
		{name: "newer login", conflict: `{"generation":2,"status":"connected","renewer":"a","token":{"refresh_token":"fake-new-login"}}`},
	} {
		t.Run(tc.name, func(t *testing.T) {
			ctx := t.Context()
			f := startFenceFixture(t)
			g, _ := stageFenceGateway(t, f, "a")
			provider := newFakeMCPAuthServer(t)
			provider.refresh = "fake-before-refresh"
			id, err := g.saveMCPCredential(ctx, mcpCredential{
				Account: testBrowserEmail, Kind: mcp.CredentialOAuth, Label: "fake fenced refresh",
				Client: native.MCPOAuthClient{ClientID: "fixture", TokenURL: provider.URL + "/token", AuthStyle: int(oauth2.AuthStyleInParams)},
				State:  native.MCPCredentialState{Generation: 1, Renewer: "a", Token: &native.MCPToken{RefreshToken: provider.refresh}},
			})
			if err != nil {
				t.Fatal(err)
			}
			creds := g.store.Credentials()
			before, err := creds.MCP(ctx, id)
			if err != nil {
				t.Fatal(err)
			}
			expected := make(chan string, 1)
			provider.mu.Lock()
			provider.dropRefreshResponse = tc.conflict == ""
			provider.onRefresh = func() {
				row := before
				defer func() { expected <- row.State }()
				reservation, err := creds.MCPRotation(ctx, id)
				if err != nil || !reservation.Dispatched {
					t.Errorf("provider reached before durable local dispatch: %v", err)
				}
				if tc.conflict == "" {
					return
				}
				// Simulate the repository applying another authenticated cell while the provider runs.
				err = g.withVaultReader(func(codec vaultCodec) error {
					_, err := creds.SetMCPState(ctx, id, tc.conflict, nil, func(previous, next state.MCPCredential) (string, error) {
						body, err := sealMCP(codec, previous, next)
						row.State = body
						return body, err
					})
					return err
				})
				if err != nil || row.State == before.State || row.State == "" {
					t.Errorf("failed to write the competing cell: %v", err)
				}
			}
			provider.mu.Unlock()

			err = g.refreshMCPToken(ctx, id, 1)
			if tc.conflict == "" {
				if err == nil || !strings.Contains(err.Error(), "unknown provider outcome") {
					t.Fatalf("lost response did not leave an unknown outcome: %v", err)
				}
			} else if !errors.Is(err, state.ErrMCPRotationCredentialChanged) {
				t.Fatalf("stale provider result was not rejected: %v", err)
			}
			select {
			case want := <-expected:
				got, err := creds.MCP(ctx, id)
				if err != nil || got.State != want {
					t.Fatalf("refresh changed the preserved cell: %v", err)
				}
			default:
				t.Fatal("fake provider did not see the original refresh token")
			}
			if r, err := creds.MCPRotation(ctx, id); err != nil || !r.Dispatched {
				t.Fatalf("failed publication released dispatch: %v", err)
			}
			if _, err := creds.CommittedMCPRotation(ctx, testBrowserEmail, id); !errors.Is(err, sql.ErrNoRows) {
				t.Fatalf("failed publication emitted a receipt: %v", err)
			}
			if err := g.refreshMCPToken(ctx, id, 2); !errors.Is(err, vaultfence.ErrBusy) {
				t.Fatalf("unresolved provider operation did not fence retry: %v", err)
			}
			if provider.refreshAttempts.Load() != 1 {
				t.Fatal("provider was called again after an unresolved operation")
			}
		})
	}
}
