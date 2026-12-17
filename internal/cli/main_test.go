package cli

import (
	"os"
	"path/filepath"
	"testing"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/paths"
	"tailscale.com/client/local"
)

func setTestStagingRoot(t testing.TB, root string) {
	t.Helper()
	t.Setenv("AGENTPACK_STAGING_ROOT", root)
	t.Cleanup(func() {
		if err := paths.ReleaseStagingSelections(root); err != nil {
			t.Error(err)
		}
	})
}

// TestMain gives the package its own home and AGENTPACK_HOME, so a test never writes diagnostics,
// state or caches into the developer's real home or reaches their agent sign-ins.
func TestMain(m *testing.M) {
	// Gateways started by tests discover and pair peers in the background; never the real tailnet.
	mesh.Tailscale = local.Client{UseSocketOnly: true, Socket: filepath.Join(os.TempDir(), "agentpack-test-no-tailscaled.sock")}
	os.Exit(paths.RunIsolated(m))
}
