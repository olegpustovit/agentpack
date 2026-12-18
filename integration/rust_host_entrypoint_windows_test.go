package integration

import (
	"context"
	"errors"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"syscall"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway"
	"github.com/olegpustovit/agentpack/internal/network"
	"golang.org/x/sys/windows"
)

func TestRustGatewayEntrypointWindowsGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_DB to the real DB dylib")
	}
	root := t.TempDir()
	fakeTaskScheduler(t, root)
	t.Setenv("AGENTPACK_TEST_SCHEDULER_OFFLINE", "1")
	bundle := filepath.Join(root, "bundle with spaces")
	if err := os.Mkdir(bundle, 0700); err != nil {
		t.Fatal(err)
	}
	binary := installBrowserParity(t, bundle, host, library)
	if reference := os.Getenv("AGENTPACK_GO_ENTRYPOINT"); os.Getenv("AGENTPACK_RECORD_PARITY") != "" && reference != "" {
		binary = filepath.Join(bundle, "agentpack-go.exe")
		copyParityFile(t, reference, binary, 0700)
		t.Setenv("AGENTPACK_IMPL_DB", "go")
	}
	home := filepath.Join(root, "fresh home")
	t.Setenv("AGENTPACK_HOME", home)
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	t.Cleanup(func() {
		if _, err := network.LoadNode(home); err == nil {
			ctx, cancel := context.WithTimeout(context.Background(), 6*time.Second)
			defer cancel()
			if err := gateway.StopGateway(ctx, home); err != nil {
				t.Errorf("stop detached test process: %v", err)
			}
		}
	})

	readEnd, writeEnd, err := os.Pipe()
	if err != nil {
		t.Fatal(err)
	}
	defer readEnd.Close()
	defer writeEnd.Close()
	handle := syscall.Handle(writeEnd.Fd())
	if err := windows.SetHandleInformation(windows.Handle(handle), windows.HANDLE_FLAG_INHERIT, windows.HANDLE_FLAG_INHERIT); err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithTimeout(t.Context(), 15*time.Second)
	defer cancel()
	cold := exec.CommandContext(ctx, binary, "gateway", "start")
	cold.SysProcAttr = &syscall.SysProcAttr{AdditionalInheritedHandles: []syscall.Handle{handle}}
	cold.WaitDelay = 2 * time.Second
	out, err := cold.CombinedOutput()
	if err != nil && os.Getenv("AGENTPACK_REQUIRE_DB_BOOTSTRAP") != "1" && strings.Contains(string(out), "fresh bootstrap capability") {
		if _, err := os.Stat(home); !os.IsNotExist(err) {
			t.Fatalf("old DB pin touched the fresh home: %v", err)
		}
		t.Skip("pinned DB does not advertise fresh bootstrap")
	}
	if err != nil {
		log, _ := os.ReadFile(filepath.Join(home, "network", "gateway.log"))
		t.Fatalf("cold detached start: %v %s (gateway log %s)", err, out, log)
	}
	_ = writeEnd.Close()
	pipe := make(chan error, 1)
	go func() {
		_, err := readEnd.Read(make([]byte, 1))
		pipe <- err
	}()
	select {
	case err := <-pipe:
		if !errors.Is(err, io.EOF) {
			t.Fatalf("expected the unrelated launcher pipe to close: %v", err)
		}
	case <-time.After(2 * time.Second):
		t.Fatal("detached gateway inherited the caller's pipe")
	}
	origin, err := gateway.GatewayURL(home)
	if err != nil || strings.TrimSpace(string(out)) != "UNCLAIMED: open "+origin+" now" {
		t.Fatalf("cold start differs from the Go client's origin %q: %v %q", origin, err, out)
	}
	status, err := gateway.GatewayAccountStatus(t.Context(), home)
	if err != nil || status.Claimed || status.Joining {
		t.Fatalf("unexpected fresh account status: %+v %v", status, err)
	}
	warm, err := exec.CommandContext(ctx, binary, "gateway", "start").CombinedOutput()
	if err != nil || string(warm) != string(out) {
		t.Fatalf("warm start changed the gateway origin: %v %q", err, warm)
	}
	recordGoParity(t, "entrypoint.json", []map[string]any{{
		"cold":    strings.ReplaceAll(strings.TrimSpace(string(out)), origin, "$ORIGIN"),
		"warm":    strings.ReplaceAll(strings.TrimSpace(string(warm)), origin, "$ORIGIN"),
		"claimed": status.Claimed, "joining": status.Joining, "pipe_closed": true,
	}})
}
