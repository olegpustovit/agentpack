package crew

import (
	"errors"
	"io"
	"net"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"testing"
	"time"

	"golang.org/x/sys/unix"
)

func TestCrewSeatbeltProfile(t *testing.T) {
	workspace := "/crew/work with \"quotes\""
	args := sandboxArgs(workspace, "/crew/home", "7480", "/cache/modules", []string{"/runtime/node", "/approved/claude"})
	for _, arg := range []string{"WORKSPACE=" + workspace, "HOME=/crew/home", "MCP=localhost:7480", "MODULES=/cache/modules", "NODE=/runtime/node", "CLAUDE=/approved/claude", "NIX=0"} {
		if !slices.Contains(args, arg) {
			t.Fatalf("missing profile parameter %q", arg)
		}
	}
	if nix := sandboxArgs(workspace, "/crew/home", "7480", "/cache/modules", []string{"/nix/store/node/bin/node", "/approved/claude"}); !slices.Contains(nix, "NIX=1") {
		t.Fatal("Nix runtime has no access to its store dependencies")
	}
	profile := args[1]
	for _, rule := range []string{
		`(deny default)`,
		`(allow file-read* file-write* (subpath (param "HOME")) (subpath (param "WORKSPACE")))`,
		`(subpath (param "MODULES"))`,
		`(allow network-outbound (remote ip "*:443") (remote ip (param "MCP")))`,
	} {
		if !strings.Contains(profile, rule) {
			t.Fatalf("missing %s", rule)
		}
	}
	if strings.Contains(profile, workspace) || strings.Contains(profile, `(subpath "/Users")`) {
		t.Fatal("profile interpolated a user path or opened all home directories")
	}
}

func TestCrewSeatbeltConfinement(t *testing.T) {
	sandbox, err := Sandbox()
	if err != nil {
		t.Skip(err)
	}
	tmp, err := os.MkdirTemp("/tmp", "ap-crew-")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.RemoveAll(tmp) })
	root, err := filepath.EvalSymlinks(tmp)
	if err != nil {
		t.Fatal(err)
	}
	workspace, home, modules := filepath.Join(root, "work"), filepath.Join(root, "home"), filepath.Join(root, "modules")
	for _, path := range []string{workspace, home, modules} {
		if err := os.Mkdir(path, 0700); err != nil {
			t.Fatal(err)
		}
	}
	canary := filepath.Join(root, "secret")
	if err := os.WriteFile(canary, []byte("host only\n"), 0600); err != nil {
		t.Fatal(err)
	}
	socket := filepath.Join(home, "host.sock")
	listener, err := net.Listen("unix", socket)
	if err != nil {
		t.Fatal(err)
	}
	defer listener.Close()
	conn, err := net.Dial("unix", socket)
	if err != nil {
		t.Fatal(err)
	}
	_ = conn.Close()
	tcp, err := net.Listen("tcp4", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer tcp.Close()
	port := strconv.Itoa(tcp.Addr().(*net.TCPAddr).Port)
	if err := unix.Mkfifo(filepath.Join(home, "hold"), 0600); err != nil {
		t.Fatal(err)
	}
	hold, err := os.OpenFile(filepath.Join(home, "hold"), os.O_RDWR, 0)
	if err != nil {
		t.Fatal(err)
	}
	defer hold.Close()
	cmd := exec.Command("/bin/bash", "-c", `
  if (read -r line < "$CANARY"); then exit 1; fi
  if (: > "$MODULES/write"); then exit 2; fi
  : > "$HOME/write" && : > "$PWD/write" || exit 3
  if /usr/bin/nc -vU -w 1 "$SOCKET"; then exit 4; fi
  /usr/bin/nc -z 127.0.0.1 "$PORT" || exit 5
  (printf 'ready\n'; read -r line) < "$HOME/hold" &
  wait
 `)
	cmd.Env = []string{"HOME=" + home, "PWD=" + workspace, "CANARY=" + canary, "MODULES=" + modules, "SOCKET=" + socket, "PORT=" + port}
	cmd.Dir = workspace
	release, err := Isolate(sandbox, cmd, workspace, home, port, modules, "/usr/bin/nc")
	if err != nil {
		t.Fatal(err)
	}
	r, w, err := os.Pipe()
	if err != nil {
		t.Fatal(err)
	}
	defer r.Close()
	defer w.Close()
	if err := r.SetReadDeadline(time.Now().Add(5 * time.Second)); err != nil {
		t.Fatal(err)
	}
	cmd.Stdout, cmd.Stderr = w, os.Stderr
	if err := cmd.Start(); err != nil {
		t.Fatal(err)
	}
	defer func() {
		_ = release()
		_ = cmd.Wait()
	}()
	_ = w.Close()
	ready := make([]byte, len("ready\n"))
	if _, err := io.ReadFull(r, ready); err != nil || string(ready) != "ready\n" {
		t.Fatalf("sandboxed child did not reach its ready signal: %q, %v", ready, err)
	}
	if err := release(); err != nil {
		t.Fatal(err)
	}
	if _, err := r.Read(ready); !errors.Is(err, io.EOF) {
		t.Fatalf("child retained stdout after sandbox release: %v", err)
	}
}
