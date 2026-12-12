package network

import (
	"context"
	"errors"
	"runtime"
	"strings"
	"testing"
	"time"

	sdkacp "github.com/coder/acp-go-sdk"
	"github.com/olegpustovit/agentpack/internal/acp"
)

func replyTurn(text string) fakeTurn {
	return fakeTurn{entries: []acp.LogEntry{entry("agent_message_chunk", map[string]any{"text": map[string]string{"text": text}})}}
}

// A turn that ends on the agent's connection error is retried after a delay; a reply that only
// mentions networking is not, and a turn sent meanwhile drops the pending retry.
func TestNetworkDropRetriesTheTurn(t *testing.T) {
	session, agent := newFakeAgentSession(t)
	scheduled := make(chan func(), 4)
	session.after = func(_ time.Duration, run func()) { scheduled <- run }
	if _, _, err := session.Submit(context.Background(), acp.PromptInput{Text: "fix it"}, false); err != nil {
		t.Fatal(err)
	}
	agent.nextPrompt(t)
	agent.turns <- replyTurn("Working on it.\nAPI Error: Connection error.")
	retry := <-scheduled
	waitReleased(session) // the real retry fires 30 s later, long after the turn loop lets go
	retry()
	if input := agent.nextPrompt(t); input.Text != networkRetryPrompt {
		t.Fatalf("retried with %q", input.Text)
	}
	agent.turns <- replyTurn("Fixed the ECONNRESET handling in client.go.")
	select {
	case <-scheduled:
		t.Fatal("a reply about networking was retried")
	case <-time.After(50 * time.Millisecond):
	}
	// A drop, then the person's own message before the retry is due.
	if _, _, err := session.Submit(context.Background(), acp.PromptInput{Text: "again"}, false); err != nil {
		t.Fatal(err)
	}
	agent.nextPrompt(t)
	agent.turns <- replyTurn("stream disconnected before completion: error sending request")
	stale := <-scheduled
	if _, _, err := session.Submit(context.Background(), acp.PromptInput{Text: "mine"}, false); err != nil {
		t.Fatal(err)
	}
	agent.nextPrompt(t)
	agent.turns <- replyTurn("done")
	stale()
	select {
	case input := <-agent.prompts:
		t.Fatalf("stale retry sent %q", input.Text)
	case <-time.After(50 * time.Millisecond):
	}
	var notices int
	for _, logged := range session.Log.Snapshot() {
		if logged.Kind == "notice" && strings.Contains(string(logged.Payload), "Lost the connection") {
			notices++
		}
	}
	if notices != 2 {
		t.Fatalf("%d retry notices", notices)
	}
}

// A subagent's reply, usage and turn end belong to the subagent: its connection error neither
// retries the chat's turn nor changes the chat's usage or stop reason.
func TestSubagentOutputDoesNotDriveTheChat(t *testing.T) {
	session, agent := newFakeAgentSession(t)
	scheduled := make(chan func(), 4)
	session.after = func(_ time.Duration, run func()) { scheduled <- run }
	if _, _, err := session.Submit(context.Background(), acp.PromptInput{Text: "fix it"}, false); err != nil {
		t.Fatal(err)
	}
	agent.nextPrompt(t)
	child := func(kind string, fields map[string]any) acp.LogEntry {
		fields["_subagent"] = "child-1"
		return entry(kind, fields)
	}
	agent.turns <- fakeTurn{entries: []acp.LogEntry{
		entry("agent_message_chunk", map[string]any{"text": map[string]string{"text": "Done."}}),
		child("agent_message_chunk", map[string]any{"text": map[string]string{"text": "\nAPI Error: Connection error."}}),
		child("usage_update", map[string]any{"used": 99, "cost": map[string]any{"amount": 9.0, "currency": "USD"}}),
	}}
	waitConversationState(t, session, "idle")
	select {
	case <-scheduled:
		t.Fatal("a subagent's connection error retried the chat's turn")
	case <-time.After(50 * time.Millisecond):
	}
	session.mu.Lock()
	used, cost, text := session.usageUsed, session.usageCost, string(session.turnText)
	session.mu.Unlock()
	if used != 0 || cost != 0 || text != "Done." {
		t.Fatalf("chat usage %d/%v and reply %q took the subagent's", used, cost, text)
	}
}

func waitReleased(session *ConversationSession) {
	session.mu.Lock()
	for session.running {
		session.mu.Unlock()
		runtime.Gosched()
		session.mu.Lock()
	}
	session.mu.Unlock()
}

