//go:build (linux || darwin || windows) && (amd64 || arm64)

package agy

import (
	"encoding/json"
	"testing"
)

func TestSpentQuotaFailsTheTurn(t *testing.T) {
	plan := loadTestNativePlan(t)
	quota := `{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"\n⚠ Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 70h33m58s.\n"}}}}`
	got := adaptAgentLineWithPlan([]byte(quota), plan)
	if got.Forward != nil || len(got.Log) != 1 || got.Log[0].Kind != "notice" {
		t.Fatalf("quota line: %+v", got)
	}
	var notice struct {
		Severity, Title, Description string
		TurnFailed                   bool
	}
	if err := json.Unmarshal(got.Log[0].Payload, &notice); err != nil || !notice.TurnFailed || notice.Severity != "error" ||
		notice.Description != "⚠ Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 70h33m58s." {
		t.Fatalf("notice %s %v", got.Log[0].Payload, err)
	}
	quoted := `{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"The log says quota reached yesterday."}}}}`
	if got := adaptAgentLineWithPlan([]byte(quoted), plan); got.Forward != nil || len(got.Log) != 0 {
		t.Fatalf("a message mentioning a quota failed the turn: %+v", got)
	}
}
