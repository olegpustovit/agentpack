package native

import (
	"fmt"
	"io"
	"time"
)

// BorrowedAgentToken carries only the access grant needed by a recipient. The
// lender keeps its refresh grant and remains responsible for renewing it.
type BorrowedAgentToken struct {
	Access           string
	Expires          time.Time
	AccountID, Email string
}

// AgentCredentialLoans holds the provider grants for one local sign-in round.
type AgentCredentialLoans struct{ tokens map[string]BorrowedAgentToken }

func (AgentCredentialLoans) Format(s fmt.State, _ rune) {
	_, _ = io.WriteString(s, "[agent credential loans]")
}

// AddLocal lends from a readable sign-in that passes its harness's validation.
func (l *AgentCredentialLoans) AddLocal(path string, valid func([]byte) bool, lend func([]byte) (string, BorrowedAgentToken, bool)) bool {
	local, readable, err := ReadAgentSignIn(path)
	if err != nil || !readable {
		return false
	}
	defer clear(local.data)
	if !local.Valid(valid) {
		return false
	}
	provider, token, ok := lend(local.data)
	if !ok {
		return false
	}
	if l.tokens == nil {
		l.tokens = make(map[string]BorrowedAgentToken)
	}
	l.tokens[provider] = token
	return true
}

// Deliver supplies a single provider approved by the recipient harness.
func (l AgentCredentialLoans) Deliver(provider string, use func(BorrowedAgentToken)) {
	if token, ok := l.tokens[provider]; ok {
		use(token)
	}
}
