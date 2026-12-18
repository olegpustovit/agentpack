package integration

import (
	"bufio"
	"bytes"
	"crypto/tls"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/cli"
	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
)

func TestRustMeshCommandsGoParity(t *testing.T) {
	host := rustHost(t)
	db := os.Getenv("AGENTPACK_RUST_DB")
	if db == "" {
		t.Skip("requires AGENTPACK_RUST_DB")
	}
	root := t.TempDir()
	assertHomes := isolateParityHomes(t, root)
	binary := installBrowserParity(t, root, host, db)
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("TS_SOCKET", filepath.Join(root, "absent"))
	socket, only := mesh.Tailscale.Socket, mesh.Tailscale.UseSocketOnly
	mesh.Tailscale.Socket, mesh.Tailscale.UseSocketOnly = os.Getenv("TS_SOCKET"), true
	t.Cleanup(func() { mesh.Tailscale.Socket, mesh.Tailscale.UseSocketOnly = socket, only })
	setParityAgentpackHome(t, root, "rust")
	assertHomes(t)
	rustHome := os.Getenv("AGENTPACK_HOME")
	setParityAgentpackHome(t, root, "go")
	assertHomes(t)
	var observations []goParityCommand
	compare := func(code int, input string, args ...string) {
		t.Helper()
		argv := append([]string{"gateway"}, args...)
		var goOut, goDiagnostic, rustOut, rustDiagnostic bytes.Buffer
		cmd := exec.CommandContext(t.Context(), binary, argv...)
		cmd.Env = append(os.Environ(), "AGENTPACK_HOME="+rustHome)
		cmd.Stdin, cmd.Stdout, cmd.Stderr = strings.NewReader(input), &rustOut, &rustDiagnostic
		if err := cmd.Start(); err != nil {
			t.Fatal(err)
		}
		runner := cli.Runner{Stdin: strings.NewReader(input), Stdout: &goOut, Stderr: &goDiagnostic}
		a, _ := runner.Execute(t.Context(), argv)
		if err := cmd.Wait(); err != nil && cmd.ProcessState == nil {
			t.Fatal(err)
		}
		b, x, y := cmd.ProcessState.ExitCode(), goOut.String(), rustOut.String()
		usage := len(args) == 1 && args[0] == "sharing"
		if usage {
			// Fang pads the help text to the terminal width.
			x, y = strings.Join(strings.Fields(x), " "), strings.Join(strings.Fields(y), " ")
		}
		observations = append(observations, goParityCommand{Args: argv, ExitCode: a, Stdout: x, Stdin: input, FoldWhitespace: usage})
		if a != code || a != b || x != y {
			t.Fatalf("%v Go %d %q Rust %d %q", args, a, x, b, y)
		}
	}
	compare(0, "", "sharing")
	compare(0, "", "sharing", "status")
	compare(0, "", "sharing", "off")
	compare(0, "", "sharing", "allow", "tag:build")
	compare(0, "", "sharing", "allow", "tag:build")
	compare(0, "", "sharing", "status")
	compare(0, "", "sharing", "revoke", "tag:build")
	compare(1, "", "sharing", "allow", "bad id")
	compare(1, "", "sharing", "on")
	compare(0, "", "sharing", "status")
	compare(2, "", "join", "..")
	compare(2, "", "sharing", "allow")
	compare(1, "no\n", "join", "peer-a")
	compare(0, "trust\n", "join", "peer-a")
	compare(1, "trust\n", "join", "peer-b")
	recordGoParity(t, "commands.json", observations)
}

