//go:build amd64 || arm64

package crew

import (
	"encoding/binary"
	"errors"
	"os"
	"os/exec"
	"runtime"
	"strconv"
	"strings"

	"golang.org/x/net/bpf"
	"golang.org/x/sys/unix"
)

const isolationSupported = true

func sandboxExecutable() (string, error) {
	path, err := exec.LookPath("bwrap")
	if err != nil {
		return "", errors.New("crew isolation requires bwrap on PATH; install the bubblewrap package")
	}
	return path, nil
}

func sandboxArgs(workspace, home, _ string, readDir string, executables []string) []string {
	// Start with an empty root. In particular, /run, /tmp, /etc and the host home are not mounted.
	args := []string{"--unshare-all", "--unshare-user", "--share-net", "--die-with-parent", "--new-session", "--cap-drop", "ALL", "--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp"}
	for _, path := range []string{
		"/lib", "/lib64", "/usr/lib", "/usr/lib64", "/usr/share/zoneinfo", "/usr/share/ca-certificates", "/etc/ssl/certs", "/etc/ld.so.cache",
		"/etc/resolv.conf", "/etc/hosts", "/etc/nsswitch.conf",
	} {
		args = append(args, "--ro-bind-try", path, path)
	}
	for _, path := range executables {
		if strings.HasPrefix(path, "/nix/store/") {
			args = append(args, "--ro-bind", "/nix/store", "/nix/store")
			break
		}
	}
	args = append(args, "--ro-bind", readDir, readDir)
	for _, path := range executables {
		args = append(args, "--ro-bind", path, path)
	}
	return append(args, "--bind", workspace, workspace, "--bind", home, home, "--remount-ro", "/", "--chdir", workspace)
}

func sandboxCommand(cmd *exec.Cmd, args []string) ([]string, func() error, error) {
	// A shared network namespace also shares abstract Unix sockets. Allow only IP sockets and
	// in-process socketpairs, and prevent alternate syscall ABIs or io_uring from bypassing this rule.
	// Nested user namespaces are refused here rather than with --disable-userns, which needs
	// Bubblewrap 0.8 (Ubuntu 22.04 ships 0.6). clone3 hides its flags, so it reports ENOSYS
	// and libc falls back to clone.
	var arch uint32
	switch runtime.GOARCH {
	case "amd64":
		arch = unix.AUDIT_ARCH_X86_64
	case "arm64":
		arch = unix.AUDIT_ARCH_AARCH64
	}
	raw, err := bpf.Assemble([]bpf.Instruction{
		bpf.LoadAbsolute{Off: 4, Size: 4}, // seccomp_data.arch
		bpf.JumpIf{Cond: bpf.JumpNotEqual, Val: arch, SkipTrue: 10},
		bpf.LoadAbsolute{Off: 0, Size: 4},                                   // seccomp_data.nr
		bpf.JumpIf{Cond: bpf.JumpGreaterOrEqual, Val: 1 << 30, SkipTrue: 8}, // x32 ABI
		bpf.JumpIf{Cond: bpf.JumpEqual, Val: unix.SYS_IO_URING_SETUP, SkipTrue: 7},
		bpf.JumpIf{Cond: bpf.JumpEqual, Val: unix.SYS_CLONE3, SkipTrue: 6},
		bpf.JumpIf{Cond: bpf.JumpEqual, Val: unix.SYS_UNSHARE, SkipTrue: 6},
		bpf.JumpIf{Cond: bpf.JumpEqual, Val: unix.SYS_CLONE, SkipTrue: 5},
		bpf.JumpIf{Cond: bpf.JumpNotEqual, Val: unix.SYS_SOCKET, SkipTrue: 6},
		bpf.LoadAbsolute{Off: 16, Size: 4}, // seccomp_data.args[0], the socket family
		bpf.JumpIf{Cond: bpf.JumpEqual, Val: unix.AF_INET, SkipTrue: 4},
		bpf.JumpIf{Cond: bpf.JumpEqual, Val: unix.AF_INET6, SkipTrue: 3},
		bpf.RetConstant{Val: unix.SECCOMP_RET_ERRNO | uint32(unix.ENOSYS)},
		bpf.LoadAbsolute{Off: 16, Size: 4}, // seccomp_data.args[0], the clone or unshare flags
		bpf.JumpIf{Cond: bpf.JumpBitsSet, Val: unix.CLONE_NEWUSER, SkipTrue: 1},
		bpf.RetConstant{Val: unix.SECCOMP_RET_ALLOW},
		bpf.RetConstant{Val: unix.SECCOMP_RET_ERRNO | uint32(unix.EPERM)},
	})
	if err != nil {
		return nil, nil, err
	}
	r, w, err := os.Pipe()
	if err != nil {
		return nil, nil, err
	}
	writeErr := binary.Write(w, binary.NativeEndian, raw)
	if err := errors.Join(writeErr, w.Close()); err != nil {
		_ = r.Close()
		return nil, nil, err
	}
	fd := strconv.Itoa(3 + len(cmd.ExtraFiles))
	cmd.ExtraFiles = append(cmd.ExtraFiles, r)
	return append(args, "--seccomp", fd, "--"), r.Close, nil
}
