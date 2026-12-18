package integration

import (
	"bufio"
	"context"
	"crypto/sha256"
	"encoding/json"
	"io"
	"net"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"sync"
	"syscall"
	"testing"
	"time"

	"github.com/gofrs/flock"
	"github.com/olegpustovit/agentpack/internal/gateway"
	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
	"github.com/olegpustovit/agentpack/internal/state/statetest"
)

const lifecycleGoFixture = "AGENTPACK_TEST_RUST_LIFECYCLE_GO_HOME"

func runLifecycleGoFixture(ctx context.Context, home string) error {
	restoreDiagnostics := obs.SetDefault(nil, obs.Metadata{})
	defer restoreDiagnostics()
	savedSocket, savedSocketOnly, savedTransport := mesh.Tailscale.Socket, mesh.Tailscale.UseSocketOnly, mesh.MutationTransport
	defer func() {
		mesh.Tailscale.Socket, mesh.Tailscale.UseSocketOnly, mesh.MutationTransport = savedSocket, savedSocketOnly, savedTransport
	}()
	mesh.Tailscale.Socket, mesh.Tailscale.UseSocketOnly = filepath.Join(home, "offline.sock"), true
	if port, _, ok := strings.Cut(os.Getenv("AGENTPACK_TEST_MESH_PORTS"), ","); ok {
		mesh.Tailscale.Socket = os.Getenv("TS_SOCKET")
		transport := mesh.MutationTransport.Clone()
		transport.DialContext = func(ctx context.Context, network, address string) (net.Conn, error) {
			if address != "100.64.0.1:"+mesh.Port {
				return nil, &net.OpError{Op: "dial", Err: os.ErrNotExist}
			}
			return (&net.Dialer{}).DialContext(ctx, network, net.JoinHostPort("127.0.0.1", port))
		}
		mesh.MutationTransport = transport
		defer transport.CloseIdleConnections()
	}
	// The Rust gateway reads the same variable, so a parity test can drive a reaper pass at once.
	interval, _ := time.ParseDuration(os.Getenv("AGENTPACK_TEST_REAP_INTERVAL"))
	poll, _ := time.ParseDuration(os.Getenv("AGENTPACK_TEST_STATE_POLL"))
	crewPoll, _ := time.ParseDuration(os.Getenv("AGENTPACK_TEST_CREW_POLL"))
	// Chats start in-process here; the Rust gateway launches its own session-worker.
	workers, stopWorkers := context.WithCancel(ctx)
	var running sync.WaitGroup
	defer func() { stopWorkers(); running.Wait() }()
	start := func(ctx context.Context, info session.SessionInfo, fork string) (string, error) {
		ready, exited := make(chan string, 1), make(chan error, 1)
		launch := network.WorkerLaunch{Session: info, Program: os.Args[0], Directory: info.Directory, Transport: info.Transport, ForkSessionID: fork}
		if info.Transport == "shell" {
			launch.Program, launch.Arguments = os.Getenv("SHELL"), []string{"-l"}
			launch.Rows, launch.Columns = 24, 80
		} else if info.Harness == "opencode" && (info.Transport == "terminal" || info.Transport == "") {
			launch.Program = os.Getenv("OPENCODE_PATH")
			launch.Rows, launch.Columns = 24, 80
		}
		workerCtx, cancelWorker := context.WithCancel(workers)
		running.Add(1)
		go func() {
			defer running.Done()
			defer cancelWorker()
			_, err := network.RunWorker(workerCtx, home, "fixture", launch, func(id string) error { ready <- id; return nil })
			exited <- err
		}()
		select {
		case id := <-ready:
			return id, nil
		case err := <-exited:
			return "", err
		case <-ctx.Done():
			cancelWorker()
			<-exited
			return "", ctx.Err()
		}
	}
	return gateway.ServeGateway(ctx, gateway.GatewayOptions{Home: home, Address: "127.0.0.1:0", Version: "fixture", ReapInterval: interval, StatePollInterval: poll, CrewPollInterval: crewPoll, Start: start, Install: projectParityInstall(home), Packages: githubStartProjectContents, SaveProject: saveGitHubStartPluginLogins})
}

