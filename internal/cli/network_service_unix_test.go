//go:build linux

package cli

import (
	"bytes"
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/gateway"
)

func TestServiceInstallStopAndUninstallWithNativeCommand(t *testing.T) {
	directory := t.TempDir()
	home := filepath.Join(directory, "data")
	config := filepath.Join(directory, "config")
	commands := filepath.Join(directory, "commands")
	t.Setenv("AGENTPACK_HOME", home)
	t.Setenv("XDG_CONFIG_HOME", config)
	t.Setenv("AGENTPACK_SERVICE_TEST_LOG", commands)
	t.Setenv("PATH", directory+string(os.PathListSeparator)+os.Getenv("PATH"))
	if err := os.WriteFile(filepath.Join(directory, "systemctl"), []byte("#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$AGENTPACK_SERVICE_TEST_LOG\"\n"), 0700); err != nil {
		t.Fatal(err)
	}
	var output bytes.Buffer
	runner := Runner{Stdout: &output, Stderr: &output}
	if err := gateway.SetGatewayEnabled(home, false); err != nil {
		t.Fatal(err)
	}
	for _, action := range []string{"install", "stop", "start", "uninstall", "uninstall"} {
		code, err := runner.runNetworkService(context.Background(), []string{action})
		if err != nil || code != 0 {
			t.Fatalf("%s: %d %v %s", action, code, err, output.String())
		}
		enabled, err := gateway.GatewayEnabled(home)
		if err != nil {
			t.Fatal(err)
		}
		if enabled != (action == "install" || action == "start") {
			t.Fatalf("%s enabled=%v", action, enabled)
		}
	}
	if _, err := os.Stat(filepath.Join(config, "systemd", "user", gatewayServiceName)); !os.IsNotExist(err) {
		t.Fatal("uninstall retained unit", err)
	}
	data, err := os.ReadFile(commands)
	if err != nil {
		t.Fatal(err)
	}
	start := "--user daemon-reload\n--user enable agentpack-gateway.service\n--user restart agentpack-gateway.service\n"
	stop := "--user disable --now agentpack-gateway.service\n"
	if want := start + stop + start + stop + "--user daemon-reload\n"; string(data) != want {
		t.Fatalf("commands = %q, want %q", data, want)
	}
}

func TestGatewayServiceFallbackWhenUserManagerIsUnavailable(t *testing.T) {
	directory := t.TempDir()
	t.Setenv("PATH", directory)
	if err := os.WriteFile(filepath.Join(directory, "systemctl"), []byte("#!/bin/sh\nexit 1\n"), 0700); err != nil {
		t.Fatal(err)
	}
	home := filepath.Join(directory, "data")
	t.Setenv("AGENTPACK_HOME", home)
	var output bytes.Buffer
	runner := Runner{Stdout: &output, Stderr: &output}
	code, err := runner.Execute(t.Context(), []string{"gateway", "install"})
	if code != 1 || err == nil || !strings.Contains(err.Error(), "systemd user manager unavailable") {
		t.Fatalf("install: %d %v", code, err)
	}
	if _, err := os.Stat(filepath.Join(home, "network")); !os.IsNotExist(err) {
		t.Fatalf("unavailable install changed gateway state: %v", err)
	}
	output.Reset()
	// A missing executable shows that the detached launcher was selected without actually spawning.
	executable := filepath.Join(directory, "missing-agentpack")
	if err := runner.startGateway(t.Context(), home, executable); !os.IsNotExist(err) {
		t.Fatalf("expected detached launch of %s, got %v", executable, err)
	}
	if output.Len() != 0 {
		t.Fatalf("fallback advertised a login service: %s", output.String())
	}
}
