//go:build amd64 || arm64

package native

import (
	"os"
	"path/filepath"
	"syscall"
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
	if pm.info.minor >= pmWindowsPathBytesABI {
		root := filepath.Join(t.TempDir(), syscall.UTF16ToString([]uint16{0xdcc0}))
		if err := os.Mkdir(root, 0o700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(root, "SKILL.md"), []byte("---\nname: native-path\n---\n"), 0o600); err != nil {
			t.Fatal(err)
		}
		got, err := pm.digest(root)
		if err != nil {
			t.Fatalf("digest Go Windows path %q: %v", root, err)
		}
		if want := pmDigestPrefix + "2122812f35d63561422cb847b8d67c5c406c5f13077aac38c9dadd5a509eb9cb"; got != want {
			t.Fatalf("digest Go Windows path = %s, want %s", got, want)
		}
	}
	if action, err := PeerArchiveEntry('2', "tools/run", "../README.md"); err != nil || action != PeerArchiveSymlink {
		t.Fatalf("Windows peer archive entry: %d, %v", action, err)
	}
	if action, err := PeerArchiveEntry('2', "tools/run", "C:README.md"); err != nil || action != PeerArchiveInvalidLink {
		t.Fatalf("Windows peer archive volume link: %d, %v", action, err)
	}
	t.Logf("PM DLL advertises Windows linked marketplace op %d (ABI %d.%d, caps %#x)", pmOpMaterializeWindowsLinks, pm.info.major, pm.info.minor, pm.info.caps)
}
