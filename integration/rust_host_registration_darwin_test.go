package integration

import (
	"bytes"
	"context"
	"encoding/json"
	"encoding/xml"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestRustGatewayLaunchAgentGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_DB to the real DB dylib")
	}
	base := t.TempDir()
	bundle := filepath.Join(base, "Agent & 雪")
	if err := os.Mkdir(bundle, 0700); err != nil {
		t.Fatal(err)
	}
	rustBinary := installBrowserParity(t, bundle, host, library)
	goBinary := os.Getenv("AGENTPACK_GO_ENTRYPOINT")
	if goBinary == "" {
		goBinary = filepath.Join(bundle, "agentpack-go")
		cmd := exec.CommandContext(t.Context(), "go", "build", "-tags", "agentpack_integration", "-o", goBinary, "./cmd/agentpack")
		cmd.Dir = ".."
		if out, err := cmd.CombinedOutput(); err != nil {
			t.Fatalf("build Go entrypoint: %v %s", err, out)
		}
	}
	const label = "space.microapps.agentpack.gateway"
	const desktopLabel = "space.microapps.agentpack.desktop.gateway"
	const managerScript = `#!/bin/sh
printf '%s\n' "$*" >> "$FAKE_LAUNCHD/calls" || exit 1
start() {
    "$FAKE_EXEC" service run </dev/null >> "$FAKE_LAUNCHD/gateway.log" 2>&1 &
}
case "$1:$2" in
    print:*/space.microapps.agentpack.desktop.gateway) [ -f "$FAKE_LAUNCHD/desktop" ] ;;
    print:*/space.microapps.agentpack.gateway) [ -f "$FAKE_LAUNCHD/legacy" ] ;;
    print:gui/*) [ ! -f "$FAKE_LAUNCHD/no-gui" ] ;;
    enable:*/space.microapps.agentpack.gateway|disable:*/space.microapps.agentpack.gateway) ;;
    bootstrap:gui/*)
        [ -f "$3" ] && [ ! -f "$AGENTPACK_HOME/network/disabled" ] || exit 1
        if [ -f "$FAKE_LAUNCHD/retry" ]; then
            /bin/rm "$FAKE_LAUNCHD/retry"
            exit 5
        fi
        : > "$FAKE_LAUNCHD/legacy"
        start ;;
    bootout:*/space.microapps.agentpack.gateway) /bin/rm "$FAKE_LAUNCHD/legacy" ;;
    kickstart:*/space.microapps.agentpack.desktop.gateway)
        [ ! -f "$AGENTPACK_HOME/network/disabled" ] || exit 1
        start ;;
    *) exit 2 ;;
esac
`
	if err := os.WriteFile(filepath.Join(base, "launchctl"), []byte(managerScript), 0700); err != nil {
		t.Fatal(err)
	}
	t.Setenv("PATH", base+string(os.PathListSeparator)+os.Getenv("PATH"))
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	t.Setenv("AGENTPACK_VAULT_PROVISION_FILE", "")
	t.Setenv("AGENTPACK_TEST_ALLOW_DETACHED_GATEWAY", "1")
	domain := fmt.Sprintf("gui/%d", os.Getuid())
	target := domain + "/" + label
	var goDefinition map[string]any
	var goCalls []string
	for _, impl := range []struct{ name, binary string }{{"go", goBinary}, {"rust", rustBinary}} {
		t.Run(impl.name, func(t *testing.T) {
			root := filepath.Join(base, impl.name+" home & 雪 <1>")
			home := filepath.Join(root, ".local", "share", "agentpack")
			plist := filepath.Join(root, "Library", "LaunchAgents", label+".plist")
			t.Setenv("HOME", root)
			t.Setenv("XDG_DATA_HOME", filepath.Join(root, ".local", "share"))
			t.Setenv("XDG_CONFIG_HOME", filepath.Join(root, "config"))
			t.Setenv("AGENTPACK_HOME", home)
			t.Setenv("FAKE_LAUNCHD", root)
			t.Setenv("FAKE_EXEC", impl.binary)
			store, err := state.Open(home)
			if err != nil {
				t.Fatal(err)
			}
			if err := store.BindNode(t.Context(), "launchd-parity-"+impl.name); err != nil {
				_ = store.Close()
				t.Fatal(err)
			}
			if err := store.Close(); err != nil {
				t.Fatal(err)
			}
			t.Cleanup(func() {
				if _, err := network.LoadNode(home); err == nil {
					ctx, cancel := context.WithTimeout(context.Background(), 6*time.Second)
					defer cancel()
					if err := gateway.StopGateway(ctx, home); err != nil {
						t.Errorf("stop synthetic gateway: %v", err)
					}
				}
			})
			run := func(action, wantError string) string {
				t.Helper()
				ctx, cancel := context.WithTimeout(t.Context(), 15*time.Second)
				defer cancel()
				data, err := exec.CommandContext(ctx, impl.binary, "gateway", action).CombinedOutput()
				if wantError == "" && err != nil || wantError != "" && (err == nil || !strings.Contains(strings.ToLower(string(data)), strings.ToLower(wantError))) {
					log, _ := os.ReadFile(filepath.Join(root, "gateway.log"))
					t.Fatalf("gateway %s: %v %s (gateway log %s)", action, err, data, log)
				}
				return string(data)
			}
			write := func(path string, data []byte) {
				t.Helper()
				if err := os.WriteFile(path, data, 0600); err != nil {
					t.Fatal(err)
				}
			}
			remove := func(path string) {
				t.Helper()
				if err := os.Remove(path); err != nil {
					t.Fatal(err)
				}
			}
			missing := func(path string) {
				t.Helper()
				if _, err := os.Lstat(path); !os.IsNotExist(err) {
					t.Fatalf("expected %s to be absent: %v", path, err)
				}
			}
			assertEnabled := func(want bool) {
				t.Helper()
				if enabled, err := gateway.GatewayEnabled(home); err != nil || enabled != want {
					t.Fatalf("enabled = %t, want %t (%v)", enabled, want, err)
				}
			}
			noGUI, desktop, legacy := filepath.Join(root, "no-gui"), filepath.Join(root, "desktop"), filepath.Join(root, "legacy")
			write(noGUI, nil)
			run("install", "launchd GUI session unavailable")
			missing(plist)
			if out := run("start", ""); !strings.Contains(out, "UNCLAIMED: open http://127.0.0.1:") {
				t.Fatalf("detached startup without a GUI session: %q", out)
			}
			if out := run("stop", ""); strings.TrimSpace(out) != `{"stopping":true}` {
				t.Fatalf("detached stop without a GUI session: %q", out)
			}
			missing(plist)
			assertEnabled(false)
			remove(noGUI)
			write(filepath.Join(root, "retry"), nil)
			out := run("install", "")
			if !strings.Contains(out, "Gateway starts at login") || !strings.Contains(out, "UNCLAIMED: open http://127.0.0.1:") {
				t.Fatalf("install startup output: %q", out)
			}
			assertEnabled(true)
			definition, err := os.ReadFile(plist)
			if err != nil {
				t.Fatal(err)
			}
			if info, err := os.Stat(plist); err != nil || info.Mode().Perm() != 0600 {
				t.Fatalf("LaunchAgent permissions: %v %v", info, err)
			}
			data, err := exec.Command("/usr/bin/plutil", "-convert", "json", "-o", "-", "--", plist).Output()
			if err != nil {
				t.Fatalf("parse LaunchAgent: %v", err)
			}
			var decoded map[string]any
			if err := json.Unmarshal(data, &decoded); err != nil {
				t.Fatal(err)
			}
			args, _ := decoded["ProgramArguments"].([]any)
			if len(args) != 3 || args[1] != "service" || args[2] != "run" {
				t.Fatalf("unexpected LaunchAgent program: %s", data)
			}
			program, _ := args[0].(string)
			program, err = filepath.EvalSymlinks(program)
			if err != nil {
				t.Fatal(err)
			}
			gotExecutable, err := filepath.EvalSymlinks(impl.binary)
			if err != nil {
				t.Fatal(err)
			}
			if program != gotExecutable || !reflect.DeepEqual(decoded["EnvironmentVariables"], map[string]any{"AGENTPACK_HOME": home}) {
				t.Fatalf("unexpected LaunchAgent program or home: %s", data)
			}
			decoded["ProgramArguments"] = []any{"ap", "service", "run"}
			decoded["EnvironmentVariables"] = map[string]any{"AGENTPACK_HOME": "home"}
			for _, key := range []string{"StandardOutPath", "StandardErrorPath"} {
				if decoded[key] != filepath.Join(home, "network", "gateway-service.log") {
					t.Fatalf("%s: %v", key, decoded[key])
				}
				decoded[key] = "home/network/gateway-service.log"
			}
			if impl.name == "go" {
				goDefinition = decoded
			} else if !reflect.DeepEqual(goDefinition, decoded) {
				t.Fatalf("LaunchAgent differs from Go: got %v, want %v", decoded, goDefinition)
			}

			run("stop", "")
			assertEnabled(false)
			missing(legacy)
			run("start", "")
			assertEnabled(true)
			run("uninstall", "")
			run("uninstall", "")
			missing(plist)
			missing(legacy)
			assertEnabled(false)

			write(desktop, nil)
			run("install", "use its menu")
			run("uninstall", "use its menu")
			cold := run("start", "")
			warm := run("start", "")
			if cold != warm || !strings.Contains(warm, "UNCLAIMED: open http://127.0.0.1:") {
				t.Fatalf("desktop start: cold %q, warm %q", cold, warm)
			}
			write(plist, definition)
			write(legacy, nil)
			run("uninstall", "")
			missing(plist)
			missing(legacy)
			assertEnabled(true)
			if _, err := gateway.NodeRequest(t.Context(), home, "GET", "/healthz"); err != nil {
				t.Fatalf("desktop gateway was stopped: %v", err)
			}
			run("stop", "")
			assertEnabled(false)
			remove(desktop)

			callPath := filepath.Join(root, "calls")
			calls, err := os.ReadFile(callPath)
			if err != nil {
				t.Fatal(err)
			}
			var mutations []string
			for call := range strings.SplitSeq(string(calls), "\n") {
				if call != "" && !strings.HasPrefix(call, "print ") {
					mutations = append(mutations, strings.ReplaceAll(call, plist, "<plist>"))
				}
			}
			bootstrap := "bootstrap " + domain + " <plist>"
			want := []string{"enable " + target, bootstrap, bootstrap, "bootout " + target, "disable " + target, "enable " + target, bootstrap, "bootout " + target, "kickstart " + domain + "/" + desktopLabel, "bootout " + target}
			if !reflect.DeepEqual(mutations, want) {
				t.Fatalf("launchctl mutations: got %q, want %q", mutations, want)
			}
			if impl.name == "go" {
				goCalls = mutations
				if goParityFixtureDir(t) != "" {
					xmlText := func(text string) string {
						var escaped bytes.Buffer
						if err := xml.EscapeText(&escaped, []byte(text)); err != nil {
							t.Fatal(err)
						}
						return escaped.String()
					}
					normalize := strings.NewReplacer(xmlText(program), "$PROGRAM", xmlText(home), "$HOME")
					recordGoParity(t, "launchd.json", []any{map[string]any{"script": managerScript,
						"plist": normalize.Replace(string(definition)), "definition": goDefinition}})
					calls := make([]string, len(mutations))
					for i, call := range mutations {
						calls[i] = strings.ReplaceAll(call, domain, "$DOMAIN")
					}
					recordGoParity(t, "calls.json", calls)
				}
			} else if !reflect.DeepEqual(goCalls, mutations) {
				t.Fatalf("launchctl mutations differ from Go: got %q, want %q", mutations, goCalls)
			}

			if impl.name == "rust" {
				write(plist, definition)
				foreign := filepath.Join(root, "other home")
				t.Setenv("AGENTPACK_HOME", foreign)
				run("uninstall", "different Agentpack home")
				missing(foreign)
				if saved, err := os.ReadFile(plist); err != nil || string(saved) != string(definition) {
					t.Fatalf("foreign uninstall touched the registration: %v", err)
				}
				t.Setenv("AGENTPACK_HOME", home)
				remove(plist)
				write(legacy, nil)
				run("install", "cannot verify the home")
				missing(plist)
			}
		})
	}
}
