//go:build windows

package paths

import (
	"os"
	"path/filepath"
	"runtime"
	"testing"
	"unsafe"

	"golang.org/x/sys/windows"
)

func TestOwnedPrivateDirectoryWithAdministratorsDefaultOwner(t *testing.T) {
	if !windows.GetCurrentProcessToken().IsElevated() {
		t.Skip("requires an elevated token to set the Administrators default owner")
	}
	root := t.TempDir()
	var process, impersonation windows.Token
	if err := windows.OpenProcessToken(windows.CurrentProcess(), windows.TOKEN_DUPLICATE, &process); err != nil {
		t.Fatal(err)
	}
	defer process.Close()
	if err := windows.DuplicateTokenEx(process, windows.TOKEN_ADJUST_DEFAULT|windows.TOKEN_IMPERSONATE, nil, windows.SecurityImpersonation, windows.TokenImpersonation, &impersonation); err != nil {
		t.Fatal(err)
	}
	defer impersonation.Close()
	admins, err := windows.CreateWellKnownSid(windows.WinBuiltinAdministratorsSid)
	if err != nil {
		t.Fatal(err)
	}
	if err := windows.SetTokenInformation(impersonation, windows.TokenOwner, (*byte)(unsafe.Pointer(&admins)), uint32(unsafe.Sizeof(admins))); err != nil {
		t.Fatal(err)
	}
	runtime.LockOSThread()
	if err := windows.SetThreadToken(nil, impersonation); err != nil {
		runtime.UnlockOSThread()
		t.Fatal(err)
	}
	defer func() {
		if err := windows.RevertToSelf(); err != nil {
			t.Fatal(err)
		}
		runtime.UnlockOSThread()
	}()

	foreign := filepath.Join(root, "administrators-owned")
	if err := EnsurePrivateDirectory(foreign); err != nil {
		t.Fatal(err)
	}
	security, err := windows.GetNamedSecurityInfo(foreign, windows.SE_FILE_OBJECT, windows.OWNER_SECURITY_INFORMATION)
	if err != nil {
		t.Fatal(err)
	}
	if owner, _, err := security.Owner(); err != nil || !owner.Equals(admins) {
		t.Fatalf("test directory owner = %v, want Administrators (%v)", owner, err)
	}
	if err := EnsureOwnedPrivateDirectory(foreign); err == nil {
		t.Fatal("accepted an existing Administrators-owned directory")
	}

	private := filepath.Join(root, "user-owned")
	if err := EnsureOwnedPrivateDirectory(private); err != nil {
		t.Fatal(err)
	}
	if err := checkStagingRoot(private); err != nil {
		t.Fatal(err)
	}
}

func TestPrivateDirectoryProtectsInheritedCredentials(t *testing.T) {
	path := filepath.Join(t.TempDir(), "private")
	if err := EnsurePrivateDirectory(path); err != nil {
		t.Fatal(err)
	}
	credential := filepath.Join(path, "credential.json")
	if err := os.WriteFile(credential, []byte("secret"), 0600); err != nil {
		t.Fatal(err)
	}
	user, err := windows.GetCurrentProcessToken().GetTokenUser()
	if err != nil {
		t.Fatal(err)
	}
	for _, path := range []string{path, credential} {
		security, err := windows.GetNamedSecurityInfo(path, windows.SE_FILE_OBJECT, windows.DACL_SECURITY_INFORMATION)
		if err != nil {
			t.Fatal(err)
		}
		dacl, _, err := security.DACL()
		if err != nil || dacl == nil || dacl.AceCount != 1 {
			t.Fatalf("credential ACL must contain one user grant: %s (%v)", security.String(), err)
		}
		var ace *windows.ACCESS_ALLOWED_ACE
		if err := windows.GetAce(dacl, 0, &ace); err != nil {
			t.Fatal(err)
		}
		sid := (*windows.SID)(unsafe.Pointer(&ace.SidStart))
		if ace.Header.AceType != windows.ACCESS_ALLOWED_ACE_TYPE || !sid.Equals(user.User.Sid) {
			t.Fatalf("credential ACL grants more than current user: %s", security.String())
		}
	}
}