func TestRustGatewayLifecycleGoParity(t *testing.T) {
	if home := os.Getenv(lifecycleGoFixture); home != "" {
		if err := runLifecycleGoFixture(t.Context(), home); err != nil {
			t.Fatal(err)
		}
		return
	}
	if runtime.GOOS == "windows" {
		t.Skip("this fixture uses POSIX signals; TestRustFreshBootstrapGoParity covers Windows startup and shutdown")
	}
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_DB to the real DB dylib")
	}
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	root := t.TempDir()
	detachedGateway(t, root)
	binary := installBrowserParity(t, root, host, library)
	const nodeID = "fixture-stable-node"
	goHome, rustHome := gatewayParityHomes(t, root, nodeID)

	goCommand := func(ctx context.Context, home string) *exec.Cmd {
		command := exec.CommandContext(ctx, os.Args[0], "-test.run=^TestRustGatewayLifecycleGoParity$")
		command.Env = append(os.Environ(), lifecycleGoFixture+"="+home)
		return command
	}
	goGateway := goCommand(t.Context(), goHome)
	goGateway.Stderr = os.Stderr
	if err := goGateway.Start(); err != nil {
		t.Fatal(err)
	}
	goDone := make(chan error, 1)
	go func() { goDone <- goGateway.Wait(); close(goDone) }()
	t.Cleanup(func() { _ = goGateway.Process.Kill(); <-goDone })
	if err := gateway.WaitForGateway(t.Context(), goHome); err != nil {
		t.Fatal(err)
	}
	goRecord, err := network.LoadNode(goHome)
	if err != nil {
		t.Fatal(err)
	}

	run := func(home string, arguments ...string) ([]byte, error) {
		t.Helper()
		ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
		defer cancel()
		command := exec.CommandContext(ctx, binary, arguments...)
		command.Env = append(os.Environ(), "AGENTPACK_HOME="+home, "HOME="+root)
		return command.CombinedOutput()
	}
	if out, err := run(goHome, "gateway", "serve", "--listen", "127.0.0.1:0"); err == nil || !strings.Contains(string(out), "gateway already running") {
		t.Fatalf("Rust did not respect Go's gateway lock: %v %s", err, out)
	}
	if record, err := network.LoadNode(goHome); err != nil || record != goRecord {
		t.Fatalf("a rejected startup replaced Go's gateway record: %v", err)
	}
	if out, err := run(rustHome, "gateway", "serve", "--listen", "0.0.0.0:0"); err == nil || !strings.Contains(string(out), "requires 127.0.0.1") {
		t.Fatalf("Rust accepted a non-loopback listener: %v %s", err, out)
	}
	rustRecord, _, rustDone := startManagedRust(t, binary, rustHome)
	goLock := flock.New(filepath.Join(rustHome, "network", "gateway.lock"))
	if acquired, err := goLock.TryLock(); acquired || err != nil {
		_ = goLock.Unlock()
		t.Fatalf("Go could acquire Rust's gateway lock: %t %v", acquired, err)
	}
	client := &http.Client{Timeout: 4 * time.Second, Transport: &http.Transport{}}
	t.Cleanup(client.CloseIdleConnections)
	var observations []map[string]any
	var memberBound bool
	call := func(record network.NodeRecord, method, path, cookie string, bearer, origin bool, headers map[string]string) (int, string, string) {
		t.Helper()
		base := "http://" + record.Address
		request, err := http.NewRequestWithContext(t.Context(), method, base+path, nil)
		if err != nil {
			t.Fatal(err)
		}
		if cookie != "" {
			request.AddCookie(&http.Cookie{Name: "agentpack_session", Value: cookie})
		}
		if bearer {
			request.Header.Set("Authorization", "Bearer "+record.Secret)
		}
		if origin {
			request.Header.Set("Origin", base)
		}
		for key, value := range headers {
			if key == "Host" {
				request.Host = value
			} else {
				request.Header.Set(key, value)
			}
		}
		response, err := client.Do(request)
		if err != nil {
			t.Fatal(err)
		}
		defer response.Body.Close()
		body, err := io.ReadAll(response.Body)
		if err != nil {
			t.Fatal(err)
		}
		if record == goRecord && goParityFixtureDir(t) != "" {
			observed := any(string(body))
			if path == "/api/identity" && response.StatusCode == http.StatusOK {
				var identity map[string]any
				if err := json.Unmarshal(body, &identity); err != nil {
					t.Fatal(err)
				}
				node := identity["node"].(map[string]any)
				node["name"], node["os"], node["version"] = "$HOSTNAME", "$OS", "$VERSION"
				observed = identity
			}
			observations = append(observations, map[string]any{
				"method": method, "path": path, "cookie": cookie, "bearer": bearer, "origin": origin,
				"conditional": headers["If-None-Match"] != "", "member_bound": memberBound,
				"status": response.StatusCode, "body": observed, "has_etag": response.Header.Get("ETag") != "",
			})
		}
		return response.StatusCode, string(body), response.Header.Get("ETag")
	}

	const identity = "/api/identity"
	const stop = "/api/node/stop"
	for _, record := range []network.NodeRecord{goRecord, rustRecord} {
		if status, body, _ := call(record, "GET", identity, "", false, false, nil); status != 401 || body != "login required\n" {
			t.Fatalf("anonymous identity: %d %q", status, body)
		}
		if status, body, _ := call(record, "POST", stop, "member", false, true, nil); status != 403 || body != "only the owner can change this\n" {
			t.Fatalf("member stop: %d %q", status, body)
		}
		if status, body, _ := call(record, "POST", stop, "", true, true, nil); status != 401 || body != "login required\n" {
			t.Fatalf("origin request elevated to CLI: %d %q", status, body)
		}
		for _, cookie := range []string{"owner", ""} {
			status, body, tag := call(record, "GET", identity, cookie, cookie == "", false, nil)
			var value struct {
				Auth          string
				TailscaleUser string `json:"tailscale_user"`
				Node          struct {
					ID, Name, OS, Version string
					Main                  bool
					Schema                int `json:"schema_version"`
				}
			}
			email := ""
			if cookie != "" {
				email = cookie + "@example.com"
			}
			if err := json.Unmarshal([]byte(body), &value); err != nil || status != 200 || tag == "" || value.Auth != email || value.TailscaleUser != "" || value.Node.ID != nodeID || !value.Node.Main || value.Node.Name != session.LocalHostname() || value.Node.OS != runtime.GOOS || value.Node.Schema != state.ReplicationVersion || value.Node.Version == "" {
				t.Fatalf("identity did not match persisted node and caller: %d %s (%v)", status, body, err)
			}
			if status, body, _ := call(record, "GET", identity, cookie, cookie == "", false, map[string]string{"If-None-Match": tag}); status != 304 || body != "" {
				t.Fatalf("conditional identity: %d %q", status, body)
			}
		}
	}
	for _, headers := range []map[string]string{{"Host": "evil.example"}, {"X-Forwarded-Host": "proxy.example"}} {
		if status, body, _ := call(rustRecord, "POST", stop, "", true, false, headers); status != 403 || body != "unrecognized gateway host\n" {
			t.Fatalf("Rust accepted nonlocal lifecycle provenance: %d %q", status, body)
		}
	}
	for home, record := range map[string]network.NodeRecord{goHome: goRecord, rustHome: rustRecord} {
		store, err := state.Open(home)
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { _ = store.Close() })
		if _, err := store.DB.Exec("UPDATE local_node SET account_email='member@example.com' WHERE id=1"); err != nil {
			t.Fatal(err)
		}
		memberBound = true
		if status, body, _ := call(record, "POST", stop, "", true, false, nil); status != 403 || body != "only the owner can change this\n" {
			t.Fatalf("bearer bound to a member could stop the gateway: %d %q", status, body)
		}
		memberBound = false
		if _, err := store.DB.Exec("UPDATE local_node SET account_email='' WHERE id=1"); err != nil {
			t.Fatal(err)
		}
		if err := store.Close(); err != nil {
			t.Fatal(err)
		}
	}
	if out, err := run(goHome, "gateway", "stop"); err != nil || string(out) != "{\"stopping\":true}\n" {
		t.Fatalf("Rust CLI could not stop Go gateway: %v %s", err, out)
	}
	if err := <-goDone; err != nil {
		t.Fatal(err)
	}
	if goParityFixtureDir(t) != "" {
		marker, err := os.ReadFile(filepath.Join(goHome, "network", "disabled"))
		if err != nil {
			t.Fatal(err)
		}
		recordGoParity(t, "identity.json", observations)
		recordGoParity(t, "disabled.json", []string{string(marker)})
	}
	wait := func(done <-chan error) {
		t.Helper()
		select {
		case err := <-done:
			if err != nil {
				t.Fatal(err)
			}
		case <-time.After(5 * time.Second):
			t.Fatal("managed gateway did not exit")
		}
		if _, err := network.LoadNode(rustHome); !os.IsNotExist(err) {
			t.Fatalf("gateway record survived shutdown: %v", err)
		}
	}
	if status, body, _ := call(rustRecord, "POST", stop, "owner", false, true, nil); status != 200 || body != "{\"stopping\":true}\n" {
		t.Fatalf("owner browser stop: %d %q", status, body)
	}
	wait(rustDone)
	marker := filepath.Join(rustHome, "network", "disabled")
	if contents, err := os.ReadFile(marker); err != nil || string(contents) != "Run agentpack gateway start to enable sharing.\n" {
		t.Fatalf("gateway did not persist the Go disabled marker: %v %q", err, contents)
	}
	staleRecord, err := json.Marshal(rustRecord)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(rustHome, "network", "node.json"), staleRecord, 0600); err != nil {
		t.Fatal(err)
	}
	if out, err := run(rustHome, "gateway", "stop"); err == nil || !strings.Contains(string(out), "gateway is stopped") {
		t.Fatalf("Rust treated a stale gateway record as a running gateway: %v %s", err, out)
	}
	second, _, done := startManagedRust(t, binary, rustHome)
	if rustRecord.Secret == second.Secret {
		t.Fatal("restarted gateway reused its bearer token")
	}
	if status, body, _ := call(second, "GET", identity, "", true, false, nil); status != 200 || !strings.Contains(body, `"id":"fixture-stable-node"`) {
		t.Fatalf("node identity changed across restart: %d %q", status, body)
	}
	if status, _, _ := call(second, "GET", identity, "", false, false, map[string]string{"Authorization": "Bearer " + rustRecord.Secret}); status != 401 {
		t.Fatalf("stale token authenticated after restart: %d", status)
	}
	if err := gateway.StopGateway(t.Context(), rustHome); err != nil {
		t.Fatalf("Go CLI could not stop Rust gateway: %v", err)
	}
	wait(done)
	if err := os.Remove(marker); err != nil {
		t.Fatal(err)
	}
	_, process, done := startManagedRust(t, binary, rustHome)
	if err := process.Signal(syscall.SIGTERM); err != nil {
		t.Fatal(err)
	}
	wait(done)
	if _, err := os.Stat(marker); !os.IsNotExist(err) {
		t.Fatalf("process termination instead of a stop request wrote the disabled marker: %v", err)
	}
}

