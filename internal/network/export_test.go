package network

import (
	"encoding/json"
	"os"
	"path/filepath"
	"testing"
)

// CrewOriginRelay is the gated chat tools relay of one Crew chat, for the external transport test.
type CrewOriginRelay struct {
	URL, Token, secret string
	session            *ConversationSession
}

// StartCrewOriginRelay starts the relay for chat in home, attesting calls to gateway while attempt is prompting.
func StartCrewOriginRelay(t testing.TB, home, chat, gateway, secret, attempt string) CrewOriginRelay {
	t.Helper()
	data, err := json.Marshal(NodeRecord{Address: gateway, Secret: secret})
	if err == nil {
		err = os.MkdirAll(filepath.Dir(ChatToolsTokenPath(home, chat)), 0o700)
	}
	if err == nil {
		err = os.WriteFile(filepath.Join(home, "network", "node.json"), data, 0o600)
	}
	if err != nil {
		t.Fatal(err)
	}
	cs := NewConversationSession(nil, nil)
	cs.crewAttempt, cs.crewPrompting, cs.delivering = attempt, true, 1
	tools := newChatTools(home, chat, func(string) string {
		t.Error("gated relay fell back to the legacy attestation")
		return ""
	}, func(token, capability string) string { return cs.crewOriginProof(secret, token, capability) })
	if tools.Close == nil {
		t.Fatal("start gated chat tools relay")
	}
	t.Cleanup(tools.Close)
	return CrewOriginRelay{URL: tools.URL, Token: tools.token, secret: secret, session: cs}
}

// Advance starts the next Crew turn.
func (r CrewOriginRelay) Advance(attempt string) {
	r.session.mu.Lock()
	r.session.crewAttempt = attempt
	r.session.mu.Unlock()
}

// Capability is what the agent attaches to a tool call made during attempt.
func (r CrewOriginRelay) Capability(attempt string) string {
	return crewOriginCapability(r.secret, r.Token, attempt)
}

// Proof is what the gateway receives for a call the relay attests to attempt.
func (r CrewOriginRelay) Proof(attempt string) string {
	return signCrewDelivery(r.secret, r.Token, attempt)
}

const CrewDeliveryHeader, CrewOriginKey, CrewToolDenied = crewDeliveryHeader, crewOriginKey, crewToolDenied
