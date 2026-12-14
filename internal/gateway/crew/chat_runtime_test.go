package crew

import (
	"encoding/json"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/acp"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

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

func TestCrewReplyRereadsMessageRowsThatGrewAfterFirstRead(t *testing.T) {
	service, _, _, _, _ := fixture(t, 1)
	runtime := ChatRuntime{Store: service.store}
	insert := func(seq int64, kind, payload string) {
		t.Helper()
		body := network.MustRawJSON(acp.LogEntry{Seq: seq, Kind: kind, Payload: json.RawMessage(payload)})
		if _, err := service.store.DB.Exec("INSERT INTO conversation_events(session_id,seq,body) VALUES ('s',?,?) ON CONFLICT(session_id,seq) DO UPDATE SET body=excluded.body", seq, string(body)); err != nil {
			t.Fatal(err)
		}
	}
	insert(1, "prompt", `{"queueId":"q"}`)
	insert(2, "agent_message_chunk", `{"text":{"text":"Online:"}}`)
	// The store coalesced later chunks into the same row before the turn ended.
	insert(2, "agent_message_chunk", `{"text":{"text":"Online: all five machines on .263"}}`)
	insert(3, "turn_end", `{"stopReason":"end_turn"}`)
	if got := runtime.finalCrewReply(t.Context(), "s", "q", 0); got.message.String() != "Online: all five machines on .263" || got.failure != nil {
		t.Fatalf("reply = %q, %v", got.message.String(), got.failure)
	}
}

func TestCrewWakeReplyReachesThread(t *testing.T) {
	service, _, _, _, _ := fixture(t, 1)
	runtime := ChatRuntime{Store: service.store}
	ctx := t.Context()
	check := func(err error) {
		t.Helper()
		if err != nil {
			t.Fatal(err)
		}
	}
	agent, err := service.store.SaveCrewAgent(ctx, "owner", state.CrewAgent{Name: "Pip"})
	check(err)
	thread, err := service.store.SaveCrewThread(ctx, "owner", state.CrewThread{}, []string{agent.ID})
	check(err)
	link := session.CrewLink{ThreadID: thread.ID, AgentID: agent.ID, TurnChat: true}
	check(session.UpsertSession(ctx, service.store.DB, session.SessionInfo{ID: "session-crew", Harness: "claude", Transport: "acp", CrewLink: &link}))
	log, err := network.NewConversationLog(ctx, service.store, "session-crew", func(err error) { t.Error(err) }, nil)
	check(err)
	defer log.Close()
	turn := func(queue, text string, end bool) {
		log.Append("prompt", 1, json.RawMessage(`{"queueId":"`+queue+`"}`))
		log.Append("agent_message_chunk", 2, json.RawMessage(`{"text":{"text":"`+text+`"}}`))
		if end {
			log.Append("turn_end", 3, json.RawMessage(`{"stopReason":"end_turn"}`))
		}
		check(log.Flush())
	}
	messages := func() []string {
		items, _, err := service.store.CrewItems(ctx, "owner", thread.ID, 0, 50)
		check(err)
		var out []string
		for _, item := range items {
			if item.AuthorKind == "agent" {
				out = append(out, string(item.Body))
			}
		}
		return out
	}
	seen := map[string]int64{}
	turn("crew-abc", "Spun up a helper", true) // A crew turn's reply is posted by its turn, not the relay.
	turn("t_1-r-1", "Helper found Hermes", true)
	turn("t_2-r-1", "Still work", false)
	check(runtime.relayCrewWakesOnce(ctx, seen))
	check(runtime.relayCrewWakesOnce(ctx, map[string]int64{})) // A restarted gateway rereads without duplicating.
	if got := messages(); len(got) != 1 || !strings.Contains(got[0], "Helper found Hermes") {
		t.Fatalf("thread agent messages = %q", got)
	}
	log.Append("turn_end", 3, json.RawMessage(`{"stopReason":"end_turn"}`))
	check(log.Flush())
	check(runtime.relayCrewWakesOnce(ctx, seen))
	if got := messages(); len(got) != 2 || !strings.Contains(got[1], "Still work") {
		t.Fatalf("unfinished turn was not posted once it ended: %q", got)
	}
	// A builder reply steered into a running crew turn is answered by that turn's own final reply, which the
	// turn posts. The relay must not post it again, even when it reads the turn across several passes.
	log.Append("prompt", 1, json.RawMessage(`{"queueId":"crew-eta"}`))
	log.Append("agent_message_chunk", 2, json.RawMessage(`{"text":{"text":"Checking"}}`))
	check(log.Flush())
	check(runtime.relayCrewWakesOnce(ctx, seen))
	log.Append("prompt", 1, json.RawMessage(`{"queueId":"t_3-r-1"}`))
	log.Append("agent_message_chunk", 2, json.RawMessage(`{"text":{"text":"ETA 4-8 minutes"}}`))
	check(log.Flush())
	check(runtime.relayCrewWakesOnce(ctx, seen))
	log.Append("turn_end", 3, json.RawMessage(`{"stopReason":"end_turn"}`))
	check(log.Flush())
	check(runtime.relayCrewWakesOnce(ctx, seen))
	check(runtime.relayCrewWakesOnce(ctx, map[string]int64{}))
	// The same text in a later, separate builder turn is a distinct result and is posted.
	turn("t_4-r-1", "ETA 4-8 minutes", true)
	check(runtime.relayCrewWakesOnce(ctx, seen))
	if got := messages(); len(got) != 3 || !strings.Contains(got[2], "ETA 4-8 minutes") {
		t.Fatalf("thread agent messages = %q", got)
	}
}
