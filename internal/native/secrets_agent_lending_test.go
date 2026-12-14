package native

import (
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"testing"
)

func TestAgentCredentialLoansGateLocalDelivery(t *testing.T) {
	const access = "fixture-access"
	path := filepath.Join(t.TempDir(), "auth.json")
	if err := os.WriteFile(path, []byte("{}"), 0o600); err != nil {
		t.Fatal(err)
	}
	var loans AgentCredentialLoans
	lend := func([]byte) (string, BorrowedAgentToken, bool) {
		return "openai", BorrowedAgentToken{Access: access}, true
	}
	if loans.AddLocal(path, func([]byte) bool { return false }, func([]byte) (string, BorrowedAgentToken, bool) {
		t.Fatal("invalid lender reached token projection")
		return "", BorrowedAgentToken{}, false
	}) || loans.AddLocal(path+".missing", nil, lend) {
		t.Fatal("unapproved source lent a credential")
	}
	if !loans.AddLocal(path, nil, lend) {
		t.Fatal("approved source did not lend")
	}
	blob, err := json.Marshal(loans)
	if err != nil || string(blob) != "{}" || fmt.Sprintf("%#v", loans) != "[agent credential loans]" {
		t.Fatal("gateway loan is visible in JSON or diagnostics")
	}
	loans.Deliver("xai", func(BorrowedAgentToken) { t.Fatal("grant reached a different provider") })
	var delivered string
	loans.Deliver("openai", func(token BorrowedAgentToken) { delivered = token.Access })
	if delivered != access {
		t.Fatal("approved provider did not receive its access grant")
	}
}
