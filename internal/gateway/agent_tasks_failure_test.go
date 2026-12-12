package gateway

import (
	"encoding/json"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/acp"
)

// An agent that reports a spent quota or a crashed run as text, then ends its turn normally,
// fails its task with that reason instead of completing it.
func TestProviderFailureFailsTheTask(t *testing.T) {
	h := newOAuthHarness(t)
	tokenA := chatFixture(t, h, "session-a", "")
	chatFixture(t, h, "session-b", "")
	toA := fakeChatWorker(t, h, "session-a")
	fakeChatWorker(t, h, "session-b")
	asked, text, failed := structured[taskAsked](t, h, tokenA, "send_message", map[string]any{"session_id": "session-b", "text": "Implement C16"})
	if failed {
		t.Fatal(text)
	}
	quota := "⚠ Individual quota reached. Resets in 70h33m58s."
	appendEvents(t, h, "session-b", taskPrompt(1, asked.TaskID), message(2, quota),
		acp.LogEntry{Seq: 3, Kind: "notice", Payload: json.RawMessage(`{"severity":"error","title":"Antigravity quota reached","description":"` + quota + `","turnFailed":true}`)},
		turnEnd(4))
	if err := h.gateway.mcp.TaskPass(t.Context()); err != nil {
		t.Fatal(err)
	}
	if state, result := taskRow(t, h, asked.TaskID, "out"); state != "failed" || result != "Antigravity quota reached: "+quota {
		t.Fatalf("out row %s %q", state, result)
	}
	if last := lastPrompt(t, toA); last.from.Task != asked.TaskID || last.from.State != "failed" {
		t.Fatalf("asker not told: %+v", last)
	}
}

// A machine answering "task not found" for a task its asker still has open (a stale gateway held
// the asker's mesh port) does not end delivery; a canceled task's answer settles at once.
func TestReplyToAMissingTaskIsRetried(t *testing.T) {
	one, two, _, idTwo := meshPair(t)
	tokenA := chatFixture(t, one, "session-a", "")
	chatFixture(t, two, "session-b", "")
	fakeChatWorker(t, one, "session-a")
	fakeChatWorker(t, two, "session-b")
	ask := func(text string) string {
		asked, out, failed := structured[taskAsked](t, one, tokenA, "send_message", map[string]any{"session_id": "session-b", "node": idTwo, "text": text})
		if failed {
			t.Fatal(out)
		}
		return asked.TaskID
	}
	delivered := func(task string) (state string, done bool) {
		if err := two.gateway.store.DB.QueryRow("SELECT state,delivered FROM agent_tasks WHERE id=? AND role='in'", task).Scan(&state, &done); err != nil {
			t.Fatal(err)
		}
		return state, done
	}
	canceled, missing := ask("one"), ask("two")
	if _, err := one.gateway.store.DB.Exec("UPDATE agent_tasks SET state='canceled' WHERE id=? AND role='out'", canceled); err != nil {
		t.Fatal(err)
	}
	if _, err := one.gateway.store.DB.Exec("DELETE FROM agent_tasks WHERE id=? AND role='out'", missing); err != nil {
		t.Fatal(err)
	}
	appendEvents(t, two, "session-b", taskPrompt(1, canceled), message(2, "Done one."), turnEnd(3), taskPrompt(4, missing), message(5, "Done two."), turnEnd(6))
	if err := two.gateway.mcp.TaskPass(t.Context()); err != nil && !strings.Contains(err.Error(), "stopped") {
		t.Fatal(err)
	}
	if state, done := delivered(canceled); state != "completed" || !done {
		t.Fatal("canceled task's answer", state, done)
	}
	if state, done := delivered(missing); state != "completed" || done {
		t.Fatal("answer given up after task not found:", state, done)
	}
}
