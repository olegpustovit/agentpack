package opencode

import (
	"os"
	"path/filepath"
	"testing"
	"time"
	"unsafe"

	"github.com/olegpustovit/agentpack/internal/native"
	"golang.org/x/sys/windows"
)

func TestBorrowRestrictsCredentialACL(t *testing.T) {
	t.Setenv("XDG_DATA_HOME", t.TempDir())
	path := filepath.Join(t.TempDir(), "fixture.json")
	if err := os.WriteFile(path, []byte("{}"), 0o600); err != nil {
		t.Fatal(err)
	}
	var loans native.AgentCredentialLoans
	loans.AddLocal(path, nil, func([]byte) (string, native.BorrowedAgentToken, bool) {
		return "xai", native.BorrowedAgentToken{Access: "test-token", Expires: time.Now().Add(time.Hour)}, true
	})
	if wrote, err := Borrow(t.Context(), loans); err != nil || !wrote {
		t.Fatalf("Borrow = %v, %v", wrote, err)
	}
	security, err := windows.GetNamedSecurityInfo(CredentialFile(), windows.SE_FILE_OBJECT, windows.DACL_SECURITY_INFORMATION)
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
	user, err := windows.GetCurrentProcessToken().GetTokenUser()
	if err != nil {
		t.Fatal(err)
	}
	sid := (*windows.SID)(unsafe.Pointer(&ace.SidStart))
	if ace.Header.AceType != windows.ACCESS_ALLOWED_ACE_TYPE || !sid.Equals(user.User.Sid) {
		t.Fatalf("credential ACL must grant access to the current user: %s", security.String())
	}
}
