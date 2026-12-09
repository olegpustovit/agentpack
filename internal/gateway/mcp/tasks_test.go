package mcp

import (
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/acp"
	"github.com/olegpustovit/agentpack/internal/network"
)

func TestPromptSenderSurvivesTheQueueAndNamesTheChat(t *testing.T) {
	from := &acp.PromptFrom{Session: "session-a", Task: "t_0123456789abcdef", Kind: "ask"}
	input, err := network.PromptInputFromLog(network.QueuedPromptPayload(network.QueuedPrompt{ID: "q", Input: acp.PromptInput{Text: "hi", From: from}}))
	if err != nil || input.From == nil || *input.From != *from {
		t.Fatalf("%+v %v", input.From, err)
	}
	message := agentMessage{Task: from.Task, Kind: "ask", FromSession: "session-a", FromAgent: "claude", Text: "Review   auth.go"}
	if title := network.TitleFromPrompt(envelope(message)); title != "Review auth.go" {
		t.Fatal(title)
	}
	// A person cannot set a sender: the worker reads it only from the gateway's header.
	request := httptest.NewRequest("POST", "/conversation/prompt", strings.NewReader(`{"text":"hi","from":{"session":"x","task":"t"}}`))
	if prompt, _, ok := network.ReadPromptRequest(httptest.NewRecorder(), request); ok && prompt.From != nil {
		t.Fatalf("sender from the body: %+v", prompt.From)
	}
}

// A reply the asking agent is waiting for reaches it once: whole through the wait, then only as a note.
func TestReplyWaitsHandAnAnswerOverOnce(t *testing.T) {
	grace := replyWaitGrace
	replyWaitGrace = time.Millisecond
	t.Cleanup(func() { replyWaitGrace = grace })
	var waits replyWaits
	type queued struct {
		id    string
		taken bool
	}
	got := make(chan queued, 4)
	queue := func(id string) func(bool) { return func(taken bool) { got <- queued{id, taken} } }
	if waits.hold("t_free", queue("t_free")) {
		t.Fatal("held a reply nobody waits for")
	}
	waits.start([]string{"t_taken", "t_missed"})
	if !waits.hold("t_taken", queue("t_taken")) || !waits.hold("t_missed", queue("t_missed")) {
		t.Fatal("a waited reply was not held")
	}
	waits.end([]string{"t_taken", "t_missed"}, func(id string) bool { return id == "t_taken" })
	want := map[string]bool{"t_taken": true, "t_missed": false}
	for range 2 {
		select {
		case item := <-got:
			if taken, ok := want[item.id]; !ok || taken != item.taken {
				t.Fatalf("queued %+v", item)
			}
			delete(want, item.id)
		case <-time.After(5 * time.Second):
			t.Fatalf("never queued: %v", want)
		}
	}
}