func gatewayParityHomes(t *testing.T, root, nodeID string) (string, string) {
	t.Helper()
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	seedLifecycleState(t, goHome, nodeID)
	if err := os.Mkdir(rustHome, 0700); err != nil {
		t.Fatal(err)
	}
	copyParityFile(t, filepath.Join(goHome, "state.db"), filepath.Join(rustHome, "state.db"), 0600)
	return goHome, rustHome
}

func seedLifecycleState(t *testing.T, home, nodeID string) {
	t.Helper()
	if err := os.MkdirAll(home, 0700); err != nil {
		t.Fatal(err)
	}
	store := statetest.Open(t, home)
	if err := store.BindNode(t.Context(), nodeID); err != nil {
		t.Fatal(err)
	}
	if _, err := store.DB.Exec("INSERT INTO mesh_settings(key,value) VALUES('main_node',?)", nodeID); err != nil {
		t.Fatal(err)
	}
	now := time.Now()
	for _, token := range []string{"owner", "member"} {
		email := token + "@example.com"
		if _, err := store.DB.Exec("INSERT INTO users(email,role,incarnation) VALUES(?,?,?)", email, token, token+"-fixture"); err != nil {
			t.Fatal(err)
		}
		hash := sha256.Sum256([]byte(token))
		if _, err := store.DB.Exec("INSERT INTO auth_sessions(token_hash,email,created_at,expires_at) VALUES(?,?,?,?)", hash[:], email, now.UnixMilli(), now.Add(30*24*time.Hour).UnixMilli()); err != nil {
			t.Fatal(err)
		}
	}
	if err := store.Close(); err != nil {
		t.Fatal(err)
	}
}

