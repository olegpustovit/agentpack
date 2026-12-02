//go:build linux || darwin

package network

import (
	"os/exec"
	"syscall"
)

func shellCommand(script string) *exec.Cmd {
	shell, err := exec.LookPath("bash")
	if err != nil {
		shell = "sh"
	}
	return exec.Command(shell, "-c", script)
}

func startShell(cmd *exec.Cmd) (func(), error) {
	cmd.SysProcAttr = &syscall.SysProcAttr{Setsid: true}
	if err := cmd.Start(); err != nil {
		return nil, err
	}
	return func() { _ = syscall.Kill(-cmd.Process.Pid, syscall.SIGKILL) }, nil
}
