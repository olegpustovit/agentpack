package crew

import (
	"context"
	"errors"
	"fmt"
	"strings"
	"sync"
	"testing"
	"time"

	runtimecrew "github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/state"
)

// runningTurn starts one turn that stays busy until release is closed and returns its binding.
func runningTurn(t *testing.T) (*Service, *fakeHost, state.CrewThread, []string, runtimecrew.Binding, postResult, func()) {
	t.Helper()
	s, h, _, thread, ids := fixture(t, 1)
	h.sessionID = "turn-chat"
	bound := make(chan runtimecrew.Binding, 1)
	release := make(chan struct{})
	h.launch = func(ctx context.Context, _ state.CrewAgent, _ string, b runtimecrew.Binding) (runtimecrew.Result, error) {
		select {
		case bound <- b:
			select {
			case <-release:
			case <-ctx.Done():
			}
		default: // a later turn in the same thread
		}
		return runtimecrew.Result{Message: "Done."}, nil
	}
	start(t, s)
	first, err := lockedPost(s, t, "owner", thread.ID, postInput{OpID: "first", Text: "Check the rollout.", To: ids})
	ok(t, err)
	select {
	case b := <-bound:
		return s, h, thread, ids, b, first, sync.OnceFunc(func() { close(release) })
	case <-time.After(5 * time.Second):
		t.Fatal("turn never launched")
	}
	return nil, nil, thread, nil, runtimecrew.Binding{}, first, nil
}

// lockedPost is what the HTTP route does: Crew serializes owner posts under s.mu, which post relies on to read s.active.
func lockedPost(s *Service, t *testing.T, account, thread string, in postInput) (postResult, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.post(t.Context(), account, thread, in)
}

func itemsAfter(t *testing.T, s *Service, thread string, seq int64) []state.CrewItem {
	t.Helper()
	items, _, err := s.store.CrewItems(t.Context(), "owner", thread, seq, 50)
	ok(t, err)
	return items
}

func TestCrewFollowUpDuringATurnIsAcknowledgedByTheAgentItself(t *testing.T) {
	s, h, thread, ids, b, first, release := runningTurn(t)
	defer release()
	var delivered []string
	h.steer = func(build state.CrewBuild, queueID, text string) state.CrewSteer {
		if build.SessionID != "turn-chat" {
			t.Errorf("steered %q, not the running turn's chat", build.SessionID)
		}
		delivered = append(delivered, queueID+"|"+text)
		return state.CrewSteer{SessionID: build.SessionID, Status: "steered"}
	}
	in := postInput{OpID: "course", Text: "Not the version scan: why is oracle-vm failing?", To: ids, ReplyTo: first.Item.Seq}
	course, err := lockedPost(s, t, "owner", thread.ID, in)
	ok(t, err)
	if _, err := lockedPost(s, t, "owner", thread.ID, in); err != nil { // replay
		t.Fatal(err)
	}
	// (a) the running turn gets the post at once and is told to acknowledge it in its own voice.
	if len(delivered) != 1 || !strings.HasPrefix(delivered[0], "crew-followup-"+course.Item.ID+"|") ||
		!strings.Contains(delivered[0], "why is oracle-vm failing?") || !strings.Contains(delivered[0], "post_update") {
		t.Fatalf("running turn received %q", delivered)
	}
	// (d) the turn that would repeat it is dropped and no generic notice is written.
	if turn, err := s.store.CrewTurn(t.Context(), "owner", course.Turn.ID); err != nil || turn.Status != "canceled" {
		t.Fatalf("queued follow-up turn: %+v %v", turn, err)
	}
	if items := itemsAfter(t, s, thread.ID, course.Item.Seq); len(items) != 0 {
		t.Fatalf("system chatter beside the agent's own acknowledgment: %+v", items)
	}
	// (c) the agent's acknowledgment names the correction, in its voice, attributed to it, after the owner's post.
	ack := "Got it: dropping the version scan and checking why oracle-vm fails."
	post := func(text string) error {
		_, err := s.CallCrewTool(t.Context(), b, "post_update", jsonBody(runtimecrew.PostUpdate{Text: text}))
		return err
	}
	ok(t, post(ack))
	ok(t, post(ack)) // a retried call lands once
	items := itemsAfter(t, s, thread.ID, course.Item.Seq)
	if len(items) != 1 || items[0].AuthorKind != "agent" || items[0].AuthorID != ids[0] || itemText(items[0]) != ack || !strings.Contains(string(items[0].Body), b.TurnID) {
		t.Fatalf("acknowledgment: %+v", items)
	}
	// (b) a milestone is a separate post, in order.
	ok(t, post("Found it: the gateway there is two releases behind."))
	if items = itemsAfter(t, s, thread.ID, course.Item.Seq); len(items) != 2 || itemText(items[1]) != "Found it: the gateway there is two releases behind." {
		t.Fatalf("milestone: %+v", items)
	}
	// The compact progress status is a separate channel and keeps working.
	if _, err := s.CallCrewTool(t.Context(), b, "report_progress", jsonBody(runtimecrew.ProgressUpdate{Text: "Checking oracle-vm"})); err != nil {
		t.Fatal(err)
	}
}

func TestCrewFollowUpKeepsItsTurnAndNoticeWhenTheRunningTurnCannotTakeIt(t *testing.T) {
	s, h, thread, ids, _, _, release := runningTurn(t)
	defer release()
	h.steer = func(build state.CrewBuild, _, _ string) state.CrewSteer {
		return state.CrewSteer{SessionID: build.SessionID, Status: "queued"} // the chat would run it later, again
	}
	got, err := lockedPost(s, t, "owner", thread.ID, postInput{OpID: "later", Text: "Also check the logs.", To: ids})
	ok(t, err)
	if got.Turn.Status != "queued" {
		t.Fatalf("turn %+v", got.Turn)
	}
	if items := itemsAfter(t, s, thread.ID, got.Item.Seq); len(items) != 1 || itemText(items[0]) != "Follow-up received." {
		t.Fatalf("notice: %+v", items)
	}
}

func TestCrewPostUpdateIsBoundedAndTurnScoped(t *testing.T) {
	s, _, thread, _, b, first, release := runningTurn(t)
	defer release()
	call := func(text string) error {
		_, err := s.CallCrewTool(t.Context(), b, "post_update", jsonBody(runtimecrew.PostUpdate{Text: text}))
		return err
	}
	for _, bad := range []string{"", "   ", strings.Repeat("a", 601)} {
		if err := call(bad); !errors.Is(err, state.ErrCrewInvalid) {
			t.Fatalf("%d-byte update: %v", len(bad), err)
		}
	}
	for i := range maxUpdates {
		ok(t, call(fmt.Sprintf("Step %d done.", i)))
	}
	ok(t, call("Step 0 done.")) // a repeat is not a new post
	if err := call("One too many."); !errors.Is(err, state.ErrCrewInvalid) {
		t.Fatalf("past the per-turn cap: %v", err)
	}
	if items := itemsAfter(t, s, thread.ID, first.Item.Seq); len(items) != maxUpdates {
		t.Fatalf("%d posts", len(items))
	}
	release()
	waitStatus(t, s, b.TurnID, "completed")
	if err := call("Late."); !errors.Is(err, state.ErrCrewNotFound) {
		t.Fatalf("update after the turn ended: %v", err)
	}
}
