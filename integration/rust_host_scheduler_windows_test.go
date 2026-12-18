package integration

import (
	"bytes"
	"context"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/state"
)

const schedulerFixture = "AGENTPACK_TEST_SCHEDULER_SCRIPT"

func init() {
	script := os.Getenv(schedulerFixture)
	if script == "" || !strings.EqualFold(filepath.Base(os.Args[0]), "powershell.exe") {
		return
	}
	if len(os.Args) != 5 || os.Args[1] != "-NoProfile" || os.Args[2] != "-NonInteractive" {
		fmt.Fprintln(os.Stderr, "unexpected scheduler invocation")
		os.Exit(2)
	}
	if os.Args[3] == "-Command" && os.Args[4] == "if ((Get-Service Schedule).Status -ne 'Running') { exit 1 }" {
		if os.Getenv("AGENTPACK_TEST_SCHEDULER_OFFLINE") == "1" {
			os.Exit(1)
		}
		os.Exit(0)
	}
	if os.Args[3] != "-EncodedCommand" || os.Getenv("AGENTPACK_TEST_SCHEDULER_OFFLINE") == "1" {
		fmt.Fprintln(os.Stderr, "unexpected scheduler action")
		os.Exit(2)
	}
	ps := filepath.Join(os.Getenv("SystemRoot"), "System32", "WindowsPowerShell", "v1.0", "powershell.exe")
	cmd := exec.Command(ps, "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", script, os.Args[4])
	cmd.Stdin, cmd.Stdout, cmd.Stderr = os.Stdin, os.Stdout, os.Stderr
	if err := cmd.Run(); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	os.Exit(0)
}

func fakeTaskScheduler(t *testing.T, root string) {
	t.Helper()
	binary, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	fake := filepath.Join(root, "powershell.exe")
	copyParityFile(t, binary, fake, 0700)
	script := filepath.Join(root, "scheduler.ps1")
	copyParityFile(t, filepath.Join("..", "testdata", "parity", "windows-scheduler.ps1"), script, 0600)
	t.Setenv(schedulerFixture, script)
	t.Setenv("PATH", root+string(os.PathListSeparator)+os.Getenv("PATH"))
	resolved, err := exec.LookPath("powershell.exe")
	if err != nil || !strings.EqualFold(fake, resolved) {
		t.Fatalf("failed to isolate PowerShell from the installed scheduler: %q, %v", resolved, err)
	}
}

func TestRustGatewayTaskSchedulerGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_DB to the real DB dylib")
	}
	root := t.TempDir()
	fakeTaskScheduler(t, root)
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	t.Setenv("AGENTPACK_TEST_SCHEDULER_OFFLINE", "")
	bundle := filepath.Join(root, "Agent & 雪")
	if err := os.Mkdir(bundle, 0700); err != nil {
		t.Fatal(err)
	}
	rust := installBrowserParity(t, bundle, host, library)
	goBinary := os.Getenv("AGENTPACK_GO_ENTRYPOINT")
	if goBinary == "" {
		goBinary = filepath.Join(bundle, "agentpack-go.exe")
		build := exec.CommandContext(t.Context(), "go", "build", "-tags", "agentpack_integration", "-o", goBinary, "./cmd/agentpack")
		build.Dir = ".."
		if out, err := build.CombinedOutput(); err != nil {
			t.Fatalf("build Go entrypoint: %v %s", err, out)
		}
	}
	rustChecks := rust
	reference := os.Getenv("AGENTPACK_RECORD_PARITY") != ""
	if reference {
		rust = goBinary
	}
	home := filepath.Join(root, "home & Snow's 雪")
	t.Setenv("AGENTPACK_HOME", home)
	store, err := state.Open(home)
	if err != nil {
		t.Fatal(err)
	}
	if err := store.BindNode(t.Context(), "scheduler-fixture"); err != nil {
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
				t.Errorf("stop scratch gateway: %v", err)
			}
		}
	})

	var observations []map[string]any
	run := func(binary, action, wantError string) string {
		t.Helper()
		ctx, cancel := context.WithTimeout(t.Context(), 45*time.Second)
		defer cancel()
		cmd := exec.CommandContext(ctx, binary, "gateway", action)
		cmd.WaitDelay = 2 * time.Second
		out, err := cmd.CombinedOutput()
		if wantError == "" && err != nil || wantError != "" && (err == nil || !strings.Contains(strings.ToLower(string(out)), strings.ToLower(wantError))) {
			log, _ := os.ReadFile(filepath.Join(home, "network", "gateway-service.log"))
			t.Fatalf("gateway %s (%s): %v %s (gateway log %s)", action, filepath.Base(binary), err, out, log)
		}
		if reference && binary == goBinary {
			code := 0
			if err != nil {
				code = err.(*exec.ExitError).ExitCode()
			}
			output := strings.TrimSpace(string(out))
			if origin, err := gateway.GatewayURL(home); err == nil {
				output = strings.ReplaceAll(output, origin, "$ORIGIN")
			}
			observations = append(observations, map[string]any{"action": action, "exit_code": code, "output": output, "error": wantError})
		}
		return string(out)
	}
	assertStarted := func(out string) {
		t.Helper()
		origin, err := gateway.GatewayURL(home)
		if err != nil || !strings.Contains(out, "Gateway starts at login") || !strings.Contains(out, "UNCLAIMED: open "+origin+" now") {
			t.Fatalf("scheduled startup: %v %q", err, out)
		}
	}
	definition := filepath.Join(root, "task.json")
	read := func(path string) []byte {
		t.Helper()
		data, err := os.ReadFile(path)
		if err != nil {
			t.Fatal(err)
		}
		return data
	}
	missing := func(path string) {
		t.Helper()
		if _, err := os.Stat(path); !os.IsNotExist(err) {
			t.Fatalf("expected %s to be absent: %v", path, err)
		}
	}
	t.Setenv("AGENTPACK_TEST_SCHEDULER_OFFLINE", "1")
	run(rust, "install", "Windows Task Scheduler unavailable")
	missing(definition)
	t.Setenv("AGENTPACK_TEST_SCHEDULER_OFFLINE", "")
	assertStarted(run(goBinary, "install", ""))
	run(rust, "stop", "")
	missing(filepath.Join(home, "network", "node.json"))
	assertStarted(run(rust, "install", ""))

	before := read(definition)
	foreign := filepath.Join(root, "other home")
	t.Setenv("AGENTPACK_HOME", foreign)
	run(rustChecks, "uninstall", "different or unverifiable home")
	missing(foreign)
	if !bytes.Equal(before, read(definition)) {
		t.Fatal("foreign uninstall modified the registered task")
	}
	t.Setenv("AGENTPACK_HOME", home)
	unknown := bytes.Replace(before, []byte("-EncodedCommand"), []byte("-Command"), 1)
	if bytes.Equal(unknown, before) {
		t.Fatal("fixture did not find the task invocation to replace")
	}
	if err := os.WriteFile(definition, unknown, 0600); err != nil {
		t.Fatal(err)
	}
	run(rustChecks, "uninstall", "different or unverifiable home")
	if !bytes.Equal(unknown, read(definition)) {
		t.Fatal("uninstall modified the unrecognized task")
	}
	if err := os.WriteFile(definition, before, 0600); err != nil {
		t.Fatal(err)
	}
	if _, err := gateway.NodeRequest(t.Context(), home, "GET", "/healthz"); err != nil {
		t.Fatal(err)
	}
	run(goBinary, "stop", "")
	if enabled, err := gateway.GatewayEnabled(home); err != nil || enabled {
		t.Fatalf("stop should disable startup: %t %v", enabled, err)
	}
	missing(filepath.Join(home, "network", "node.json"))
	assertStarted(run(rust, "start", ""))
	run(rust, "uninstall", "")
	run(rust, "uninstall", "")
	missing(definition)
	missing(filepath.Join(home, "network", "node.json"))
	if enabled, err := gateway.GatewayEnabled(home); err != nil || enabled {
		t.Fatalf("uninstall should disable startup: %t %v", enabled, err)
	}
	calls := strings.Fields(strings.TrimPrefix(string(read(filepath.Join(root, "calls"))), "\ufeff"))
	want := "register start launch disable register start launch disable register start launch unregister"
	if strings.Join(calls, " ") != want {
		t.Fatalf("Task Scheduler calls: got %q want %q", calls, want)
	}
	if reference {
		recordGoParity(t, "scheduler.json", []map[string]any{{"steps": observations, "calls": calls}})
	}
}
