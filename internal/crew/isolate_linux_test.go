//go:build amd64 || arm64

package crew

import (
	"errors"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"golang.org/x/sys/unix"
)

func TestCrewBubblewrapRequired(t *testing.T) {
	t.Setenv("PATH", t.TempDir())
	path, err := Sandbox()
	if path != "" || err == nil || !strings.Contains(err.Error(), "install the bubblewrap package") {
		t.Fatalf("missing bubblewrap: %q, %v", path, err)
	}
}

func TestCrewBubblewrapArgs(t *testing.T) {
	cmd := exec.Command("/runtime/node", "/cache/modules/adapter.js")
	cmd.Env = []string{"HOME=/crew/home"}
	release, err := Isolate("/system/bwrap", cmd, "/crew/work", "/crew/home", "7480", "/cache/modules", "/approved/claude")
	if err != nil {
		t.Fatal(err)
	}
	for _, group := range [][]string{
		{"--unshare-all", "--unshare-user", "--share-net", "--die-with-parent"},
		{"--ro-bind", "/cache/modules", "/cache/modules"}, {"--ro-bind", "/runtime/node", "/runtime/node"},
		{"--ro-bind", "/approved/claude", "/approved/claude"},
		{"--bind", "/crew/work", "/crew/work", "--bind", "/crew/home", "/crew/home"},
		{"--remount-ro", "/", "--chdir", "/crew/work", "--seccomp", "3", "--", "/runtime/node", "/cache/modules/adapter.js"},
	} {
		if !strings.Contains(strings.Join(cmd.Args, "\x00"), strings.Join(group, "\x00")) {
			t.Fatalf("missing %v in %v", group, cmd.Args)
		}
	}
	for _, broad := range []string{"/etc", "/run", "/home", "/cache", "/approved"} {
		if slices.Contains(cmd.Args, broad) {
			t.Fatalf("overbroad mount %q", broad)
		}
	}
	if cmd.Path != "/system/bwrap" || !cmd.SysProcAttr.Setpgid || len(cmd.ExtraFiles) != 1 {
		t.Fatalf("bad Bubblewrap process setup")
	}
	if err := cmd.Start(); err == nil {
		t.Fatal("unexpected start")
	}
	if err := release(); err != nil {
		t.Fatal(err)
	}
	if _, err := cmd.ExtraFiles[0].Read(make([]byte, 1)); !errors.Is(err, os.ErrClosed) {
		t.Fatal("policy file left open after failed start")
	}
}

func TestCrewBubblewrapConfinement(t *testing.T) {
	if os.Getenv("CREW_TEST_SANDBOX") == "1" {
		home, work := os.Getenv("HOME"), os.Getenv("PWD")
		for _, path := range []string{os.Getenv("CREW_TEST_CANARY"), filepath.Join(work, "link")} {
			if _, err := os.ReadFile(path); err == nil {
				t.Fatal("read a host canary")
			}
		}
		for _, path := range []string{filepath.Join(home, "write"), filepath.Join(work, "write")} {
			if err := os.WriteFile(path, nil, 0600); err != nil {
				t.Fatal(err)
			}
		}
		if err := os.WriteFile(filepath.Join(os.Getenv("CREW_TEST_MODULES"), "write"), nil, 0600); !errors.Is(err, unix.EROFS) {
			t.Fatalf("runtime write: %v", err)
		}
		fd, err := unix.Socket(unix.AF_UNIX, unix.SOCK_STREAM, 0)
		if err == nil {
			_ = unix.Close(fd)
			t.Fatal("opened a Unix socket in the shared network namespace")
		}
		if err := unix.Unshare(unix.CLONE_NEWUSER); !errors.Is(err, unix.EPERM) {
			t.Fatalf("nested user namespace: %v", err)
		}
		fd, err = unix.Socket(unix.AF_INET, unix.SOCK_STREAM, 0)
		if err != nil {
			t.Fatal(err)
		}
		_ = unix.Close(fd)
		return
	}
	sandbox, err := Sandbox()
	if err != nil {
		t.Skip(err)
	}
	probe := exec.Command(sandbox, "--unshare-user", "--ro-bind", "/", "/", "/bin/true")
	probe.Stderr = io.Discard
	if err := probe.Run(); err != nil {
		t.Skip("this kernel does not allow Bubblewrap user namespaces")
	}
	root, modules := t.TempDir(), t.TempDir()
	workspace, home, canary := filepath.Join(root, "work"), filepath.Join(root, "home"), filepath.Join(root, "secret")
	for _, path := range []string{workspace, home} {
		if err := os.Mkdir(path, 0700); err != nil {
			t.Fatal(err)
		}
	}
	if err := os.WriteFile(canary, []byte("host only"), 0600); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(canary, filepath.Join(workspace, "link")); err != nil {
		t.Fatal(err)
	}
	program, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	cmd := exec.Command(program, "-test.run=^TestCrewBubblewrapConfinement$")
	cmd.Env = []string{"HOME=" + home, "PWD=" + workspace, "CREW_TEST_SANDBOX=1", "CREW_TEST_CANARY=" + canary, "CREW_TEST_MODULES=" + modules}
	release, err := Isolate(sandbox, cmd, workspace, home, "7480", modules, program)
	if err != nil {
		t.Fatal(err)
	}
	defer func() {
		if err := release(); err != nil {
			t.Error(err)
		}
	}()
	if out, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("sandbox check: %v\n%s", err, out)
	}
}
