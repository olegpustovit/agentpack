package gateway

import (
	"os"
	"path/filepath"
	"testing"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/paths"
	"tailscale.com/client/local"
)

// TestMain points Tailscale at a missing socket: gateways discover and pair peers in the
// background, and a test must never probe the developer's real tailnet. Tests run from an agent
// chat must not inherit its git identity, signing config or secrets either, nor reach the
// developer's real agent sign-ins.
func TestMain(m *testing.M) {
	mesh.Tailscale = noTailscale()
	network.DropSharedEnv()
	os.Exit(paths.RunIsolated(m))
}

func noTailscale() local.Client {
	return local.Client{UseSocketOnly: true, Socket: filepath.Join(os.TempDir(), "agentpack-test-no-tailscaled.sock")}
}
