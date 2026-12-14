package native

import (
	"os"
	"path/filepath"
	"testing"

	"golang.org/x/sys/windows"
)

func TestWindowsMeshSecretKeyACL(t *testing.T) {
	home := t.TempDir()
	dir := filepath.Join(home, "vault-keys")
	if err := os.Mkdir(dir, 0700); err != nil {
		t.Fatal(err)
	}
	user, err := windows.GetCurrentProcessToken().GetTokenUser()
	if err != nil {
		t.Fatal(err)
	}
	setACL := func(path, entries string) {
		t.Helper()
		sd, err := windows.SecurityDescriptorFromString("D:P(A;;FA;;;" + user.User.Sid.String() + ")" + entries)
		if err != nil {
			t.Fatal(err)
		}
		dacl, _, err := sd.DACL()
		if err != nil {
			t.Fatal(err)
		}
		if err := windows.SetNamedSecurityInfo(path, windows.SE_FILE_OBJECT, windows.OWNER_SECURITY_INFORMATION|windows.DACL_SECURITY_INFORMATION|windows.PROTECTED_DACL_SECURITY_INFORMATION, user.User.Sid, nil, dacl, nil); err != nil {
			t.Fatal(err)
		}
	}
	setACL(dir, "")
	path := filepath.Join(dir, meshKeyFilename)
	key := [32]byte{17}
	if err := os.WriteFile(path, key[:], 0600); err != nil {
		t.Fatal(err)
	}
	setACL(path, "")
	if got, err := LoadMeshSecretKey(home); err != nil || got == nil || *got != key {
		t.Fatalf("read private fake key: %v", err)
	}
	for _, target := range []string{path, dir} {
		setACL(target, "(A;;FR;;;WD)")
		if got, err := LoadMeshSecretKey(home); err == nil || got != nil {
			t.Fatal("accepted an ACL granting access to everyone")
		}
		setACL(target, "")
	}
}
