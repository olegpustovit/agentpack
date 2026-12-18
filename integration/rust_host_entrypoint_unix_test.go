//go:build linux || darwin

package integration

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strconv"
	"strings"
	"syscall"
	"testing"
	"time"

	"github.com/creack/pty"
	"github.com/olegpustovit/agentpack/internal/gateway"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/state"
	"golang.org/x/crypto/bcrypt"
)

func TestRustGatewayEntrypointGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_DB to the real DB dylib")
	}
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_TEST_ALLOW_DETACHED_GATEWAY", "1")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	t.Setenv("AGENTPACK_VAULT_PROVISION_FILE", "")
	t.Setenv("AGENTPACK_STAGE_VAULT_READINESS", "")
	t.Setenv("SHELL", "/bin/sh")
	root := t.TempDir()
	assertHomes := isolateParityHomes(t, root)
	assertHomes(t)
	binary := installBrowserParity(t, root, host, library)
	goBinary := filepath.Join(root, "agentpack-go")
	copyParityFile(t, CompiledGoCLI(t), goBinary, 0700)
	browser := "xdg-open"
	if runtime.GOOS == "darwin" {
		browser = "open"
	}
	const opener = `#!/bin/sh
printf '%s|%s\n' "$1" "${ENTRYPOINT_FIXTURE_SECRET:+inherited}" > "$ENTRYPOINT_BROWSER"
printf '%s\n' done > "$ENTRYPOINT_BROWSER_READY"
`
	for name, script := range map[string]string{
		"systemctl": "#!/bin/sh\nexit 1\n",
		"launchctl": "#!/bin/sh\nexit 1\n",
		browser:     opener,
	} {
		if err := os.WriteFile(filepath.Join(root, name), []byte(script), 0700); err != nil {
			t.Fatal(err)
		}
	}
	t.Setenv("PATH", root+string(os.PathListSeparator)+os.Getenv("PATH"))
	t.Setenv("AGENTPACK_SESSION", "")
	for _, impl := range []struct{ name, executable string }{{"go", goBinary}, {"rust", binary}} {
		t.Run(impl.name, func(t *testing.T) {
			t.Parallel()
			home := filepath.Join(root, impl.name)
			browserLog := filepath.Join(root, "browser-"+impl.name)
			ready := browserLog + ".ready"
			if err := syscall.Mkfifo(ready, 0600); err != nil {
				t.Fatal(err)
			}
			env := os.Environ()
			session := ""
			environment := func() []string {
				return mergeEnv(env, map[string]string{
					"AGENTPACK_HOME": home, "AGENTPACK_SESSION": session,
					"ENTRYPOINT_BROWSER": browserLog, "ENTRYPOINT_BROWSER_READY": ready,
					"ENTRYPOINT_FIXTURE_SECRET": "synthetic-only", "AGENTPACK_SHARED_ENV": "ENTRYPOINT_FIXTURE_SECRET",
				}, nil)
			}
			run := func(args ...string) ([]byte, error) {
				ctx, cancel := context.WithTimeout(t.Context(), 15*time.Second)
				defer cancel()
				cmd := exec.CommandContext(ctx, impl.executable, args...)
				cmd.Env = environment()
				return cmd.CombinedOutput()
			}
			observed := map[string]string{"opener": opener}
			if out, err := run(); err != nil || !strings.Contains(strings.ToLower(string(out)), "usage") {
				t.Fatalf("bare command without a terminal: %v %s", err, out)
			}
			if _, err := os.Stat(home); !os.IsNotExist(err) {
				t.Fatalf("bare command without a terminal touched its home: %v", err)
			}
			status := exec.CommandContext(t.Context(), impl.executable, "gateway", "status")
			status.Env = environment()
			if out, err := status.Output(); err == nil || status.ProcessState == nil || status.ProcessState.ExitCode() != 1 || string(out) != "{\"running\":false}\n" {
				t.Fatalf("missing gateway status: %v %q", err, out)
			} else {
				observed["missing"] = string(out)
			}
			version, err := run("--version")
			if err != nil || !strings.HasPrefix(string(version), "agentpack ") || len(strings.Fields(string(version))) != 2 {
				t.Fatalf("product version: %v %s", err, version)
			}
			if out, err := run("-V"); err != nil || string(out) != string(version) {
				t.Fatalf("short version flag: %v %s", err, out)
			}
			store, err := state.Open(home)
			if err != nil {
				t.Fatal(err)
			}
			if err := store.BindNode(t.Context(), "entrypoint-fixture-"+impl.name); err != nil {
				_ = store.Close()
				t.Fatal(err)
			}
			if err := store.Close(); err != nil {
				t.Fatal(err)
			}
			t.Cleanup(func() {
				defer reapEntrypointGateways(t, impl.executable)
				if _, err := network.LoadNode(home); err == nil {
					ctx, cancel := context.WithTimeout(context.Background(), 6*time.Second)
					defer cancel()
					if err := gateway.StopGateway(ctx, home); err != nil {
						t.Errorf("stop detached test process: %v", err)
					}
				}
			})

			// Rust additionally serializes concurrent detached launchers for the same home.
			type result struct {
				out []byte
				err error
			}
			count := 1
			if impl.name == "rust" {
				count = 2
			}
			results := make(chan result, count)
			for range count {
				go func() {
					out, err := run("gateway", "start")
					results <- result{out, err}
				}()
			}
			var starts []result
			for range count {
				starts = append(starts, <-results)
			}
			start := starts[0]
			if start.err != nil {
				log, _ := os.ReadFile(filepath.Join(home, "network", "gateway.log"))
				t.Fatalf("cold gateway start: %v %s (gateway log %s)", start.err, start.out, log)
			}
			record, err := network.LoadNode(home)
			if err != nil {
				t.Fatal(err)
			}
			origin := "http://" + record.Address
			claim := "UNCLAIMED: open " + origin + " now\n"
			observed["claim"] = strings.ReplaceAll(claim, origin, "$ORIGIN")
			for _, result := range starts {
				if result.err != nil || string(result.out) != claim {
					t.Fatalf("cold gateway start: %v %q, want %q", result.err, result.out, claim)
				}
			}
			if _, err := os.Stat(browserLog); !os.IsNotExist(err) {
				t.Fatalf("noninteractive gateway start opened the browser: %v", err)
			}
			if out, err := run("gateway", "status"); err != nil || string(out) != "[]\n\n"+claim {
				t.Fatalf("unclaimed gateway status: %v %q", err, out)
			} else {
				observed["unclaimed"] = strings.ReplaceAll(string(out), origin, "$ORIGIN")
			}
			body, err := gateway.NodeRequest(t.Context(), home, "GET", "/api/identity")
			var identity struct{ Node struct{ Version string } }
			if err != nil || json.Unmarshal(body, &identity) != nil || "agentpack "+identity.Node.Version+"\n" != string(version) {
				t.Fatalf("CLI and running gateway version disagree: %s (%v)", body, err)
			}
			onTerminal := func() string {
				t.Helper()
				ctx, cancel := context.WithTimeout(t.Context(), 15*time.Second)
				defer cancel()
				// The opener signals after writing the log, while the shell still owns the terminal.
				command := exec.CommandContext(ctx, "/bin/sh", "-c", `"$1"; code=$?; if [ "$code" -eq 0 ] && [ -z "$AGENTPACK_SESSION" ]; then read -r ready < "$ENTRYPOINT_BROWSER_READY"; fi; exit "$code"`, "sh", impl.executable)
				command.Env = environment()
				terminal, err := pty.Start(command)
				if err != nil {
					t.Fatal(err)
				}
				defer terminal.Close()
				out, readErr := io.ReadAll(terminal)
				err = command.Wait()
				if err != nil || (readErr != nil && !errors.Is(readErr, syscall.EIO)) {
					t.Fatalf("bare terminal command: %v %v %s", err, readErr, out)
				}
				return strings.ReplaceAll(string(out), "\r\n", "\n")
			}
			if out := onTerminal(); out != origin+"\n"+claim {
				t.Fatalf("bare terminal command: %q, wanted origin and claim", out)
			} else {
				observed["terminal"] = strings.ReplaceAll(out, origin, "$ORIGIN")
			}
			out, err := os.ReadFile(browserLog)
			first, _, complete := strings.Cut(strings.TrimSuffix(string(out), "\n"), "|")
			if err != nil || first != origin || !complete || !strings.HasSuffix(string(out), "\n") {
				t.Fatalf("browser received %q (%v), wanted %q", out, err, origin)
			}
			if impl.name == "rust" && strings.Contains(string(out), "inherited") {
				t.Fatal("browser inherited marked shared environment")
			}
			if got, err := network.LoadNode(home); err != nil || record != got {
				t.Fatalf("warm entrypoint replaced the live gateway: %v", err)
			}
			if err := os.Remove(browserLog); err != nil {
				t.Fatal(err)
			}
			session = "1"
			if out := onTerminal(); out != origin+"\n"+claim {
				t.Fatalf("terminal command inside a session: %q", out)
			}
			if _, err := os.Stat(browserLog); !os.IsNotExist(err) {
				t.Fatalf("entrypoint opened an extra browser from a session: %v", err)
			}
			if err := gateway.StopGateway(t.Context(), home); err != nil {
				t.Fatal(err)
			}
			if enabled, err := gateway.GatewayEnabled(home); err != nil || enabled {
				t.Fatalf("stop should disable startup: %t %v", enabled, err)
			}
			hash, err := bcrypt.GenerateFromPassword([]byte("synthetic entrypoint password"), bcrypt.MinCost)
			if err != nil {
				t.Fatal(err)
			}
			store, err = state.Open(home)
			if err != nil {
				t.Fatal(err)
			}
			_, err = store.DB.ExecContext(t.Context(), "INSERT INTO users(email,role,password_hash,incarnation) VALUES(?,?,?,?)", "entrypoint@example.com", "owner", string(hash), "entrypoint-fixture-owner")
			if err := errors.Join(err, store.Close()); err != nil {
				t.Fatal(err)
			}
			if out, err := run("gateway", "start"); err != nil || len(out) != 0 {
				t.Fatalf("re-enable the claimed gateway after stop: %v %q", err, out)
			}
			if enabled, err := gateway.GatewayEnabled(home); err != nil || !enabled {
				t.Fatalf("start did not enable the gateway: %t %v", enabled, err)
			}
			session = ""
			previous, err := network.LoadNode(home)
			if err != nil {
				t.Fatal(err)
			}
			if out, err := run("gateway", "restart"); err != nil || string(out) != "Gateway restart scheduled\n" {
				t.Fatalf("schedule gateway restart: %v %q", err, out)
			} else {
				observed["restart"] = string(out)
			}
			ctx, cancel := context.WithTimeout(t.Context(), 4*time.Second)
			defer cancel()
			for {
				if err := gateway.WaitForGateway(ctx, home); err != nil {
					t.Fatalf("gateway restart did not replace listener: %v", err)
				}
				if next, err := network.LoadNode(home); err == nil && next.Secret != previous.Secret {
					break
				}
			}
			if out, err := run("gateway", "status"); err != nil || string(out) != "[]\n\n" {
				t.Fatalf("claimed status after gateway restart: %v %q", err, out)
			} else {
				observed["claimed"] = string(out)
			}
			if impl.name == "go" {
				recordGoParity(t, "entrypoint.json", []any{observed})
			}
		})
	}
}

func reapEntrypointGateways(t *testing.T, executable string) {
	t.Helper()
	ctx, cancel := context.WithTimeout(context.Background(), 2*time.Second)
	defer cancel()
	for {
		out, err := exec.CommandContext(ctx, "/bin/ps", "-axww", "-o", "pid=,pgid=,stat=,command=").Output()
		if err != nil {
			t.Errorf("check detached gateway processes: %v", err)
			return
		}
		found := false
		for _, line := range strings.Split(string(out), "\n") {
			prefix, _, match := strings.Cut(line, executable+" gateway ")
			fields := strings.Fields(prefix)
			if !match || len(fields) != 3 || strings.HasPrefix(fields[2], "Z") {
				continue
			}
			pid, err := strconv.Atoi(fields[0])
			if err != nil || pid <= 1 || fields[0] != fields[1] {
				t.Errorf("invalid detached gateway process group: %s", prefix)
				continue
			}
			found = true
			if err := syscall.Kill(-pid, syscall.SIGKILL); err != nil && !errors.Is(err, syscall.ESRCH) {
				t.Errorf("stop detached gateway group %d: %v", pid, err)
			}
		}
		if !found {
			return
		}
		time.Sleep(10 * time.Millisecond)
	}
}
