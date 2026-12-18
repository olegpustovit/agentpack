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
	"os/user"
	"path/filepath"
	"strconv"
	"strings"
	"testing"
	"time"

	"github.com/gofrs/flock"
	"github.com/olegpustovit/agentpack/internal/cli"
	"github.com/olegpustovit/agentpack/internal/gateway"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestRustGatewayRegistrationGoParity(t *testing.T) {
	host := rustHost(t)
	const unitName = "agentpack-gateway.service"
	const managerScript = `#!/bin/sh
printf '%s\n' "$*" >> "$FAKE_SERVICE_CALLS" || exit 1
case "$*" in
    '--user show-environment'|'--user daemon-reload'|'--user enable agentpack-gateway.service') ;;
    'show -p MainPID --value '*) printf '%s\n' "$FAKE_SERVICE_PID" ;;
    '--user restart agentpack-gateway.service') /bin/cp "$FAKE_SERVICE_RECORD" "$AGENTPACK_HOME/network/node.json" ;;
    '--user disable --now agentpack-gateway.service') [ "$FAKE_SERVICE_FAIL_DISABLE" != 1 ] ;;
    *) exit 2 ;;
esac
`
	const loginScript = `#!/bin/sh
printf 'loginctl %s\n' "$*" >> "$FAKE_SERVICE_CALLS"
`
	owner, err := user.Current()
	if err != nil {
		t.Fatal(err)
	}
	base := t.TempDir()
	launcher := filepath.Join(base, "agent $% 雪", "ap-host")
	if err := os.Mkdir(filepath.Dir(launcher), 0700); err != nil {
		t.Fatal(err)
	}
	copyParityFile(t, host, launcher, 0700)
	managers := filepath.Join(base, "managers")
	if err := os.Mkdir(managers, 0700); err != nil {
		t.Fatal(err)
	}
	for name, script := range map[string]string{"systemctl": managerScript, "loginctl": loginScript} {
		if err := os.WriteFile(filepath.Join(managers, name), []byte(script), 0700); err != nil {
			t.Fatal(err)
		}
	}
	t.Setenv("PATH", managers+string(os.PathListSeparator)+os.Getenv("PATH"))
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	var goDefinition string
	for _, name := range []string{"go", "rust"} {
		t.Run(name, func(t *testing.T) {
			root := filepath.Join(base, name)
			home := filepath.Join(root, "home $% 雪'\"")
			config := filepath.Join(root, "config")
			unitPath := filepath.Join(config, "systemd", "user", unitName)
			nodePath := filepath.Join(home, "network", "node.json")
			disabled := filepath.Join(home, "network", "disabled")
			log := filepath.Join(root, "calls")
			t.Setenv("HOME", root)
			t.Setenv("XDG_CONFIG_HOME", config)
			t.Setenv("AGENTPACK_HOME", home)
			t.Setenv("FAKE_SERVICE_CALLS", log)
			t.Setenv("FAKE_SERVICE_PID", strconv.Itoa(os.Getpid()))
			t.Setenv("FAKE_SERVICE_FAIL_DISABLE", "")
			if err := gateway.SetGatewayEnabled(home, false); err != nil {
				t.Fatal(err)
			}
			const secret = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
			stopped := make(chan bool, 1)
			var observations []map[string]any
			var calls [][]string
			lock := flock.New(filepath.Join(home, "network", "gateway.lock"))
			t.Cleanup(func() { _ = lock.Close() })
			gatewayServer := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				switch r.Method + " " + r.URL.Path {
				case "GET /healthz":
					_, _ = io.WriteString(w, "{\"ok\":true}\n")
				case "GET /api/status":
					_, _ = io.WriteString(w, "{\"claimed\":false}\n")
				case "POST /api/node/stop":
					if r.Header.Get("Authorization") != "Bearer "+secret {
						http.Error(w, "invalid bearer", http.StatusUnauthorized)
						return
					}
					_, markerErr := os.Stat(disabled)
					removeErr := os.Remove(nodePath)
					unlockErr := lock.Unlock()
					stopped <- markerErr == nil && removeErr == nil && unlockErr == nil
					_, _ = io.WriteString(w, "{\"stopping\":true}\n")
				default:
					http.NotFound(w, r)
				}
			}))
			t.Cleanup(gatewayServer.Close)
			record, err := json.Marshal(network.NodeRecord{Address: strings.TrimPrefix(gatewayServer.URL, "http://"), Secret: secret})
			if err != nil {
				t.Fatal(err)
			}
			recordPath := filepath.Join(root, "fixture-node.json")
			if err := os.WriteFile(recordPath, record, 0600); err != nil {
				t.Fatal(err)
			}
			t.Setenv("FAKE_SERVICE_RECORD", recordPath)
			run := func(action string, code int, wantStdout, why string) {
				t.Helper()
				ctx, cancel := context.WithTimeout(t.Context(), 15*time.Second)
				defer cancel()
				var stdout, stderr bytes.Buffer
				var got int
				var err error
				if name == "go" {
					runner := cli.Runner{Stdin: strings.NewReader(""), Stdout: &stdout, Stderr: &stderr}
					got, err = runner.Execute(ctx, []string{"gateway", action})
				} else {
					command := exec.CommandContext(ctx, launcher, "gateway", action)
					command.Stdout, command.Stderr = &stdout, &stderr
					err = command.Run()
					var exit *exec.ExitError
					if errors.As(err, &exit) {
						got = exit.ExitCode()
					}
				}
				if got != code || stdout.String() != wantStdout || (err == nil) != (code == 0) || !strings.Contains(stderr.String()+" "+errorText(err), why) {
					t.Fatalf("%s: exit=%d, stdout=%q, stderr=%q, error=%v", action, got, stdout.String(), stderr.String(), err)
				}
				if name == "go" {
					observations = append(observations, map[string]any{"action": action, "code": got,
						"stdout": strings.ReplaceAll(stdout.String(), gatewayServer.URL, "$ORIGIN"), "diagnostic": why})
				}
			}
			assertCalls := func(lines ...string) {
				t.Helper()
				data, err := os.ReadFile(log)
				if len(lines) == 0 && os.IsNotExist(err) {
					if name == "go" {
						calls = append(calls, []string{})
					}
					return
				}
				if err != nil || strings.TrimSpace(string(data)) != strings.Join(lines, "\n") {
					t.Fatalf("manager calls = %q, want %q (%v)", data, lines, err)
				}
				if name == "go" {
					text := strings.NewReplacer("user@"+strconv.Itoa(os.Getuid()), "user@$UID", "enable-linger "+owner.Username, "enable-linger $USER").Replace(strings.TrimSpace(string(data)))
					calls = append(calls, strings.Split(text, "\n"))
				}
				if err := os.Remove(log); err != nil {
					t.Fatal(err)
				}
			}
			showManager := "show -p MainPID --value user@" + strconv.Itoa(os.Getuid()) + ".service"
			t.Setenv("FAKE_SERVICE_PID", "0")
			run("install", 1, "", "systemd user manager unavailable in this network namespace")
			assertCalls("--user show-environment", showManager)
			if _, err := os.Stat(unitPath); !os.IsNotExist(err) {
				t.Fatalf("install wrote service without a usable wrapper: %v", err)
			}
			t.Setenv("FAKE_SERVICE_PID", strconv.Itoa(os.Getpid()))
			if ok, err := lock.TryLock(); err != nil || !ok {
				t.Fatalf("fake gateway lock: %t %v", ok, err)
			}
			run("install", 0, "Gateway starts at login (ap gateway stop to turn off)\nUNCLAIMED: open "+gatewayServer.URL+" now\n", "")
			assertCalls("--user show-environment", showManager, "--user daemon-reload", "--user enable "+unitName, "--user restart "+unitName, "loginctl --no-ask-password enable-linger "+owner.Username)
			if _, err := os.Stat(disabled); !os.IsNotExist(err) {
				t.Fatalf("install did not clear the disable marker: %v", err)
			}
			contents, err := os.ReadFile(unitPath)
			if err != nil {
				t.Fatal(err)
			}
			if info, err := os.Stat(unitPath); err != nil || info.Mode().Perm() != 0600 {
				t.Fatalf("unit mode: %v, %v", info, err)
			}
			exe, err := os.Executable()
			if err != nil {
				t.Fatal(err)
			}
			if name == "rust" {
				exe = launcher
			}
			execLine := "ExecStart=:" + strconv.Quote(strings.ReplaceAll(exe, "%", "%%")) + " service run"
			if !strings.Contains(string(contents), execLine+"\n") || !strings.Contains(string(contents), "KillMode=process\n") {
				t.Fatalf("unit does not preserve the executable or worker lifetime: %s", contents)
			}
			normalized := strings.ReplaceAll(strings.ReplaceAll(string(contents), execLine, "ExecStart=:binary service run"), "/"+name+"/home", "/HOME")
			if name == "go" {
				goDefinition = normalized
			} else if normalized != goDefinition {
				t.Fatalf("Rust unit = %q, Go unit = %q", normalized, goDefinition)
			}
			run("stop", 0, "Gateway service stop complete. Existing CLI sessions keep running.\n", "")
			assertCalls("--user show-environment", showManager, "--user disable --now "+unitName)
			select {
			case ok := <-stopped:
				if !ok {
					t.Fatal("stop did not mark disabled before requesting authenticated shutdown")
				}
			default:
				t.Fatal("stop bypassed the running gateway")
			}
			store, err := state.Open(home)
			if err != nil {
				t.Fatal(err)
			}
			if err := store.Close(); err != nil {
				t.Fatal(err)
			}
			if ok, err := lock.TryLock(); err != nil || !ok {
				t.Fatalf("fake gateway restart lock: %t %v", ok, err)
			}
			run("start", 0, "Gateway starts at login (ap gateway stop to turn off)\nUNCLAIMED: open "+gatewayServer.URL+" now\n", "")
			assertCalls("--user show-environment", showManager, "--user daemon-reload", "--user enable "+unitName, "--user restart "+unitName, "loginctl --no-ask-password enable-linger "+owner.Username)
			t.Setenv("FAKE_SERVICE_FAIL_DISABLE", "1")
			run("uninstall", 1, "", "exit status 1")
			assertCalls("--user disable --now " + unitName)
			if _, err := os.Stat(unitPath); err != nil {
				t.Fatalf("disable failure lost the unit: %v", err)
			}
			t.Setenv("FAKE_SERVICE_FAIL_DISABLE", "")
			run("uninstall", 0, "Gateway service uninstall complete. Existing CLI sessions keep running.\n", "")
			assertCalls("--user disable --now "+unitName, "--user daemon-reload")
			if _, err := os.Stat(unitPath); !os.IsNotExist(err) {
				t.Fatalf("uninstall left the unit behind: %v", err)
			}
			run("uninstall", 0, "", "")
			assertCalls()
			if name == "go" {
				homeWord := strconv.Quote(strings.ReplaceAll(home, "%", "%%"))
				recordGoParity(t, "systemd.json", []any{map[string]any{
					"manager": managerScript, "login": loginScript, "actions": observations, "calls": calls,
					"unit": strings.NewReplacer(execLine, "$EXEC", homeWord[1:len(homeWord)-1], "$HOME").Replace(string(contents)),
				}})
			}
			if name == "rust" {
				invalid := filepath.Join(base, "ap-host'quoted")
				copyParityFile(t, launcher, invalid, 0700)
				command := exec.CommandContext(t.Context(), invalid, "gateway", "install")
				if output, err := command.CombinedOutput(); err == nil || !bytes.Contains(output, []byte("systemd cannot start an executable")) {
					t.Fatalf("install allowed an executable rejected by systemd: %s (%v)", output, err)
				}
				registration := flock.New(filepath.Join(filepath.Dir(unitPath), ".agentpack-gateway.lock"))
				t.Cleanup(func() { _ = registration.Close() })
				if ok, err := registration.TryLock(); err != nil || !ok {
					t.Fatalf("registration lock: %t %v", ok, err)
				}
				run("uninstall", 1, "", "lock gateway service registration")
				assertCalls()
				if err := registration.Unlock(); err != nil {
					t.Fatal(err)
				}
				t.Setenv("AGENTPACK_HOME", filepath.Join(root, "other"))
				if err := os.WriteFile(unitPath, contents, 0600); err != nil {
					t.Fatal(err)
				}
				for _, action := range []string{"install", "uninstall"} {
					run(action, 1, "", "configured for a different Agentpack home")
				}
				t.Setenv("AGENTPACK_HOME", home)
				public := strings.Replace(string(contents), "Description=Agentpack gateway", "Description=Agentpack public gateway", 1)
				if err := os.WriteFile(unitPath, []byte(public), 0600); err != nil {
					t.Fatal(err)
				}
				for _, action := range []string{"install", "start", "stop", "uninstall"} {
					run(action, 1, "", "installed by ap deploy")
				}
				assertCalls()
				if got, err := os.ReadFile(unitPath); err != nil || string(got) != public {
					t.Fatalf("refusal changed the public unit: %v", err)
				}
			}
		})
	}
}

func errorText(err error) string {
	if err != nil {
		return err.Error()
	}
	return ""
}
