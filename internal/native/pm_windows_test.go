//go:build amd64 || arm64

package native

import (
	"os"
	"testing"
)

func TestPMWindowsLinkedMarketplaceABI(t *testing.T) {
	if os.Getenv("AGENTPACK_TEST_PM_LINKED_MARKETPLACE") != "native" {
		t.Skip("requires Windows PM release qualification")
	}
	path := os.Getenv("AGENTPACK_LIB_PM")
	if path == "" {
		t.Fatal("requires the built PM DLL")
	}
	pm, err := loadPM(path)
	if err != nil {
		t.Fatal(err)
	}
	defer pm.unload()
	if pm.info.caps&(1<<(pmOpMaterializeWindowsLinks-1)) == 0 {
		t.Fatalf("PM DLL lacks Windows linked marketplace op %d (caps %#x)", pmOpMaterializeWindowsLinks, pm.info.caps)
	}
	checkArchiveEntry(t)
	if action, ok := PeerArchiveEntry('2', "tools/run", "../README.md"); !ok || action != PeerArchiveSymlink {
		t.Fatalf("Windows peer archive entry: %d, %t", action, ok)
	}
	if action, ok := PeerArchiveEntry('2', "tools/run", "C:README.md"); !ok || action != PeerArchiveInvalidLink {
		t.Fatalf("Windows peer archive volume link: %d, %t", action, ok)
	}
	t.Logf("PM DLL advertises Windows linked marketplace op %d (ABI %d.%d, caps %#x)", pmOpMaterializeWindowsLinks, pm.info.major, pm.info.minor, pm.info.caps)
}
