package gateway

import (
	"os"
	"path/filepath"
	"testing"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/network"
	"tailscale.com/client/local"
)

// TestMain points Tailscale at a missing socket: gateways discover and pair peers in the
// background, and a test must never probe the developer's real tailnet. Tests run from an agent
// chat must not inherit its git identity, signing config or secrets either.
func TestMain(m *testing.M) {
	mesh.Tailscale = noTailscale()
	network.DropSharedEnv()
	os.Exit(m.Run())
}

func noTailscale() local.Client {
	return local.Client{UseSocketOnly: true, Socket: filepath.Join(os.TempDir(), "agentpack-test-no-tailscaled.sock")}
}
