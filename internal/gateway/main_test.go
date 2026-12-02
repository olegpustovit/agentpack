package gateway

import (
	"os"
	"path/filepath"
	"testing"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"tailscale.com/client/local"
)

// TestMain points Tailscale at a missing socket: gateways discover and pair peers in the
// background, and a test must never probe the developer's real tailnet.
func TestMain(m *testing.M) {
	mesh.Tailscale = noTailscale()
	os.Exit(m.Run())
}

func noTailscale() local.Client {
	return local.Client{UseSocketOnly: true, Socket: filepath.Join(os.TempDir(), "agentpack-test-no-tailscaled.sock")}
}
