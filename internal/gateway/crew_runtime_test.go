package gateway

import (
	"encoding/json"
	"slices"
	"strings"
	"testing"

	"github.com/modelcontextprotocol/go-sdk/mcp"
	"github.com/olegpustovit/agentpack/internal/acp"
)

func TestCrewToolsAreVisibleOnlyInLinkedChats(t *testing.T) {
	h := newOAuthHarness(t)
	for _, linked := range []bool{false, true} {
		id := "session-unlinked"
		if linked {
			id = "session-linked"
		}
		token := chatFixture(t, h, id, "")
		if linked {
			if _, err := h.gateway.store.DB.Exec(`UPDATE sessions SET crew_link='{"thread_id":"thread","agent_id":"agent"}' WHERE id=?`, id); err != nil {
				t.Fatal(err)
			}
		}
		client := mcpClient(t, h, token)
		listed, err := client.ListTools(t.Context(), nil)
		if err != nil {
			t.Fatal(err)
		}
		if found := slices.ContainsFunc(listed.Tools, func(tool *mcp.Tool) bool { return tool.Name == "save_skill" }); found != linked {
			t.Fatalf("linked=%t save_skill=%t", linked, found)
		}
		if _, err := h.gateway.store.DB.Exec("UPDATE sessions SET code_mode=1 WHERE id=?", id); err != nil {
			t.Fatal(err)
		}
		listed, err = client.ListTools(t.Context(), nil)
		if err != nil {
			t.Fatal(err)
		}
		if found := slices.ContainsFunc(listed.Tools, func(tool *mcp.Tool) bool {
			return tool.Name == "execute" && strings.Contains(tool.Description, "save_skill(")
		}); found != linked {
			t.Fatalf("linked=%t execute has save_skill=%t", linked, found)
		}
	}
}

func TestCrewReplyUsesOnlyTheFinalParentMessageOfItsPrompt(t *testing.T) {
	reply := crewChatReply{queueID: "selected"}
	for _, entry := range []struct{ kind, payload string }{
		{"prompt", `{"queueId":"unrelated"}`},
		{"turn_end", `{"stopReason":"end_turn"}`},
		{"prompt", `{"queueId":"selected"}`},
		{"agent_message_chunk", `{"text":{"text":"Draft"}}`},
		{"tool_call", `{"title":"Checking"}`},
		{"agent_message_chunk", `{"text":{"text":"Child"},"_subagent":"helper"}`},
		{"agent_message_chunk", `{"text":{"text":"Final "}}`},
		{"agent_message_chunk", `{"text":{"text":"answer"}}`},
	} {
		if reply.apply(acp.LogEntry{Kind: entry.kind, Payload: json.RawMessage(entry.payload)}) {
			t.Fatalf("reply ended early at %s", entry.kind)
		}
	}
	if !reply.apply(acp.LogEntry{Kind: "turn_end", Payload: json.RawMessage(`{"stopReason":"end_turn"}`)}) || reply.failure != nil || reply.message.String() != "Final answer" {
		t.Fatalf("reply = %q, error = %v", reply.message.String(), reply.failure)
	}
}
