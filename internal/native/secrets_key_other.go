//go:build !linux && !darwin && !windows

package native

import (
	"errors"
	"os"
)

func openMeshSecretKey(string) (*os.File, error) {
	return nil, errors.New("mesh secret key files are unsupported on this platform")
}
