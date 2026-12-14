package integration

import (
	"os/exec"
	"testing"
	"unsafe"

	"golang.org/x/sys/windows"
)

func redirectBootstrapHome(t *testing.T, path, target string) string {
	t.Helper()
	if out, err := exec.CommandContext(t.Context(), "cmd.exe", "/d", "/c", "mklink", "/J", path, target).CombinedOutput(); err != nil {
		t.Fatalf("create test junction: %v %s", err, out)
	}
	return "reparse point"
}

func checkPrivateBootstrapPath(t *testing.T, path string, directory bool) {
	t.Helper()
	name, err := windows.UTF16PtrFromString(path)
	if err != nil {
		t.Fatal(err)
	}
	attributes, err := windows.GetFileAttributes(name)
	if err != nil || attributes&windows.FILE_ATTRIBUTE_REPARSE_POINT != 0 || (attributes&windows.FILE_ATTRIBUTE_DIRECTORY != 0) != directory {
		t.Fatalf("%s has unexpected attributes %#x (%v)", path, attributes, err)
	}
	security, err := windows.GetNamedSecurityInfo(path, windows.SE_FILE_OBJECT, windows.OWNER_SECURITY_INFORMATION|windows.DACL_SECURITY_INFORMATION)
	if err != nil {
		t.Fatal(err)
	}
	user, err := windows.GetCurrentProcessToken().GetTokenUser()
	if err != nil {
		t.Fatal(err)
	}
	owner, _, err := security.Owner()
	if err != nil || owner == nil || !owner.Equals(user.User.Sid) {
		t.Fatalf("%s is not owned by the current user: %v", path, err)
	}
	dacl, _, err := security.DACL()
	if err != nil || dacl == nil || dacl.AceCount != 1 {
		t.Fatalf("%s does not have a single private access entry: %v", path, err)
	}
	var ace *windows.ACCESS_ALLOWED_ACE
	if err := windows.GetAce(dacl, 0, &ace); err != nil {
		t.Fatal(err)
	}
	sid := (*windows.SID)(unsafe.Pointer(&ace.SidStart))
	const fileAllAccess = 0x1f01ff
	if ace.Header.AceType != windows.ACCESS_ALLOWED_ACE_TYPE || !sid.Equals(user.User.Sid) || ace.Mask != fileAllAccess {
		t.Fatalf("%s has an unexpected access entry", path)
	}
	if directory {
		control, _, err := security.Control()
		if err != nil || control&windows.SE_DACL_PROTECTED == 0 || ace.Header.AceFlags != windows.OBJECT_INHERIT_ACE|windows.CONTAINER_INHERIT_ACE {
			t.Fatalf("%s must have a protected, inheritable DACL: %v", path, err)
		}
	}
}
