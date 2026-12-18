//go:build darwin || linux

package gateway

import (
	"bufio"
	"context"
	"crypto/sha256"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/gorilla/websocket"
	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
	"tailscale.com/client/local"
)

// Exercise the real Go peer dispatcher and proxy. Only the daemon and workers are fixtures.
func rustMeshPair(t *testing.T, workers bool, prepare ...func(*Gateway)) (goNode, rustNode *Gateway, owner session.Actor, base, addr string) {
	t.Helper()
	return rustMeshPairObserved(t, workers, nil, prepare...)
}

func rustMeshPairObserved(t *testing.T, workers bool, observe func(http.ResponseWriter, *http.Request, http.Handler), prepare ...func(*Gateway)) (goNode, rustNode *Gateway, owner session.Actor, base, addr string) {
	t.Helper()
	host, db := os.Getenv("AGENTPACK_RUST_HOST"), os.Getenv("AGENTPACK_RUST_DB")
	if host == "" || db == "" {
		t.Skip("set AGENTPACK_RUST_HOST (debug) and AGENTPACK_RUST_DB")
	}
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	check := func(err error) {
		t.Helper()
		if err != nil {
			t.Fatal(err)
		}
	}
	rustHome, err := filepath.EvalSymlinks(t.TempDir())
	check(err)
	root := filepath.Join(rustHome, "install")
	check(os.Mkdir(root, 0700))
	binary := filepath.Join(root, "ap-host")
	copyFile := func(src, dest string) []byte {
		t.Helper()
		data, err := os.ReadFile(src)
		check(err)
		check(os.WriteFile(dest, data, 0700))
		return data
	}
	copyFile(host, binary)
	lib := filepath.Join(root, "agentpack-libs", "db", "1.2.3", "libap_db"+filepath.Ext(db))
	check(os.MkdirAll(filepath.Dir(lib), 0700))
	hash := sha256.Sum256(copyFile(db, lib))
	manifest := fmt.Sprintf(`{"abi_major":1,"libraries":[{"name":"db","version":"1.2.3","sha256":{"%s/%s":"%x"}}]}`, runtime.GOOS, runtime.GOARCH, hash)
	if len(prepare) > 0 {
		pin := func(name, source string) {
			if source == "" {
				return
			}
			path := filepath.Join(root, "agentpack-libs", name, "1.2.3", "libap_"+name+filepath.Ext(source))
			check(os.MkdirAll(filepath.Dir(path), 0700))
			digest := sha256.Sum256(copyFile(source, path))
			manifest = strings.TrimSuffix(manifest, "]}") + fmt.Sprintf(`,{"name":%q,"version":"1.2.3","sha256":{"%s/%s":"%x"}}]}`, name, runtime.GOOS, runtime.GOARCH, digest)
		}
		pin("pm", os.Getenv("AGENTPACK_RUST_PM"))
		for _, name := range []string{"agy", "claude", "codex", "cursor", "grok", "omp", "opencode"} {
			pin("harness_"+name, os.Getenv("AGENTPACK_RUST_"+strings.ToUpper(name)))
		}
	}
	check(os.WriteFile(filepath.Join(root, "release-manifest.json"), []byte(manifest), 0600))
	goNode, _ = registryGateway(t, "go-node", "rust-node")
	rustNode, _ = identityGateway(t, rustHome, nil)
	owner = session.Actor{Kind: "browser", User: testBrowserEmail, Incarnation: "mesh-owner"}
	for name, g := range map[string]*Gateway{"go": goNode, "rust": rustNode} {
		_, err := g.store.DB.Exec("UPDATE users SET incarnation=? WHERE email=?", owner.Incarnation, owner.User)
		check(err)
		testBrowserSession(t, g.auth, owner.User, "viewer")
		if !workers {
			continue
		}
		id := "session-" + name
		check(session.UpsertSession(t.Context(), g.store.DB, session.SessionInfo{ID: id, Transport: "acp", StartedBy: &owner}))
		worker := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if r.URL.Path == "/attach" && r.URL.Query().Get("since") == "7" && r.Header.Get("Authorization") == "Bearer "+strings.Repeat("a", 64) {
				conn, err := (&websocket.Upgrader{}).Upgrade(w, r, nil)
				if err != nil {
					t.Error(err)
					return
				}
				defer conn.Close()
				conn.SetReadDeadline(time.Now().Add(time.Second))
				kind, data, err := conn.ReadMessage()
				if err != nil {
					t.Error(err)
					return
				}
				if err := conn.WriteMessage(kind, append([]byte(name+":"), data...)); err != nil {
					t.Error(err)
				}
				return
			}
			body, _ := io.ReadAll(r.Body)
			// Gateways probe each published worker on startup, as a real worker answers.
			if r.URL.Path == "/state" && r.Method == http.MethodGet {
				fmt.Fprint(w, `{"running":true,"exit_code":-1}`)
				return
			}
			if r.URL.Path != "/conversation/cancel" || r.Header.Get("Authorization") != "Bearer "+strings.Repeat("a", 64) || string(body) != "{}" {
				t.Errorf("worker got unexpected request: %s %s", r.Method, r.URL.RequestURI())
			}
			fmt.Fprintf(w, `{"worker":%q}`, name)
		}))
		t.Cleanup(worker.Close)
		dir := filepath.Join(g.options.Home, "network", "sessions", id)
		check(os.MkdirAll(dir, 0700))
		check(network.PublishWorkerEndpoint(dir, network.WorkerRecord{ID: id, Address: worker.Listener.Addr().String(), Secret: strings.Repeat("a", 64)}))
	}
	if workers {
		check(session.UpsertSession(t.Context(), rustNode.store.DB, session.SessionInfo{ID: "saved", Transport: "acp", StartedBy: &owner}))
		_, err := rustNode.store.DB.Exec("UPDATE sessions SET node_id='go-node',last_seq=1 WHERE id='saved'")
		check(err)
		_, err = rustNode.store.DB.Exec(`INSERT INTO conversation_events(session_id,seq,body) VALUES('saved',1,'{"seq":1,"kind":"prompt"}')`)
		check(err)
	}
	for _, seed := range prepare {
		seed(rustNode)
	}
	peer := httptest.NewUnstartedServer(nil)
	handler := goNode.tailnet.PeerHandler(goNode.store, goNode, &mesh.Peer{ID: "go-node", HostName: "go", UserID: 7}, peer.Listener.Addr().String())
	probe := make(chan struct{}, 1)
	peer.Config.Handler = http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Cookie") != "" || r.Header.Get("Authorization") != "" || r.URL.Query().Has("node") || r.Header.Get("Origin") != "" {
			t.Error("credentials or routing headers reached peer")
		}
		next := handler
		if r.URL.Path == "/api/sessions/saved/conversation" {
			next = http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) { http.Error(w, "offline", 503) })
		}
		if observe == nil {
			next.ServeHTTP(w, r)
		} else {
			observe(w, r, next)
		}
		if r.URL.Path == "/peer" {
			select {
			case probe <- struct{}{}:
			default:
			}
		}
	})
	peer.Start()
	t.Cleanup(peer.Close)
	daemon := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		fmt.Fprint(w, `{"Node":{"StableID":"rust-node","User":7,"Addresses":["127.0.0.1/32"]},"UserProfile":{"LoginName":"example"}}`)
	}))
	t.Cleanup(daemon.Close)
	mesh.Tailscale = local.Client{UseSocketOnly: true, OmitAuth: true, Dial: func(ctx context.Context, _, _ string) (net.Conn, error) {
		return new(net.Dialer).DialContext(ctx, "tcp", daemon.Listener.Addr().String())
	}}
	t.Cleanup(func() { mesh.Tailscale = noTailscale() })
	socket := fmt.Sprintf("/tmp/ap-mesh-%s.sock", network.RandomToken()[:14])
	listener, err := net.Listen("unix", socket)
	check(err)
	localAPI := &http.Server{Handler: http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch r.URL.Path {
		case "/localapi/v0/status":
			fmt.Fprint(w, `{"BackendState":"Running","Self":{"ID":"rust-node","HostName":"rust","UserID":7,"TailscaleIPs":["100.64.0.2"]},"Peer":{"go":{"ID":"go-node","HostName":"go","UserID":7,"Online":true,"TailscaleIPs":["100.64.0.1"]},"blocked":{"ID":"blocked","HostName":"blocked","UserID":8,"Online":true}}}`)
		case "/localapi/v0/whois":
			if r.URL.Query().Get("addr") != "127.0.0.1" {
				t.Error("wrong whois address")
			}
			fmt.Fprint(w, `{"Node":{"ID":10,"StableID":"go-node","User":7,"Addresses":["127.0.0.1/32"]}}`)
		default:
			http.NotFound(w, r)
		}
	})}
	go localAPI.Serve(listener)
	t.Cleanup(func() { localAPI.Close() })
	reserved, err := net.Listen("tcp", "127.0.0.1:0")
	check(err)
	addr = reserved.Addr().String()
	reserved.Close()
	ports := strings.Split(peer.Listener.Addr().String(), ":")[1] + "," + strings.Split(addr, ":")[1]
	command := exec.CommandContext(t.Context(), binary, "gateway", "serve", "--listen", "127.0.0.1:0")
	command.Env = append(os.Environ(), "AGENTPACK_HOME="+rustNode.options.Home, "TS_SOCKET="+socket, "AGENTPACK_TEST_MESH_PORTS="+ports, "AGENTPACK_PUBLIC_URL=https://gateway.test")
	command.Stderr = os.Stderr
	pipe, err := command.StdoutPipe()
	check(err)
	check(command.Start())
	t.Cleanup(func() { command.Process.Kill(); command.Wait() })
	line, err := bufio.NewReader(pipe).ReadString('\n')
	check(err)
	base = strings.TrimSpace(line)
	select {
	case <-probe:
	case <-time.After(time.Second):
		t.Fatal("no initial discovery")
	}
	return
}

