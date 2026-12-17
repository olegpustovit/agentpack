package cache

import (
	"os"
	"testing"

	"github.com/olegpustovit/agentpack/internal/paths"
)

func TestMain(m *testing.M) {
	paths.ClearGitLocalEnv()
	os.Exit(m.Run())
}
