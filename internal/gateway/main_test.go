package gateway

import (
	"context"
	"encoding/json"
	"fmt"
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
	// App integration tests use this executable as the detached app worker.
	if len(os.Args) > 1 && os.Args[1] == "session-worker" {
		var launch network.WorkerLaunch
		if err := json.NewDecoder(os.Stdin).Decode(&launch); err != nil || launch.App == nil {
			os.Exit(2)
		}
		code, err := network.RunWorker(context.Background(), os.Getenv("AGENTPACK_HOME"), "test", launch, func(id string) error {
			_, err := fmt.Fprintln(os.Stdout, id)
			return err
		})
		if err != nil {
			network.WriteWorkerStartupError(os.Stdout, err)
			os.Exit(1)
		}
		os.Exit(code)
	}
	mesh.Tailscale = noTailscale()
	network.DropSharedEnv()
	os.Exit(m.Run())
}

func noTailscale() local.Client {
	return local.Client{UseSocketOnly: true, Socket: filepath.Join(os.TempDir(), "agentpack-test-no-tailscaled.sock")}
}
