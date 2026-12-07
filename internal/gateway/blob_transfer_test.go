package gateway

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"net"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"path/filepath"
	"strings"
	"sync/atomic"
	"testing"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
	"tailscale.com/client/local"
)

func blobTransferGateways(t *testing.T) (*Gateway, *Gateway, *url.URL) {
	t.Helper()
	source, _ := identityGateway(t, t.TempDir(), nil)
	receiver, origin := identityGateway(t, t.TempDir(), nil)
	for node, g := range map[string]*Gateway{"source": source, "receiver": receiver} {
		if err := g.store.BindNode(t.Context(), node); err != nil {
			t.Fatal(err)
		}
		g.options.Library.Store = replicaStore(t)
	}
	if err := source.options.Library.Store.EnrollPeer("receiver"); err != nil {
		t.Fatal(err)
	}
	if err := receiver.options.Library.Store.EnrollPeer("source"); err != nil {
		t.Fatal(err)
	}
	return source, receiver, origin
}

func TestPeerBlobFetchChecksHashCachesAndEnforcesQuota(t *testing.T) {
	source, receiver, _ := blobTransferGateways(t)
	png := []byte{0x89, 'P', 'N', 'G', 13, 10, 26, 10, 0, 1}
	sourceDir, err := sessionBlobDir(source.options.Home, "session-source")
	if err != nil {
		t.Fatal(err)
	}
	sha, err := network.StoreSessionBlob(sourceDir, png)
	if err != nil {
		t.Fatal(err)
	}
	if err := network.AdvertiseBlob(t.Context(), source.auth.store, "session-source", sha, int64(len(png))); err != nil {
		t.Fatal(err)
	}
	if _, err := receiver.auth.store.DB.Exec("INSERT INTO blob_locations(sha,node_id,session_id,size) VALUES (?,'source','session-source',?)", sha, len(png)); err != nil {
		t.Fatal(err)
	}
	var calls atomic.Int32
	var corrupt atomic.Bool
	mux := http.NewServeMux()
	mux.HandleFunc("GET /api/sessions/{id}/blobs/{sha}", source.serveBlob)
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		calls.Add(1)
		if corrupt.Load() {
			w.Write([]byte("incorrect bytes"))
			return
		}
		r = r.WithContext(context.WithValue(r.Context(), replicaPeerKey{}, "receiver"))
		mux.ServeHTTP(w, r)
	}))
	defer server.Close()
	target, _ := url.Parse(server.URL)
	targetFor := func(context.Context, string) (*url.URL, error) { return target, nil }
	data, err := receiver.fetchBlob(t.Context(), "session-copy", sha, "", targetFor)
	if err != nil || !bytes.Equal(data, png) || calls.Load() != 1 {
		t.Fatalf("peer fetch: %q %v calls=%d", data, err, calls.Load())
	}
	if _, err := receiver.fetchBlob(t.Context(), "session-other", sha, "", targetFor); err != nil || calls.Load() != 1 {
		t.Fatalf("ignored local copy in another session: %v calls=%d", err, calls.Load())
	}
	var session string
	if err := receiver.auth.store.Reader.QueryRow("SELECT session_id FROM blob_locations WHERE sha=? AND node_id='receiver'", sha).Scan(&session); err != nil || session != "session-other" {
		t.Fatalf("cached location: %s %v", session, err)
	}
	corrupt.Store(true)
	wanted := sha256.Sum256(append(append([]byte(nil), png...), 2))
	badSHA := hex.EncodeToString(wanted[:])
	if _, err := receiver.auth.store.DB.Exec("INSERT INTO blob_locations(sha,node_id,session_id,size) VALUES (?,'source','session-source',?)", badSHA, len(png)+1); err != nil {
		t.Fatal(err)
	}
	if _, err := receiver.fetchBlob(t.Context(), "session-corrupt", badSHA, "", targetFor); !errors.Is(err, network.ErrBlobIntegrity) {
		t.Fatalf("accepted corrupt peer bytes: %v", err)
	}
	badDir, _ := sessionBlobDir(receiver.options.Home, "session-corrupt")
	if _, err := os.Stat(network.BlobPath(badDir, badSHA)); !os.IsNotExist(err) {
		t.Fatalf("published corrupt copy: %v", err)
	}
	quotaDir, _ := sessionBlobDir(receiver.options.Home, "session-full")
	if err := os.MkdirAll(filepath.Join(quotaDir, "blobs"), 0700); err != nil {
		t.Fatal(err)
	}
	file, err := os.Create(filepath.Join(quotaDir, "blobs", strings.Repeat("b", 64)))
	if err != nil {
		t.Fatal(err)
	}
	if err := file.Truncate(network.MaxSessionBlobBytes); err != nil {
		t.Fatal(err)
	}
	file.Close()
	if _, err := receiver.fetchBlob(t.Context(), "session-full", sha, "", targetFor); !errors.Is(err, network.ErrSessionBlobQuota) {
		t.Fatalf("bypassed local quota: %v", err)
	}
	copyDir, _ := sessionBlobDir(receiver.options.Home, "session-copy")
	if err := os.WriteFile(network.BlobPath(copyDir, sha), []byte("corrupt local copy"), 0600); err != nil {
		t.Fatal(err)
	}
	before := calls.Load()
	if _, err := receiver.fetchBlob(t.Context(), "session-copy", sha, "", targetFor); !errors.Is(err, network.ErrBlobIntegrity) || calls.Load() != before {
		t.Fatalf("silently replaced corrupt local bytes: %v", err)
	}
}