func startManagedRust(t *testing.T, binary, home string) (network.NodeRecord, *os.Process, <-chan error) {
	t.Helper()
	command := exec.CommandContext(t.Context(), binary, "gateway", "serve", "--listen", "127.0.0.1:0")
	command.Env = append(os.Environ(), "AGENTPACK_HOME="+home)
	command.Stderr = os.Stderr
	stdout, err := command.StdoutPipe()
	if err != nil {
		t.Fatal(err)
	}
	if err := command.Start(); err != nil {
		t.Fatal(err)
	}
	ready, err := bufio.NewReader(stdout).ReadString('\n')
	if err != nil {
		_ = command.Process.Kill()
		_ = command.Wait()
		t.Fatal(err)
	}
	done := make(chan error, 1)
	go func() { done <- command.Wait(); close(done) }()
	t.Cleanup(func() { _ = command.Process.Kill(); <-done })
	record, err := network.LoadNode(home)
	if err != nil || strings.TrimSpace(ready) != "http://"+record.Address || strings.Contains(ready, record.Secret) {
		t.Fatalf("invalid managed gateway announcement: %v", err)
	}
	info, err := os.Stat(filepath.Join(home, "network", "node.json"))
	if err != nil || info.Mode().Perm() != 0600 {
		t.Fatalf("gateway record is not private: %v", err)
	}
	return record, command.Process, done
}

// Exercise detached gateways even on a desktop with a running user service manager.
func detachedGateway(t *testing.T, root string) {
	t.Helper()
	t.Setenv("XDG_CONFIG_HOME", filepath.Join(root, "config"))
	for _, name := range []string{"launchctl", "systemctl"} {
		if err := os.WriteFile(filepath.Join(root, name), []byte("#!/bin/sh\nexit 1\n"), 0700); err != nil {
			t.Fatal(err)
		}
	}
	t.Setenv("PATH", root+string(os.PathListSeparator)+os.Getenv("PATH"))
}
