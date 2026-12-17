//go:build darwin || linux

package gateway

import (
	"context"
	"crypto/sha256"
	"fmt"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strconv"
	"sync/atomic"
	"testing"

	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
)

// Drive Rust maintenance against a Go Main through an enrolled LocalAPI peer.
func TestRustLogsForwardGoParity(t *testing.T) {
	host, db := os.Getenv("AGENTPACK_RUST_HOST_TEST"), os.Getenv("AGENTPACK_RUST_DB")
	if host == "" || db == "" {
		t.Skip("set AGENTPACK_RUST_HOST_TEST and AGENTPACK_RUST_DB")
	}
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	main := traceGateway(t, "main")
	if err := main.options.Library.Store.EnrollPeer("source"); err != nil {
		t.Fatal(err)
	}
	if _, err := main.store.DB.Exec("INSERT INTO mesh_settings(key,value) VALUES ('main_node','main')"); err != nil {
		t.Fatal(err)
	}
	mux := http.NewServeMux()
	main.registerDiagnostics(mux)
	var calls atomic.Int32
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method == http.MethodPost && calls.Add(1) == 1 {
			http.Error(w, "offline", 503)
			return
		}
		mux.ServeHTTP(w, r.WithContext(context.WithValue(r.Context(), replicaPeerKey{}, "source")))
	}))
	defer server.Close()
	home := t.TempDir()
	data, err := os.ReadFile(db)
	if err != nil {
		t.Fatal(err)
	}
	hash := fmt.Sprintf("%x", sha256.Sum256(data))
	dir := filepath.Join(home, "agentpack-libs", "db", "1.2.3", hash)
	if err = os.MkdirAll(dir, 0700); err != nil {
		t.Fatal(err)
	}
	if err = os.WriteFile(filepath.Join(dir, "libap_db"+filepath.Ext(db)), data, 0700); err != nil {
		t.Fatal(err)
	}
	pin := fmt.Sprintf(`{"pins":{"db":{"abi_major":1,"libraries":[{"name":"db","version":"1.2.3","sha256":{"%s/%s":"%s"}}]}}}`, runtime.GOOS, runtime.GOARCH, hash)
	if err = os.WriteFile(filepath.Join(home, "libs.lock"), []byte(pin), 0600); err != nil {
		t.Fatal(err)
	}
	cmd := exec.CommandContext(t.Context(), host, "--ignored", "--exact", "state::obs::store::go_main")
	socket := fmt.Sprintf("/tmp/ap-logs-%s.sock", network.RandomToken()[:14])
	listener, err := net.Listen("unix", socket)
	if err != nil {
		t.Fatal(err)
	}
	localAPI := &http.Server{Handler: http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/localapi/v0/status" {
			t.Errorf("unexpected LocalAPI request %s", r.URL.Path)
		}
		fmt.Fprint(w, `{"BackendState":"Running","Self":{"ID":"source","UserID":7},"Peer":{"go":{"ID":"main","UserID":7,"Online":true,"TailscaleIPs":["100.64.0.1"]}}}`)
	})}
	go localAPI.Serve(listener)
	defer localAPI.Close()
	port := server.Listener.Addr().(*net.TCPAddr).Port
	cmd.Env = append(os.Environ(), "AGENTPACK_HOME="+home, "TS_SOCKET="+socket, "AGENTPACK_TEST_MESH_PORTS="+strconv.Itoa(port)+",0")
	if out, err := cmd.CombinedOutput(); err != nil || calls.Load() != 2 {
		t.Fatalf("uploads=%d %s %v", calls.Load(), out, err)
	}
	events, err := obs.Query(t.Context(), main.options.Home, obs.Filter{})
	if err != nil || len(events) != 2 || events[0].NodeID == "main" || events[0].NodeID != events[1].NodeID || events[1].Name != "parent" {
		t.Fatalf("Main retained events %+v %v", events, err)
	}
}
