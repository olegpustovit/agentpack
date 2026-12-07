//go:build !darwin && (!linux || (!amd64 && !arm64))

package crew

import (
	"errors"
	"os/exec"
)

var errUnsupportedIsolation = errors.New("crew isolation is unsupported on this platform")

const isolationSupported = false

func Sandbox() (string, error) { return "", errUnsupportedIsolation }

func Isolate(_ string, _ *exec.Cmd, _, _, _, _, _ string) (func() error, error) {
	return nil, errUnsupportedIsolation
}