func TestWorkerBlobUploadRecordsLocation(t *testing.T) {
	g, _ := identityGateway(t, t.TempDir(), nil)
	dir, _ := sessionBlobDir(g.options.Home, "session-upload")
	worker := &network.WorkerHTTP{StateStore: g.store, SessionDir: dir}
	mux := http.NewServeMux()
	worker.RegisterConversation(mux)
	png := []byte{0x89, 'P', 'N', 'G', 13, 10, 26, 10}
	r := httptest.NewRequest("POST", "/conversation/blobs", bytes.NewReader(png))
	w := httptest.NewRecorder()
	mux.ServeHTTP(w, r)
	if w.Code != 200 {
		t.Fatalf("upload: %d %s", w.Code, w.Body.String())
	}
	var count, size int
	if err := g.store.Reader.QueryRow("SELECT count(*),sum(size) FROM blob_locations WHERE session_id='session-upload'").Scan(&count, &size); err != nil || count != 1 || size != len(png) {
		t.Fatalf("upload location: %d %d %v", count, size, err)
	}
}

func TestFetchBlobBeforeLocationReplicates(t *testing.T) {
	g, _ := identityGateway(t, t.TempDir(), nil)
	g.options.Library.Store = replicaStore(t)
	const owner, id = "source", "session-live"
	if err := g.options.Library.Store.EnrollPeer(owner); err != nil {
		t.Fatal(err)
	}
	png := []byte{0x89, 'P', 'N', 'G', 13, 10, 26, 10}
	sum := sha256.Sum256(png)
	sha := hex.EncodeToString(sum[:])
	mux := http.NewServeMux()
	mux.HandleFunc("GET /api/sessions/"+id+"/blobs/"+sha, func(w http.ResponseWriter, r *http.Request) {
		network.WriteSessionBlob(w, png)
	})
	source := httptest.NewServer(mux)
	defer source.Close()
	target, err := url.Parse(source.URL)
	if err != nil {
		t.Fatal(err)
	}
	ctx := context.WithValue(t.Context(), sessionRowKey{}, session.SessionInfo{ID: id, NodeID: owner})
	got, err := g.fetchBlob(ctx, id, sha, "", func(_ context.Context, node string) (*url.URL, error) {
		if node != owner {
			t.Fatalf("requested blob from %q, want session owner %q", node, owner)
		}
		return target, nil
	})
	if err != nil || !bytes.Equal(got, png) {
		t.Fatalf("fetch unadvertised image: %x, %v", got, err)
	}
}

