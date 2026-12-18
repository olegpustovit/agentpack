//go:build linux

package cli

import (
	"bytes"
	"context"
	"fmt"
	"os"
	"path/filepath"
	"strconv"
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

// The unit ap deploy installs serves the public gateway on its fixed listener: local service commands
// restart it through systemd, never rewrite it, and refuse to stop or disable it.
func TestServiceCommandsKeepTheDeployedPublicGatewayUnit(t *testing.T) {
	directory := t.TempDir()
	home := filepath.Join(directory, "data")
	commands := filepath.Join(directory, "commands")
	unitPath := filepath.Join(directory, "config", "systemd", "user", gatewayServiceName)
	t.Setenv("AGENTPACK_HOME", home)
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	t.Setenv("XDG_CONFIG_HOME", filepath.Join(directory, "config"))
	t.Setenv("AGENTPACK_SERVICE_TEST_LOG", commands)
	t.Setenv("AGENTPACK_SERVICE_TEST_PID", strconv.Itoa(os.Getpid()))
	t.Setenv("PATH", directory+string(os.PathListSeparator)+os.Getenv("PATH"))
	// show answers with this process so the user manager counts as sharing its network namespace.
	if err := os.WriteFile(filepath.Join(directory, "systemctl"), []byte(`#!/bin/sh
[ "$1" = show ] && echo "$AGENTPACK_SERVICE_TEST_PID"
printf '%s\n' "$*" >> "$AGENTPACK_SERVICE_TEST_LOG"
`), 0700); err != nil {
		t.Fatal(err)
	}
	_, rest, _ := strings.Cut(deployScript, "<<'UNIT'\n")
	unit, _, found := strings.Cut(rest, "\nUNIT\n")
	if !found || !strings.Contains("\n"+unit, deployGatewayDescription) {
		t.Fatalf("deploy script unit lacks %q", deployGatewayDescription)
	}
	if err := os.MkdirAll(filepath.Dir(unitPath), 0700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(unitPath, []byte(unit), 0600); err != nil {
		t.Fatal(err)
	}
	var output bytes.Buffer
	runner := Runner{Stdout: &output, Stderr: &output}
	for _, step := range []struct {
		args    []string
		refused bool
	}{
		{[]string{"gateway", "restart-after-update"}, false},
		{[]string{"gateway", "install"}, false},
		{[]string{"gateway", "start"}, false},
		{[]string{"service", "install"}, false},
		{[]string{"gateway", "stop"}, true},
		{[]string{"gateway", "uninstall"}, true},
		{[]string{"service", "stop"}, true},
		{[]string{"service", "uninstall"}, true},
	} {
		var code int
		var err error
		if step.args[0] == "service" {
			// Execute renders a service error itself; the refusal is checked on the returned error.
			code, err = runner.runNetworkService(t.Context(), step.args[1:])
		} else {
			code, err = runner.Execute(t.Context(), step.args)
		}
		if step.refused != (err != nil && strings.Contains(err.Error(), "installed by ap deploy")) {
			t.Fatalf("%v: %d %v %s", step.args, code, err, output.String())
		}
		if !step.refused && strings.Contains(fmt.Sprint(err), "restart") {
			t.Fatalf("%v: %v", step.args, err)
		}
		data, err := os.ReadFile(unitPath)
		if err != nil || string(data) != unit {
			t.Fatalf("%v rewrote the deployed unit: %v\n%s", step.args, err, data)
		}
		if enabled, err := gateway.GatewayEnabled(home); err != nil || !enabled {
			t.Fatalf("%v disabled the gateway: %v", step.args, err)
		}
	}
	data, err := os.ReadFile(commands)
	if err != nil {
		t.Fatal(err)
	}
	log := string(data)
	if strings.Count(log, "--user restart "+gatewayServiceName) != 4 || strings.Contains(log, "disable") || strings.Contains(log, "daemon-reload") {
		t.Fatalf("systemctl calls:\n%s", log)
	}
}

func TestGatewayServiceFallbackWhenUserManagerIsUnavailable(t *testing.T) {
	t.Setenv("AGENTPACK_TEST_ALLOW_DETACHED_GATEWAY", "1")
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
