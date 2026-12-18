//go:build (linux || darwin || windows) && (amd64 || arm64)

package cursor

import (
	"encoding/json"
	"testing"
)

func TestFailedModelRequestFailsTheTurn(t *testing.T) {
	plan, _ := loadTestCursorPlan(t)
	line := func(text string) []byte {
		data, _ := json.Marshal(map[string]any{"jsonrpc": "2.0", "method": "session/update", "params": map[string]any{"sessionId": "s",
			"update": map[string]any{"sessionUpdate": "agent_message_chunk", "content": map[string]string{"type": "text", "text": text}}}})
		return data
	}
	got := adaptAgentLineWithPlan(line("Moves landed; verifying imports.\n\nError: RetriableError: [unavailable] Error"), plan)
	if got.Forward != nil || len(got.Log) != 1 {
		t.Fatalf("failed run: %+v", got)
	}
	var notice struct {
		Description string
		TurnFailed  bool
	}
	if json.Unmarshal(got.Log[0].Payload, &notice); !notice.TurnFailed || notice.Description != "Error: RetriableError: [unavailable] Error" {
		t.Fatalf("notice %s", got.Log[0].Payload)
	}
	for _, text := range []string{"Fixed the \"Error: TypeError: x is undefined\" crash.", "Error: TypeError: x\nfixed it now."} {
		if got := adaptAgentLineWithPlan(line(text), plan); got.Forward != nil || len(got.Log) != 0 {
			t.Fatalf("%q failed the turn: %+v", text, got)
		}
	}
}
