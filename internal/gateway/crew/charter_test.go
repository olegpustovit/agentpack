package crew

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"slices"
	"strings"
	"testing"
	"time"

	runtimecrew "github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestCrewCreateWithJobOnlyAndRunOnAuto(t *testing.T) {
	if !runtimecrew.Supported("claude") {
		t.Skip("crew isolation is unavailable")
	}
	s, h, mux, _, _ := fixture(t, 4, 1)
	ctx := t.Context()
	const path = "/api/crew/agents"
	makeAgent := func(body string) agentResponse {
		t.Helper()
		w := request(mux, "POST", path, body, "owner", "browser")
		status(t, w, http.StatusOK)
		var saved agentResponse
		ok(t, json.Unmarshal(w.Body.Bytes(), &saved))
		if saved.ID == "" || saved.Name == "" || !strings.Contains(w.Body.String(), `"harness":""`) || !strings.Contains(w.Body.String(), `"model":""`) {
			t.Fatalf("expected a generated name and Auto values: %s", w.Body.String())
		}
		return saved
	}
	a := makeAgent(`{"job":"Watch the release branch"}`)
	first := makeAgent(`{"job":"Make tea","seed":0}`)
	second := makeAgent(`{"job":"Make coffee","seed":0}`)
	if first.Name == second.Name || first.Name == a.Name || second.Name == a.Name {
		t.Fatalf("generated names collide: %q, %q, %q", a.Name, first.Name, second.Name)
	}
	w := request(mux, "GET", path, "", "owner", "browser")
	status(t, w, http.StatusOK)
	if !strings.Contains(w.Body.String(), `"harness":""`) || !strings.Contains(w.Body.String(), `"model":""`) {
		t.Fatalf("GET did not expose Auto values: %s", w.Body.String())
	}
	status(t, request(mux, "POST", path, `{"job":"Watch releases","harness":"unsupported"}`, "owner", "browser"), http.StatusBadRequest)

	thread, err := s.store.SaveCrewThread(ctx, "owner", state.CrewThread{Title: "Release"}, []string{a.ID})
	ok(t, err)
	h.launch = func(_ context.Context, a state.CrewAgent, prompt string, _ runtimecrew.Binding) (runtimecrew.Result, error) {
		if a.Harness != "" || a.Model != "" || !strings.Contains(prompt, "Watch the release branch") {
			t.Errorf("unexpected saved charter for Auto turn: %+v", a)
		}
		return runtimecrew.Result{Message: "Ready"}, nil
	}
	turn, b := claimCharterTurn(t, s, thread.ID, a.ID, "owner")
	s.execute(ctx, state.CrewPendingTurn{Account: "owner", CrewTurn: turn}, b)
	turn, err = s.store.CrewTurn(ctx, "owner", turn.ID)
	ok(t, err)
	var receipt receipt
	ok(t, json.Unmarshal(turn.Receipt, &receipt))
	if turn.Status != "completed" || receipt.Harness != "claude" || receipt.Model != "default-model" {
		t.Fatalf("unexpected Auto turn and receipt: %s %+v", turn.Status, receipt)
	}
}

func claimCharterTurn(t *testing.T, s *Service, thread, agent, authorKind string) (state.CrewTurn, runtimecrew.Binding) {
	t.Helper()
	ctx := t.Context()
	authorID := "owner"
	if authorKind == "agent" {
		authorID = agent
	}
	_, turn, err := s.store.AppendItemAndEnqueue(ctx, "owner", state.CrewItem{
		ThreadID: thread, AuthorKind: authorKind, AuthorID: authorID, Kind: "message", Body: jsonBody(map[string]string{"text": "Watch the release branch, too"}), OpID: authorKind,
	}, state.CrewTurn{AgentID: agent})
	ok(t, err)
	turn, err = s.store.ClaimCrewTurn(ctx, "owner", turn.ID, 1, time.Now())
	ok(t, err)
	return turn, runtimecrew.Binding{AccountID: "owner", ThreadID: thread, AgentID: agent, TurnID: turn.ID, Attempt: turn.Attempt}
}

func TestCrewUpdateCharterChecksTriggerAndWritesUndoNotice(t *testing.T) {
	s, _, _, thread, ids := fixture(t, 4, 2)
	ctx := t.Context()
	original, err := s.store.CrewAgent(ctx, "owner", ids[0])
	ok(t, err)
	original.Handles = []string{"releases"}
	original, err = s.store.SaveCrewAgent(ctx, "owner", original)
	ok(t, err)
	turn, b := claimCharterTurn(t, s, thread.ID, ids[0], "owner")
	call := func(b runtimecrew.Binding, input string) error {
		_, err := s.CallCrewTool(ctx, b, "update_charter", json.RawMessage(input))
		return err
	}
	if err := call(b, `{"job":"Invalid","handles":["1","2","3","4","5","6"]}`); !errors.Is(err, state.ErrCrewInvalid) {
		t.Fatalf("invalid charter accepted: %v", err)
	}
	const patch = `{"name":"Moss","job":"Watch the release branch","handles":[]}`
	ok(t, call(b, patch))
	ok(t, call(b, patch))
	updated, err := s.store.CrewAgent(ctx, "owner", ids[0])
	ok(t, err)
	if updated.Rev != original.Rev+1 || updated.Name != "Moss" || updated.Job != "Watch the release branch" || len(updated.Handles) != 0 || updated.Model != original.Model {
		t.Fatalf("unexpected charter edit: %+v", updated)
	}
	items, _, err := s.store.CrewItems(ctx, "owner", thread.ID, turn.TriggerSeq, 5)
	ok(t, err)
	if len(items) != 1 || items[0].Kind != "notice" || items[0].AuthorID != ids[0] || items[0].ReplyTo != turn.TriggerSeq || itemText(items[0]) != "Moss updated its name, job, handles" {
		t.Fatalf("expected one visible charter notice: %+v", items)
	}
	var notice struct {
		AgentID  string                   `json:"agent_id"`
		Previous runtimecrew.CharterPatch `json:"previous"`
	}
	ok(t, json.Unmarshal(items[0].Body, &notice))
	if notice.AgentID != ids[0] || notice.Previous.Name == nil || *notice.Previous.Name != original.Name || notice.Previous.Job == nil || *notice.Previous.Job != original.Job || !slices.Equal(notice.Previous.Handles, original.Handles) || notice.Previous.DoneWhen != nil {
		t.Fatalf("incorrect undo data: %s", items[0].Body)
	}
	if context := contextPost(items[0]); strings.Contains(context, original.Job) || !strings.Contains(context, itemText(items[0])) {
		t.Fatalf("unexpected charter notice in model context: %s", context)
	}
	_, err = s.store.FinishCrewTurn(ctx, "owner", turn.ID, turn.Epoch, turn.Attempt, state.CrewTurnExecution{Status: "completed"}, time.Now())
	ok(t, err)
	_, b = claimCharterTurn(t, s, thread.ID, ids[0], "agent")
	if err := call(b, `{"name":"Fern"}`); !errors.Is(err, runtimecrew.ErrCharterOwnerTrigger) {
		t.Fatalf("agent-triggered edit returned %v", err)
	}
	unchanged, err := s.store.CrewAgent(ctx, "owner", ids[0])
	ok(t, err)
	if unchanged.Rev != updated.Rev {
		t.Fatalf("refused edit advanced revision to %d", unchanged.Rev)
	}
}
