package native

import (
	"crypto/sha256"
	"fmt"
	"path/filepath"
	"testing"
	"unsafe"

	"golang.org/x/sys/windows"
)

func TestGitIdentityDeliveryUsesPrivateWindowsHome(t *testing.T) {
	const syntheticKey = "fixture-not-a-real-key"
	home := t.TempDir()
	delivery := GitIdentityDelivery{sshKey: syntheticKey, sshPub: "fixture-public-key"}
	if _, err := delivery.PrepareEnvironment(home, "fixture", "Work", "work@example.test", nil); err != nil {
		t.Fatal(err)
	}
	user, err := windows.GetCurrentProcessToken().GetTokenUser()
	if err != nil {
		t.Fatal(err)
	}
	root := filepath.Join(home, "git-identities")
	identity := filepath.Join(root, "fixture")
	dir := filepath.Join(identity, fmt.Sprintf("%x", sha256.Sum256([]byte(syntheticKey))))
	for _, path := range []string{root, identity, dir, filepath.Join(dir, "id_ed25519")} {
		sd, err := windows.GetNamedSecurityInfo(path, windows.SE_FILE_OBJECT, windows.OWNER_SECURITY_INFORMATION|windows.DACL_SECURITY_INFORMATION)
		if err != nil {
			t.Fatal(err)
		}
		dacl, _, err := sd.DACL()
		if err != nil || dacl == nil || dacl.AceCount != 1 {
			t.Fatalf("expected one access grant for %s: %v", path, err)
		}
		var ace *windows.ACCESS_ALLOWED_ACE
		if err := windows.GetAce(dacl, 0, &ace); err != nil {
			t.Fatal(err)
		}
		sid := (*windows.SID)(unsafe.Pointer(&ace.SidStart))
		if ace.Header.AceType != windows.ACCESS_ALLOWED_ACE_TYPE || !sid.Equals(user.User.Sid) {
			t.Fatalf("key path is accessible to another principal: %s", path)
		}
		if path != filepath.Join(dir, "id_ed25519") {
			owner, _, err := sd.Owner()
			if err != nil || !owner.Equals(user.User.Sid) {
				t.Fatalf("key directory is not owned by the current user: %s", path)
			}
		}
	}
}
