//go:build !windows

package network

import (
	"os"
	"testing"

	"github.com/olegpustovit/agentpack/internal/paths"
)

// TestMain keeps the developer's real agent sign-ins out of reach of every test here.
func TestMain(m *testing.M) {
	os.Exit(paths.RunIsolated(m))
}