func TestRustMeshSettingsGoParity(t *testing.T) {
	host := rustHost(t)
	db := os.Getenv("AGENTPACK_RUST_DB")
	if db == "" {
		t.Skip("requires AGENTPACK_RUST_DB")
	}
	root := t.TempDir()
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("TS_SOCKET", filepath.Join(root, "absent"))
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	for _, key := range []string{"CLAUDE_CODE_PATH", "CURSOR_AGENT_PATH", "CODEX_PATH", "OPENCODE_PATH", "GROK_PATH", "AGY_PATH", "OMP_PATH"} {
		t.Setenv(key, filepath.Join(root, "missing"))
	}
	for _, home := range []string{goHome, rustHome} {
		seedLifecycleState(t, home, "fixture-node")
	}
	// The private test CA and CONNECT proxy keep even the successful TLS self-probe on loopback.
	cert, roots, caFile := rustProxyCertificate(t)
	var destination atomic.Value
	var echo atomic.Bool
	client := &http.Client{Transport: &http.Transport{}, Timeout: 2 * time.Second}
	t.Cleanup(client.CloseIdleConnections)
	proxy := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method != "CONNECT" || r.Host != "github.com:443" {
			http.Error(w, "unexpected target", 400)
			return
		}
		conn, rw, err := http.NewResponseController(w).Hijack()
		if err != nil {
			t.Error(err)
			return
		}
		defer conn.Close()
		conn.SetDeadline(time.Now().Add(2 * time.Second))
		rw.WriteString("HTTP/1.1 200 Connection Established\r\n\r\n")
		rw.Flush()
		secure := tls.Server(conn, &tls.Config{Certificates: []tls.Certificate{cert}})
		req, err := http.ReadRequest(bufio.NewReader(secure))
		if err != nil {
			t.Error(err)
			return
		}
		defer req.Body.Close()
		if echo.Load() {
			fmt.Fprintf(secure, "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nX-Agentpack-Probe: %s\r\n\r\n", req.Header.Get("X-Agentpack-Probe"))
			return
		}
		target, _ := url.Parse(destination.Load().(string))
		req.RequestURI = ""
		req.URL.Host = target.Host
		req.URL.Scheme = "http"
		req.Header.Set("X-Forwarded-Host", req.Host)
		req.Header.Set("X-Forwarded-Proto", "https")
		req.Host = target.Host
		res, err := client.Do(req)
		if err != nil {
			t.Error(err)
			return
		}
		defer res.Body.Close()
		res.Close = true
		if err := res.Write(secure); err != nil {
			t.Error(err)
		}
	}))
	t.Cleanup(proxy.Close)
	t.Setenv("SSL_CERT_FILE", caFile)
	for _, key := range []string{"HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"} {
		t.Setenv(key, proxy.URL)
	}
	t.Setenv("NO_PROXY", "localhost,127.0.0.1")
	t.Setenv("no_proxy", "localhost,127.0.0.1")
	proxyURL, _ := url.Parse(proxy.URL)
	prev := http.DefaultTransport
	transport := &http.Transport{TLSClientConfig: &tls.Config{RootCAs: roots}, Proxy: func(r *http.Request) (*url.URL, error) {
		if r.URL.Scheme == "https" {
			return proxyURL, nil
		}
		return nil, nil
	}}
	http.DefaultTransport = transport
	t.Cleanup(func() { http.DefaultTransport = prev; transport.CloseIdleConnections() })
	goURL, rustURL := startBrowserParity(t, root, goHome, rustHome, host, db)
	call := func(base, path, body, cookie string, public bool, code int) []any {
		t.Helper()
		destination.Store(base)
		method := "GET"
		if body != "" {
			method = "POST"
		}
		req, err := http.NewRequestWithContext(t.Context(), method, base+path, strings.NewReader(body))
		if err != nil {
			t.Fatal(err)
		}
		req.Header.Set("Origin", base)
		if public {
			req.Header.Set("X-Forwarded-Proto", "https")
			req.Header.Set("X-Forwarded-Host", "github.com")
			req.Header.Set("Origin", "https://github.com")
		}
		req.Header.Set("Cookie", cookie)
		res, err := client.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		defer res.Body.Close()
		data, err := io.ReadAll(res.Body)
		if err != nil || res.StatusCode != code {
			t.Fatalf("%s %s got %d %s %v", base, path, res.StatusCode, data, err)
		}
		if code != 200 {
			return nil
		}
		var lines []any
		dec := json.NewDecoder(bytes.NewReader(data))
		for dec.More() {
			var item any
			if err := dec.Decode(&item); err != nil {
				t.Fatal(err)
			}
			if path == "/api/machine" {
				for _, k := range []string{"disk_free", "version"} {
					delete(item.(map[string]any), k)
				}
			}
			lines = append(lines, item)
		}
		return lines
	}
	var observations []map[string]any
	compare := func(path, body, cookie string, public bool, code int) []any {
		t.Helper()
		a := call(goURL, path, body, cookie, public, code)
		b := call(rustURL, path, body, cookie, public, code)
		if !reflect.DeepEqual(a, b) {
			t.Fatalf("%s Go %v Rust %v", path, a, b)
		}
		if goParityFixtureDir(t) != "" {
			hostname, _ := os.Hostname()
			if path == "/api/machine" {
				machine := a[0].(map[string]any)
				for _, key := range []string{"cores", "memory", "disk_total"} {
					delete(machine, key)
				}
			}
			data, err := json.Marshal(a)
			if err != nil {
				t.Fatal(err)
			}
			if hostname != "" {
				data = []byte(strings.ReplaceAll(string(data), hostname, "$HOSTNAME"))
			}
			observations = append(observations, map[string]any{
				"path": path, "input": body, "cookie": cookie, "public": public, "echo": echo.Load(), "status": code, "response": json.RawMessage(data),
			})
		}
		return a
	}
	const owner = "agentpack_session=owner"
	const member = "agentpack_session=member"
	const endpoint = "/api/settings/public"
	compare("/api/settings", "", owner, false, 200)
	compare("/api/machine", "", owner, false, 200)
	compare("/api/nodes", "", owner, false, 200)
	compare("/api/topology", "", owner, false, 500)
	compare("/api/settings/sharing", `{"enabled":false}`, member, false, 403)
	compare("/api/settings/sharing", `{"enabled":false}`, owner, false, 200)
	compare("/api/settings/sharing", `{"enabled":true}`, owner, false, 500)
	compare("/", "", "", true, 403)
	compare("/api/settings", "", member, false, 200)
	compare(endpoint, `{"enabled":true,"origin":"https://127.0.0.1"}`, owner, false, 400)
	const enable = `{"enabled":true,"origin":"https://github.com"}`
	compare(endpoint, enable, member, false, 403)
	echo.Store(true)
	failed := compare(endpoint, enable, owner, false, 200)
	if failed[0].(map[string]any)["ok"] != false {
		t.Fatal("accepted echoed nonce")
	}
	echo.Store(false)
	compare(endpoint, `{"check_only":true,"origin":"https://github.com"}`, owner, false, 200)
	compare(endpoint, enable, owner, false, 200)
	compare("/api/settings", "", owner, true, 401)
	compare("/api/settings", "", "__Host-agentpack_session=owner", true, 200)
	compare("/api/status", "", "__Host-agentpack_session=owner", true, 200)
	compare(endpoint, `{"enabled":false}`, owner, false, 200)
	recordGoParity(t, "settings.json", observations)
}
