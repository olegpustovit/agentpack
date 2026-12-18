package cache

import (
	"os"
	"os/exec"
	"path/filepath"
	"testing"

	"github.com/olegpustovit/agentpack/internal/native"
)

func TestMarketplaceWindowsRejectsReparse(t *testing.T) {
	root := t.TempDir()
	provider := filepath.Join(root, "demo")
	writePlugin(t, provider, "claude", "demo")
	writeTestFile(t, filepath.Join(root, ".claude-plugin/marketplace.json"), `{"plugins":[{"name":"demo","source":"./demo"}]}`)
	writeTestFile(t, filepath.Join(root, "assets", "safe.txt"), "catalog bytes")
	destination := t.TempDir()
	refuseUntouched := func(path string) {
		t.Helper()
		if err := native.MaterializeMarketplace(root, destination, []string{path}); err == nil {
			t.Fatalf("materialize accepted %s", path)
		}
		if entries, err := os.ReadDir(destination); err != nil || len(entries) != 0 {
			t.Fatalf("rejected overlay scratch contains %v (error %v)", entries, err)
		}
	}
	refuseUntouched(filepath.VolumeName(root) + "demo")
	refuseUntouched(provider)
	junction := filepath.Join(provider, "junction")
	output, err := exec.CommandContext(t.Context(), "cmd", "/c", "mklink", "/J", junction, filepath.Join(root, "assets")).CombinedOutput()
	if err != nil {
		if os.Getenv("AGENTPACK_TEST_PM_LINKED_MARKETPLACE") == "" {
			t.Skipf("junction unavailable: %v: %s", err, output)
		}
		t.Fatalf("create junction: %v: %s", err, output)
	}
	refuseUntouched("demo")
	if ok, err := materializeSinglePluginMarketplace(root); ok || err == nil || !hasMarketplaceManifest(root) {
		t.Fatalf("junction changed the catalog: %v, %v", ok, err)
	}
}