func TestRustMeshGoParity(t *testing.T) {
	var peers []goPeerExchange
	var mu sync.Mutex
	goNode, rustNode, owner, base, addr := rustMeshPairObserved(t, true, func(w http.ResponseWriter, r *http.Request, next http.Handler) {
		switch r.URL.Path {
		case "/api/sessions/saved/conversation", "/api/agents/defaults", "/api/sessions/session-go/conversation/cancel":
			if os.Getenv("AGENTPACK_RECORD_PARITY") != "" {
				exchange := observeGoPeer(w, r, next)
				mu.Lock()
				peers = append(peers, exchange)
				mu.Unlock()
				return
			}
		}
		next.ServeHTTP(w, r)
	})
	type step struct {
		Method      string `json:"method"`
		Path        string `json:"path"`
		Status      int    `json:"status"`
		Want        string `json:"want"`
		Incarnation string `json:"incarnation,omitempty"`
	}
	var browser, inbound []step
	var frames = map[string][]any{}
	check := func(err error) {
		t.Helper()
		if err != nil {
			t.Fatal(err)
		}
	}
	var err error
	client := &http.Client{Timeout: time.Second}
	t.Cleanup(client.CloseIdleConnections)
	fromRust := func(method, path string, code int, want string) {
		t.Helper()
		var body io.Reader
		if method == "POST" {
			body = strings.NewReader("{}")
		}
		r, err := http.NewRequestWithContext(t.Context(), method, base+path, body)
		check(err)
		r.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "viewer"})
		r.Header.Set("Origin", base)
		r.Header.Set("X-Agentpack-User", "spoof@example.com")
		resp, err := client.Do(r)
		check(err)
		defer resp.Body.Close()
		data, err := io.ReadAll(resp.Body)
		check(err)
		if resp.StatusCode != code || !strings.Contains(string(data), want) {
			t.Fatalf("Rust %s got %d %s", path, resp.StatusCode, data)
		}
		browser = append(browser, step{Method: method, Path: path, Status: resp.StatusCode, Want: want})
	}
	goNode.options.PublicURL = "https://gateway.test"
	check(goNode.loadPublic(t.Context()))
	for _, test := range []struct {
		method, path string
		code         int
		want         string
	}{
		{"GET", "/api/settings", 200, `"pinned":true`},
		{"POST", "/api/settings/public", 409, "AGENTPACK_PUBLIC_URL"},
	} {
		req := httptest.NewRequest(test.method, goNode.origin.String()+test.path, strings.NewReader("{}"))
		req.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "viewer"})
		req.Header.Set("Origin", goNode.origin.String())
		w := httptest.NewRecorder()
		goNode.Handler().ServeHTTP(w, req)
		if w.Code != test.code || !strings.Contains(w.Body.String(), test.want) {
			t.Fatalf("Go %s got %d %s", test.path, w.Code, w.Body.String())
		}
		fromRust(test.method, test.path, test.code, test.want)
	}
	fromRust("GET", "/api/nodes?discover=1", 200, "go-node")
	fromRust("GET", "/api/sessions?node=go-node", 200, `"id":"saved"`)
	fromRust("GET", "/api/sessions/saved/conversation?stream=1", 200, "id: 1\ndata:")
	fromRust("GET", "/api/topology", 200, "not-allowed")
	fromRust("GET", "/api/agents/defaults?node=go-node", 200, "agentpack_tools")
	fromRust("POST", "/api/sessions/session-go/conversation/cancel?node=go-node", 200, `"worker":"go"`)
	fromRust("GET", "/api/settings?node=go-node", 400, "route unavailable")
	if !goNode.MeshPeer("rust-node") {
		t.Fatal("Go did not enroll Rust on contact")
	}
	target, _ := url.Parse("http://" + addr)
	fromGo := func(method, path string, code int, want string) {
		t.Helper()
		var body io.Reader
		if method == "POST" {
			body = strings.NewReader("{}")
		}
		r := httptest.NewRequest(method, "http://localhost"+path+"?node=rust-node", body)
		r.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "spoof"})
		w := httptest.NewRecorder()
		mesh.ProxyTo(w, r.WithContext(session.WithActor(r.Context(), owner)), goNode, "rust-node", target)
		if w.Code != code || !strings.Contains(w.Body.String(), want) {
			t.Fatalf("Go %s got %d %s", path, w.Code, w.Body.String())
		}
		inbound = append(inbound, step{Method: method, Path: path, Status: w.Code, Want: want, Incarnation: owner.Incarnation})
	}
	fromGo("GET", "/api/agents/defaults", 200, "agentpack_tools")
	fromGo("POST", "/api/sessions/session-rust/conversation/cancel", 200, `"worker":"rust"`)
	fromGo("GET", "/api/old-peer-unknown", 404, "not found")
	goProxy := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		mesh.ProxyTo(w, r.WithContext(session.WithActor(r.Context(), owner)), goNode, "rust-node", target)
	}))
	t.Cleanup(goProxy.Close)
	for node, origin := range map[string]string{"go": base, "rust": goProxy.URL} {
		uri := "ws" + strings.TrimPrefix(origin, "http") + "/api/sessions/session-" + node + "/terminal?since=7&node=" + node + "-node"
		headers := http.Header{"Origin": {origin}, "Cookie": {"agentpack_session=viewer"}}
		conn, resp, err := websocket.DefaultDialer.DialContext(t.Context(), uri, headers)
		if err != nil {
			if resp != nil {
				data, _ := io.ReadAll(resp.Body)
				t.Log(resp.StatusCode, string(data))
			}
			t.Fatalf("terminal on %s: %v", node, err)
		}
		check(conn.SetReadDeadline(time.Now().Add(time.Second)))
		check(conn.WriteMessage(websocket.BinaryMessage, []byte("test")))
		kind, data, err := conn.ReadMessage()
		conn.Close()
		if err != nil || kind != websocket.BinaryMessage || string(data) != node+":test" {
			t.Fatalf("terminal on %s: %d %q %v", node, kind, data, err)
		}
		frames[node] = []any{kind, "test", string(data)}
	}
	owner.Incarnation = "obsolete"
	fromGo("POST", "/api/sessions/session-rust/conversation/cancel", 403, "forwarded account refused")
	var enrolled bool
	check(rustNode.store.Reader.QueryRow("SELECT mesh FROM registry_peers WHERE node_id='go-node'").Scan(&enrolled))
	if !enrolled {
		t.Fatal("Rust did not pair")
	}
	_, err = rustNode.store.DB.Exec("UPDATE registry_peers SET mesh=0,removed=1 WHERE node_id='go-node'")
	check(err)
	fromGo("GET", "/api/agents/defaults", 403, "peer is not enrolled")
	mu.Lock()
	defer mu.Unlock()
	recordGoParity(t, "peer.json", peers)
	recordGoParity(t, "browser.json", browser)
	recordGoParity(t, "inbound.json", inbound)
	recordGoParity(t, "terminal.json", []any{frames})
}
