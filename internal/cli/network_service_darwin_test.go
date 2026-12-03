package cli

import (
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/gateway"
	"github.com/olegpustovit/agentpack/internal/network"
)

func TestGatewayLaunchAgentLifecycle(t *testing.T) {
	directory := t.TempDir()
	home := filepath.Join(directory, "data")
	plist := filepath.Join(directory, "Library", "LaunchAgents", gatewayLaunchLabel+".plist")
	commands := filepath.Join(directory, "commands")
	running := filepath.Join(directory, "running")
	loaded := filepath.Join(directory, "loaded")
	desktop := filepath.Join(directory, "desktop")
	t.Setenv("HOME", directory)
	t.Setenv("AGENTPACK_HOME", home)
	t.Setenv("PATH", directory)
	t.Setenv("TEST_DIR", directory)
	if err := os.WriteFile(filepath.Join(directory, "launchctl"), []byte(`#!/bin/sh
printf '%s\n' "$*" >> "$TEST_DIR/commands"
case "$1:$2" in
    print:*/space.microapps.agentpack.desktop.gateway) [ -f "$TEST_DIR/desktop" ] ;;
    print:*/space.microapps.agentpack.gateway) [ -f "$TEST_DIR/loaded" ] ;;
    print:gui/*) [ ! -f "$TEST_DIR/gui-unavailable" ] ;;
    enable:*/space.microapps.agentpack.gateway) ;;
    bootstrap:gui/*)
        [ -f "$3" ] && [ -d "$AGENTPACK_HOME/network" ] && [ ! -f "$AGENTPACK_HOME/network/disabled" ] || exit 1
        : > "$TEST_DIR/loaded"
        : > "$TEST_DIR/running" ;;
    bootout:*/space.microapps.agentpack.gateway) /bin/rm "$TEST_DIR/loaded" ;;
    kickstart:*/space.microapps.agentpack.desktop.gateway)
        [ ! -f "$AGENTPACK_HOME/network/disabled" ] || exit 1
        : > "$TEST_DIR/running" ;;
    *) exit 1 ;;
esac
`), 0o700); err != nil {
		t.Fatal(err)
	}

	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if _, err := os.Stat(running); err != nil {
			http.Error(w, "stopped", http.StatusServiceUnavailable)
			return
		}
		switch r.URL.Path {
		case "/healthz", "/api/sessions":
			fmt.Fprintln(w, "{}")
		case "/api/status":
			fmt.Fprintln(w, `{"claimed":true}`)
		case "/api/node/stop":
			if err := os.Remove(running); err != nil {
				http.Error(w, err.Error(), http.StatusInternalServerError)
				return
			}
			if err := gateway.SetGatewayEnabled(home, false); err != nil {
				http.Error(w, err.Error(), http.StatusInternalServerError)
				return
			}
			fmt.Fprintln(w, "{}")
		default:
			http.NotFound(w, r)
		}
	}))
	t.Cleanup(server.Close)
	record, err := json.Marshal(network.NodeRecord{Address: server.Listener.Addr().String(), Secret: strings.Repeat("a", 64)})
	if err != nil {
		t.Fatal(err)
	}
	if err := gateway.SetGatewayEnabled(home, false); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(home, "network", "node.json"), record, 0o600); err != nil {
		t.Fatal(err)
	}

	runner := Runner{Stdout: io.Discard, Stderr: io.Discard}
	run := func(action, errorContains string) {
		t.Helper()
		code, err := runner.Execute(t.Context(), []string{"gateway", action})
		if errorContains == "" {
			if code != 0 || err != nil {
				t.Fatalf("%s: %d %v", action, code, err)
			}
		} else if code != 1 || err == nil || !strings.Contains(err.Error(), errorContains) {
			t.Fatalf("%s: %d %v, want %q", action, code, err, errorContains)
		}
	}
	writeMarker := func(name string) {
		t.Helper()
		if err := os.WriteFile(name, nil, 0o600); err != nil {
			t.Fatal(err)
		}
	}
	assertMissing := func(name string) {
		t.Helper()
		if _, err := os.Stat(name); !os.IsNotExist(err) {
			t.Fatalf("expected %s to be absent: %v", name, err)
		}
	}

	writeMarker(filepath.Join(directory, "gui-unavailable"))
	run("install", "launchd GUI session unavailable")
	assertMissing(plist)
	if err := os.Remove(filepath.Join(directory, "gui-unavailable")); err != nil {
		t.Fatal(err)
	}
	run("install", "")
	run("install", "")
	run("uninstall", "")
	run("uninstall", "")
	assertMissing(plist)
	assertMissing(loaded)
	assertMissing(running)
	if enabled, err := gateway.GatewayEnabled(home); err != nil || enabled {
		t.Fatalf("uninstall enabled=%v err=%v", enabled, err)
	}
	data, err := os.ReadFile(commands)
	if err != nil {
		t.Fatal(err)
	}
	domain := gatewayLaunchDomain()
	legacyTarget := domain + "/" + gatewayLaunchLabel
	var mutations []string
	for line := range strings.SplitSeq(string(data), "\n") {
		if line != "" && !strings.HasPrefix(line, "print ") {
			mutations = append(mutations, line)
		}
	}
	bootstrap := "bootstrap " + domain + " " + plist
	enable := "enable " + legacyTarget
	bootout := "bootout " + legacyTarget
	want := strings.Join([]string{enable, bootstrap, bootout, enable, bootstrap, bootout}, "\n")
	if got := strings.Join(mutations, "\n"); got != want {
		t.Fatalf("launchctl commands = %q, want %q", got, want)
	}

	if err := gateway.SetGatewayEnabled(home, true); err != nil {
		t.Fatal(err)
	}
	writeMarker(desktop)
	writeMarker(running)
	run("start", "")
	run("install", "use its menu")
	run("uninstall", "use its menu")
	assertMissing(plist)
	// If both registrations exist, remove the legacy one without touching the common gateway state.
	writeMarker(plist)
	writeMarker(loaded)
	run("uninstall", "")
	assertMissing(plist)
	assertMissing(loaded)
	if enabled, err := gateway.GatewayEnabled(home); err != nil || !enabled {
		t.Fatalf("desktop gateway enabled=%v err=%v", enabled, err)
	}
	if _, err := gateway.NodeRequest(t.Context(), home, "GET", "/healthz"); err != nil {
		t.Fatalf("desktop gateway was stopped: %v", err)
	}
	run("stop", "")
	assertMissing(running)
	if enabled, err := gateway.GatewayEnabled(home); err != nil || enabled {
		t.Fatalf("desktop gateway enabled=%v err=%v", enabled, err)
	}
	run("start", "")
	assertMissing(plist)
}