// An agent whose Claude Code process was killed answers every later prompt with Resource not found:
// the chat stops sending to it and asks the worker for a new agent, keeping the queued prompt.
func TestLostAgentSessionIsReplaced(t *testing.T) {
	session, agent := newFakeAgentSession(t)
	lost := make(chan struct{}, 4)
	session.agentLost = func(bool) { lost <- struct{}{} }
	if _, _, err := session.Submit(context.Background(), acp.PromptInput{Text: "work"}, false); err != nil {
		t.Fatal(err)
	}
	agent.nextPrompt(t)
	if _, _, err := session.Submit(context.Background(), acp.PromptInput{Text: "queued"}, false); err != nil {
		t.Fatal(err)
	}
	agent.turns <- fakeTurn{err: &sdkacp.RequestError{Code: -32002, Message: "Resource not found"}}
	select {
	case <-lost:
	case <-time.After(2 * time.Second):
		t.Fatal("the lost agent was not replaced")
	}
	waitReleased(session)
	select {
	case input := <-agent.prompts:
		t.Fatalf("sent %q to the lost agent", input.Text)
	default:
	}
	session.mu.Lock()
	defer session.mu.Unlock()
	if !session.agentExited || len(session.Queue) != 1 {
		t.Fatalf("exited=%v queue=%d", session.agentExited, len(session.Queue))
	}
}

func TestLostAgentSession(t *testing.T) {
	for _, c := range []struct {
		err  error
		want bool
	}{
		{&sdkacp.RequestError{Code: -32002, Message: "Resource not found"}, true},
		{&sdkacp.RequestError{Code: -32603, Message: "Internal error: The Claude Agent process exited unexpectedly. Please start a new session."}, true},
		{&sdkacp.RequestError{Code: -32603, Message: "Internal error"}, false},
		{errors.New("Resource not found"), false},
		{nil, false},
	} {
		if got := lostAgentSession(c.err); got != c.want {
			t.Errorf("%v: got %v", c.err, got)
		}
	}
}

func TestOversizedHistoryReplacesAgentAndRequestsOneContinuation(t *testing.T) {
	const failure = "Error running remote compact task:\n400 input[383].arguments string_above_max_length (maximum length 1048576)"
	for _, input := range []string{"/compact", historyRecoveryPrompt} {
		t.Run(input[:8], func(t *testing.T) {
			conversation, agent := newFakeAgentSession(t)
			lost := make(chan bool, 1)
			conversation.historyFailure = func(message string) bool { return strings.Contains(message, "string_above_max_length") }
			conversation.agentLost = func(retry bool) { lost <- retry }
			if _, _, err := conversation.Submit(t.Context(), acp.PromptInput{Text: input}, false); err != nil {
				t.Fatal(err)
			}
			agent.nextPrompt(t)
			if input != historyRecoveryPrompt {
				if _, _, err := conversation.Submit(t.Context(), acp.PromptInput{Text: "queued while compacting"}, false); err != nil {
					t.Fatal(err)
				}
			}
			agent.turns <- replyTurn(failure)
			if input == historyRecoveryPrompt {
				waitReleased(conversation)
				select {
				case <-lost:
					t.Fatal("recovery scheduled itself again")
				default:
					return
				}
			}
			select {
			case retry := <-lost:
				if !retry {
					t.Fatal("oversized history did not request continuation")
				}
			case <-time.After(2 * time.Second):
				t.Fatal("oversized history did not trigger a restart")
			}
			waitReleased(conversation)
			conversation.mu.Lock()
			defer conversation.mu.Unlock()
			if !conversation.agentExited || len(conversation.Queue) != 1 {
				t.Fatalf("exited=%v queue=%d", conversation.agentExited, len(conversation.Queue))
			}
		})
	}
}

// A turn cut off by a sign-in refusal (a token another machine rotated first) continues on the agent
// reloaded for the renewed sign-in; a later turn that ends normally clears it.
func TestSignInRefusalContinuesAfterReload(t *testing.T) {
	session, agent := newFakeAgentSession(t)
	if _, _, err := session.Submit(context.Background(), acp.PromptInput{Text: "audit"}, false); err != nil {
		t.Fatal(err)
	}
	agent.nextPrompt(t)
	agent.turns <- fakeTurn{err: sdkacp.NewAuthRequired(nil)}
	waitReleased(session)
	reloaded, next := newFakeAgentSession(t)
	if err := reloaded.continueAfterSignIn(context.Background(), session); err != nil {
		t.Fatal(err)
	}
	if input := next.nextPrompt(t); input.Text != signInRetryPrompt {
		t.Fatalf("continued with %q", input.Text)
	}
	next.turns <- replyTurn("Done.")
	waitReleased(reloaded)
	// Other failures, and a turn that later succeeds, leave a reload alone.
	if _, _, err := session.Submit(context.Background(), acp.PromptInput{Text: "again"}, false); err != nil {
		t.Fatal(err)
	}
	agent.nextPrompt(t)
	agent.turns <- fakeTurn{err: errors.New("overloaded")}
	waitReleased(session)
	other, idle := newFakeAgentSession(t)
	if err := other.continueAfterSignIn(context.Background(), session); err != nil {
		t.Fatal(err)
	}
	select {
	case input := <-idle.prompts:
		t.Fatalf("reload after another failure sent %q", input.Text)
	case <-time.After(50 * time.Millisecond):
	}
}