func TestColdPeerHTMLBlobRendersAndCachesOriginal(t *testing.T) {
	source, receiver, origin := blobTransferGateways(t)
	if err := mesh.WriteSharingConfig(receiver.store, mesh.SharingConfig{Enabled: true, Allow: []string{"source"}}); err != nil {
		t.Fatal(err)
	}
	const id = "session-remote-html"
	doc := []byte("<!doctype html><title>Remote report</title><p>Remote HTML</p>")
	sourceDir, err := sessionBlobDir(source.options.Home, id)
	if err != nil {
		t.Fatal(err)
	}
	sha, err := network.StoreSessionBlob(sourceDir, doc)
	if err != nil {
		t.Fatal(err)
	}
	path := "/api/sessions/" + id + "/blobs/" + sha

	var transfers atomic.Int32
	mux := http.NewServeMux()
	mux.HandleFunc("GET /api/sessions/{id}/blobs/{sha}", source.serveBlob)
	peer := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		transfers.Add(1)
		if r.URL.Path != path || r.URL.RawQuery != "" {
			t.Errorf("peer request = %s, want raw transfer at %s", r.URL, path)
		}
		mux.ServeHTTP(w, r.WithContext(context.WithValue(r.Context(), replicaPeerKey{}, "receiver")))
	}))
	t.Cleanup(peer.Close)

	// Keep tailnet discovery and all peer traffic on the fixture's loopback listeners.
	tailnet := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/localapi/v0/status" {
			http.NotFound(w, r)
			return
		}
		w.Header().Set("Content-Type", "application/json")
		fmt.Fprintf(w, "{\"BackendState\":\"Running\",\"Self\":{\"ID\":\"receiver\"},\"Peer\":{\"nodekey:%s\":{\"ID\":\"source\",\"Online\":true,\"TailscaleIPs\":[\"100.64.0.2\"]}}}", strings.Repeat("1", 64))
	}))
	t.Cleanup(tailnet.Close)
	transport, localAPI := mesh.Transport, mesh.Tailscale
	mesh.Tailscale = local.Client{UseSocketOnly: true, Dial: func(ctx context.Context, _, _ string) (net.Conn, error) {
		return (&net.Dialer{}).DialContext(ctx, "tcp", tailnet.Listener.Addr().String())
	}}
	isolated := transport.Clone()
	isolated.DialContext = func(ctx context.Context, _, addr string) (net.Conn, error) {
		if addr != net.JoinHostPort("100.64.0.2", mesh.Port) {
			return nil, fmt.Errorf("unexpected peer address %s", addr)
		}
		return (&net.Dialer{}).DialContext(ctx, "tcp", peer.Listener.Addr().String())
	}
	mesh.Transport = isolated
	t.Cleanup(func() {
		isolated.CloseIdleConnections()
		mesh.Transport, mesh.Tailscale = transport, localAPI
	})

	const cookie = "remote-html-browser"
	testBrowserSession(t, receiver.auth, testBrowserEmail, cookie)
	browserGET := func(query string) *httptest.ResponseRecorder {
		r := httptest.NewRequest(http.MethodGet, origin.String()+path+query, nil)
		r.AddCookie(&http.Cookie{Name: "agentpack_session", Value: cookie})
		w := httptest.NewRecorder()
		receiver.Handler().ServeHTTP(w, r)
		return w
	}
	// The browser sees the event before either the session row or location reaches this node.
	w := browserGET("?view=html&node=source")
	if w.Code != http.StatusOK || w.Header().Get("Content-Type") != "text/html; charset=utf-8" ||
		!strings.Contains(w.Header().Get("Content-Security-Policy"), "sandbox allow-scripts") ||
		!strings.Contains(w.Body.String(), richHTMLBootstrap) || !strings.Contains(w.Body.String(), "<p>Remote HTML</p>") {
		t.Fatalf("cold HTML response: %d %v %q", w.Code, w.Header(), w.Body.String())
	}
	if transfers.Load() != 1 {
		t.Fatalf("cold transfers = %d, want 1", transfers.Load())
	}
	peer.Close()
	receiverDir, err := sessionBlobDir(receiver.options.Home, id)
	if err != nil {
		t.Fatal(err)
	}
	cached, err := network.ReadSessionBlob(receiverDir, sha)
	if err != nil || !bytes.Equal(cached, doc) {
		t.Fatalf("cached author bytes = %q, err = %v", cached, err)
	}
	if warm := browserGET("?view=html&node=source"); warm.Code != http.StatusOK || warm.Body.String() != w.Body.String() {
		t.Fatalf("offline cached HTML response = %d, want the cold representation", warm.Code)
	}
	if download := browserGET(""); download.Code != http.StatusOK || !bytes.Equal(download.Body.Bytes(), doc) {
		t.Fatalf("raw cached download: %d %q", download.Code, download.Body.Bytes())
	}
}
