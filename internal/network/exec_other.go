//go:build !linux && !darwin && !windows

package network

import (
	"errors"
	"os/exec"
)

func shellCommand(script string) *exec.Cmd { return exec.Command("sh", "-c", script) }

func startShell(*exec.Cmd) (func(), error) {
	return nil, errors.New("sh is unsupported on this platform")
}
