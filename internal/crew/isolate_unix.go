//go:build darwin || (linux && (amd64 || arm64))

package crew

import (
	"errors"
	"fmt"
	"os/exec"
	"path/filepath"
	"sync"
	"syscall"
)

// Sandbox selects the local confinement tool before any private turn state is created.
func Sandbox() (string, error) { return sandboxExecutable() }

// Isolate wraps the adapter with the platform policy. The adapter's verified module directory and
// the requested executables are the only runtime paths exposed outside the system allowlist.
func Isolate(sandbox string, cmd *exec.Cmd, workspace, home, mcpPort, modules, claude string) (func() error, error) {
	if cmd.Err != nil || cmd.Env == nil || !filepath.IsAbs(cmd.Path) || len(cmd.Args) == 0 {
		return nil, errors.New("crew adapter requires an absolute executable and private environment")
	}
	params := sandboxArgs(workspace, home, mcpPort, modules, []string{cmd.Path, claude})
	params, closePolicy, err := sandboxCommand(cmd, params)
	if err != nil {
		return nil, fmt.Errorf("prepare crew sandbox policy: %w", err)
	}
	cmd.Args = append(append(append([]string{sandbox}, params...), cmd.Path), cmd.Args[1:]...)
	cmd.Path = sandbox
	killGroup := isolateProcessGroup(cmd)
	return sync.OnceValue(func() error {
		err := killGroup()
		if closePolicy != nil {
			err = errors.Join(err, closePolicy())
		}
		return err
	}), nil
}

func isolateProcessGroup(cmd *exec.Cmd) func() error {
	cmd.SysProcAttr = &syscall.SysProcAttr{Setpgid: true}
	return func() error {
		if cmd.Process == nil {
			return nil
		}
		if err := syscall.Kill(-cmd.Process.Pid, syscall.SIGKILL); err != nil && !errors.Is(err, syscall.ESRCH) {
			return fmt.Errorf("stop crew process group: %w", err)
		}
		return nil
	}
}
