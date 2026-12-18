package integration

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/cli"
	"github.com/olegpustovit/agentpack/internal/gateway"
	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/network"
)

const serviceGoFixture = "AGENTPACK_TEST_RUST_SERVICE_GO"

func TestRustGatewayServiceGoParity(t *testing.T) {
	if os.Getenv(serviceGoFixture) == "1" {
		home := os.Getenv("AGENTPACK_HOME")
		mesh.Tailscale.Socket, mesh.Tailscale.UseSocketOnly = filepath.Join(home, "offline.sock"), true
		runner := cli.Runner{Stdin: os.Stdin, Stdout: io.Discard, Stderr: os.Stderr}
		if code, err := runner.Execute(t.Context(), []string{"service", "run"}); code != 0 || err != nil {
			t.Fatalf("Go service failed: %d %v", code, err)
		}
		return
	}
	if runtime.GOOS == "windows" {
		t.Skip("managed Windows gateway needs a private-home DACL")
	}
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_DB to the real DB dylib")
	}
	root := t.TempDir()
	binary := installBrowserParity(t, root, host, library)
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	t.Setenv("AGENTPACK_VAULT_PROVISION_FILE", "")
	t.Setenv("AGENTPACK_STAGE_VAULT_READINESS", "")

	// A healthy endpoint that redirects must never be treated as a web view origin.
	redirect := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/healthz" {
			http.Redirect(w, r, "/ready", http.StatusFound)
			return
		}
		w.WriteHeader(http.StatusOK)
	}))
	defer redirect.Close()
	check := func(t *testing.T, client string, wantCode int, wantStdout string, args ...string) {
		t.Helper()
		ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
		defer cancel()
		var stdout, stderr bytes.Buffer
		var code int
		var err error
		if client == "go" {
			runner := cli.Runner{Stdin: strings.NewReader(""), Stdout: &stdout, Stderr: &stderr}
			code, err = runner.Execute(ctx, args)
		} else {
			command := exec.CommandContext(ctx, binary, args...)
			command.Stdout, command.Stderr = &stdout, &stderr
			err = command.Run()
			var exit *exec.ExitError
			if errors.As(err, &exit) {
				code = exit.ExitCode()
			}
		}
		if code != wantCode || stdout.String() != wantStdout || (err == nil) != (code == 0) {
			t.Fatalf("%s %v: exit %d, stdout %q, err %v, stderr %q; want %d and %q", client, args, code, stdout.String(), err, stderr.String(), wantCode, wantStdout)
		}
	}
	for _, name := range []string{"go", "rust"} {
		t.Run(name, func(t *testing.T) {
			home := filepath.Join(root, name)
			t.Setenv("AGENTPACK_HOME", home)
			var observations []map[string]any
			run := func(wantCode int, wantStdout string, args ...string) {
				t.Helper()
				check(t, name, wantCode, wantStdout, args...)
				if name == "go" {
					observations = append(observations, map[string]any{"args": args, "exit_code": wantCode, "stdout": wantStdout})
				}
			}
			run(1, "", "gateway", "desktop-url")
			if _, err := os.Stat(home); !os.IsNotExist(err) {
				t.Fatalf("desktop discovery touched an absent home: %v", err)
			}
			if err := gateway.SetGatewayEnabled(home, false); err != nil {
				t.Fatal(err)
			}
			run(3, "", "gateway", "desktop-url")
			run(0, "", "service", "run")
			for _, path := range []string{"state.db", "network/gateway.lock", "network/node.json"} {
				if _, err := os.Stat(filepath.Join(home, path)); !os.IsNotExist(err) {
					t.Fatalf("disabled service touched %s: %v", path, err)
				}
			}
			run(0, "", "gateway", "desktop-enable")
			run(0, "", "gateway", "desktop-enable")
			run(1, "", "gateway", "desktop-url")

			for _, address := range []string{"127.0.0.1:0", "127.0.0.1:http", "192.0.2.1:7420", strings.TrimPrefix(redirect.URL, "http://")} {
				record, err := json.Marshal(network.NodeRecord{Address: address, Secret: strings.Repeat("a", 64)})
				if err != nil {
					t.Fatal(err)
				}
				if err := os.WriteFile(filepath.Join(home, "network", "node.json"), record, 0600); err != nil {
					t.Fatal(err)
				}
				run(1, "", "gateway", "desktop-url")
			}
			if err := os.Remove(filepath.Join(home, "network", "node.json")); err != nil {
				t.Fatal(err)
			}
			seedLifecycleState(t, home, "fixture-service-"+name)
			command := exec.CommandContext(t.Context(), binary, "service", "run")
			if name == "go" {
				command = exec.CommandContext(t.Context(), os.Args[0], "-test.run=^TestRustGatewayServiceGoParity$")
				command.Env = append(os.Environ(), serviceGoFixture+"=1")
			}
			var output bytes.Buffer
			if name == "rust" {
				command.Stdout = &output
			}
			command.Stderr = os.Stderr
			if err := command.Start(); err != nil {
				t.Fatal(err)
			}
			done := make(chan error, 1)
			go func() { done <- command.Wait(); close(done) }()
			t.Cleanup(func() { _ = command.Process.Kill(); <-done })
			if err := gateway.WaitForGateway(t.Context(), home); err != nil {
				t.Fatal(err)
			}
			address, err := gateway.GatewayURL(home)
			if err != nil {
				t.Fatal(err)
			}
			for _, client := range []string{"go", "rust"} {
				check(t, client, 0, address+"\n", "gateway", "desktop-url")
			}
			if name == "go" {
				observations = append(observations, map[string]any{"args": []string{"gateway", "desktop-url"}, "exit_code": 0, "stdout": "$ORIGIN\n"})
			}
			checkOther := exec.CommandContext(t.Context(), binary, "gateway", "desktop-url")
			checkOther.Env = append(os.Environ(), "AGENTPACK_HOME="+filepath.Join(root, "another-home"))
			var exit *exec.ExitError
			if stdout, err := checkOther.Output(); len(stdout) != 0 || !errors.As(err, &exit) || exit.ExitCode() != 1 {
				t.Fatalf("discovery selected a gateway from another home: %q %v", stdout, err)
			}
			if err := gateway.StopGateway(t.Context(), home); err != nil {
				t.Fatal(err)
			}
			select {
			case err := <-done:
				if err != nil || output.Len() != 0 {
					t.Fatalf("supervised process returned error %v and stdout %q", err, output.String())
				}
			case <-time.After(5 * time.Second):
				t.Fatal("supervised gateway did not exit after stop")
			}
			run(3, "", "gateway", "desktop-url")
			run(0, "", "service", "run")
			run(0, "", "gateway", "desktop-enable")
			run(1, "", "gateway", "desktop-url")
			if name == "go" {
				recordGoParity(t, "commands.json", observations)
			}
		})
	}
}
