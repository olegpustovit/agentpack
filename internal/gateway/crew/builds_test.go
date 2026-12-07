package crew

import (
	"context"
	"encoding/json"
	"errors"
	"strings"
	"sync"
	"testing"
	"time"
	"unicode/utf8"

	runtimecrew "github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

func buildOK(t *testing.T, err error) {
	t.Helper()
	if err != nil {
		t.Fatal(err)
	}
}

func buildFixture(t *testing.T, grant string) (string, *state.Store, runtimecrew.Binding, string) {
	t.Helper()
	home := t.TempDir()
	s, err := state.Open(home)
	buildOK(t, err)
	t.Cleanup(func() { s.Close() })
	ctx := t.Context()
	node, err := s.NodeID(ctx)
	buildOK(t, err)
	_, err = s.DB.Exec("INSERT INTO users(email,incarnation) VALUES ('owner@example.com','owner-a')")
	buildOK(t, err)
	_, err = s.DB.Exec("INSERT INTO mesh_settings(key,value) VALUES ('main_node',?),('main_epoch','1')", node)
	buildOK(t, err)
	_, err = s.ClaimCrewAuthority(ctx, 1)
	buildOK(t, err)
	a, err := s.SaveCrewAgent(ctx, "owner-a", state.CrewAgent{Name: "Pip", Harness: "claude", Builds: grant, BuildsMax: 1, BudgetReplies: 4, Projects: []state.CrewProject{{ProjectKey: "example.com/repo", Machines: []string{node}}}})
	buildOK(t, err)
	thread, err := s.SaveCrewThread(ctx, "owner-a", state.CrewThread{Title: "Weekly release"}, []string{a.ID})
	buildOK(t, err)
	_, turn, err := s.AppendItemAndEnqueue(ctx, "owner-a", state.CrewItem{ThreadID: thread.ID, AuthorKind: "owner", Kind: "message", Body: json.RawMessage(`{"text":"hello"}`), OpID: "first"}, state.CrewTurn{AgentID: a.ID})
	buildOK(t, err)
	turn, err = s.ClaimCrewTurn(ctx, "owner-a", turn.ID, 1, time.Now())
	buildOK(t, err)
	return home, s, runtimecrew.Binding{AccountID: "owner-a", ThreadID: thread.ID, AgentID: a.ID, TurnID: turn.ID, Attempt: turn.Attempt}, node
}

const buildInput = `{"project_key":"example.com/repo","objective":"Ship this","done_when":"Tests pass","verify":"go test ./..."}`

func toolBuild(t *testing.T, b Builds, binding runtimecrew.Binding, input string) (state.CrewItem, state.CrewBuild) {
	t.Helper()
	raw, err := b.StartTool(t.Context(), binding, json.RawMessage(input))
	buildOK(t, err)
	var item state.CrewItem
	buildOK(t, json.Unmarshal(raw, &item))
	var build state.CrewBuild
	buildOK(t, json.Unmarshal(item.Body, &build))
	return item, build
}

func TestBuildRefusesMissingGrantsAndStaleAttempt(t *testing.T) {
	for _, tt := range []struct {
		name, policy, input string
		stale               bool
	}{
		{"never", "never", buildInput, false},
		{"project", "auto", strings.Replace(buildInput, "example.com/repo", "example.com/other", 1), false},
		{"machine", "ask", strings.Replace(buildInput, "{", `{"machine":"somewhere-else",`, 1), false},
		{"attempt", "auto", buildInput, true},
	} {
		t.Run(tt.name, func(t *testing.T) {
			_, s, binding, _ := buildFixture(t, tt.policy)
			if tt.stale {
				binding.Attempt++
			}
			b := Builds{Store: s, Start: func(context.Context, string, state.CrewBuild) error { t.Fatal("ungranted build launched"); return nil }}
			if _, err := b.StartTool(t.Context(), binding, json.RawMessage(tt.input)); err == nil {
				t.Fatal("ungranted request accepted")
			}
		})
	}
}

func TestBuildAskAndAmbiguousRetryUseSameClaim(t *testing.T) {
	_, s, binding, node := buildFixture(t, "ask")
	var calls []state.CrewBuild
	b := Builds{Store: s, Start: func(_ context.Context, account string, build state.CrewBuild) error {
		if account != binding.AccountID || build.Machine != node || build.SessionID == "" {
			t.Fatal(account, build)
		}
		calls = append(calls, build)
		if len(calls) == 1 {
			return context.DeadlineExceeded
		}
		return nil
	}}
	request, pending := toolBuild(t, b, binding, buildInput)
	if request.Kind != "build_request" || pending.State != "requested" || pending.SessionID != "" || len(calls) != 0 {
		t.Fatal(request, pending, calls)
	}
	declined, _ := toolBuild(t, b, binding, strings.Replace(buildInput, "Ship this", "Skip this", 1))
	_, err := b.Answer(t.Context(), binding.AccountID, binding.ThreadID, declined.Seq, "decline", "Not now")
	buildOK(t, err)
	if len(calls) != 0 {
		t.Fatal(calls)
	}
	linked, err := b.Answer(t.Context(), binding.AccountID, binding.ThreadID, request.Seq, "approve", "Start")
	buildOK(t, err)
	var unknown state.CrewBuild
	buildOK(t, json.Unmarshal(linked.Body, &unknown))
	if linked.Kind != "build" || unknown.State != "unknown" || unknown.SessionID != calls[0].SessionID {
		t.Fatal(linked, unknown)
	}
	_, err = b.Answer(t.Context(), binding.AccountID, binding.ThreadID, request.Seq, "approve", "Start")
	buildOK(t, err)
	if len(calls) != 1 {
		t.Fatal(calls)
	}
	retried, err := b.Answer(t.Context(), binding.AccountID, binding.ThreadID, linked.Seq, "retry", "Retry")
	buildOK(t, err)
	var started state.CrewBuild
	buildOK(t, json.Unmarshal(retried.Body, &started))
	if len(calls) != 2 || calls[0] != calls[1] || started.State != "starting" {
		t.Fatal(calls, started)
	}
}

func TestBuildReservationEnforcesConcurrentLimitAndReplays(t *testing.T) {
	_, s, binding, _ := buildFixture(t, "auto")
	calls := 0
	b := Builds{Store: s, Start: func(context.Context, string, state.CrewBuild) error { calls++; return nil }}
	results := make(chan error, 2)
	var wg sync.WaitGroup
	for _, input := range []string{buildInput, strings.Replace(buildInput, "Ship this", "Another thing", 1)} {
		wg.Go(func() { _, err := b.StartTool(t.Context(), binding, json.RawMessage(input)); results <- err })
	}
	wg.Wait()
	close(results)
	accepted, full := 0, 0
	for err := range results {
		if err == nil {
			accepted++
		} else if errors.Is(err, state.ErrCrewBusy) {
			full++
		} else {
			t.Fatal(err)
		}
	}
	if accepted != 1 || full != 1 || calls != 1 {
		t.Fatal(accepted, full, calls)
	}
	items, _, err := s.CrewItems(t.Context(), binding.AccountID, binding.ThreadID, 1, 1)
	buildOK(t, err)
	var build state.CrewBuild
	buildOK(t, json.Unmarshal(items[0].Body, &build))
	same, replay := toolBuild(t, b, binding, strings.Replace(buildInput, "Ship this", build.Objective, 1))
	if same.ID != items[0].ID || replay.SessionID != build.SessionID || calls != 1 {
		t.Fatal(same, replay, calls)
	}
}

func TestBuildResultAndWakeOnceAfterReopen(t *testing.T) {
	home, s, binding, _ := buildFixture(t, "auto")
	b := Builds{Store: s, Start: func(context.Context, string, state.CrewBuild) error { return nil }}
	_, build := toolBuild(t, b, binding, buildInput)
	ctx := t.Context()
	owner := session.Actor{Kind: "mcp", Account: true, Incarnation: binding.AccountID, User: "owner@example.com"}
	buildOK(t, session.UpsertSession(ctx, s.DB, session.SessionInfo{ID: build.SessionID, CrewLink: &session.CrewLink{ThreadID: binding.ThreadID, AgentID: binding.AgentID}, Transport: "acp", ConversationState: "idle", StartedBy: &owner}))
	note := strings.Repeat("€", 1500)
	entries := []struct {
		kind    string
		payload any
	}{
		{"prompt", map[string]string{"text": "Ship this"}},
		{"agent_message_chunk", map[string]any{"text": map[string]string{"text": "old progress"}}},
		{"tool_call", map[string]string{"toolCallId": "tool-A"}},
		{"agent_message_chunk", map[string]any{"_subagent": "helper", "text": map[string]string{"text": "private helper"}}},
		{"agent_message_chunk", map[string]any{"text": map[string]string{"text": note}}},
		{"turn_end", map[string]string{"stopReason": "end_turn"}},
	}
	for i, e := range entries {
		body, _ := json.Marshal(map[string]any{"seq": i + 1, "ts": i + 1, "kind": e.kind, "payload": e.payload})
		_, err := s.DB.Exec("INSERT INTO conversation_events(session_id,seq,body) VALUES(?,?,?)", build.SessionID, i+1, string(body))
		buildOK(t, err)
	}
	buildOK(t, b.Reconcile(ctx))
	buildOK(t, s.Close())
	reopened, err := state.Open(home)
	buildOK(t, err)
	defer reopened.Close()
	buildOK(t, (Builds{Store: reopened}).Reconcile(ctx))
	items, _, err := reopened.CrewItems(ctx, binding.AccountID, binding.ThreadID, 0, 20)
	buildOK(t, err)
	turns, err := reopened.CrewTurns(ctx, binding.AccountID, binding.ThreadID, "queued")
	buildOK(t, err)
	if len(items) != 3 || len(turns) != 1 || turns[0].TriggerSeq != items[2].Seq || turns[0].AgentID != binding.AgentID {
		t.Fatal(items, turns)
	}
	var result state.CrewBuild
	buildOK(t, json.Unmarshal(items[2].Body, &result))
	if result.State != "finished" || result.Result != note[:4095] || !utf8.ValidString(result.Result) {
		t.Fatalf("result state=%q content=%q", result.State, result.Result)
	}
}

func TestBuildNeedsYouWakesOnceAndFinishFreesSlot(t *testing.T) {
	_, s, binding, _ := buildFixture(t, "auto")
	b := Builds{Store: s, Start: func(context.Context, string, state.CrewBuild) error { return nil }}
	_, build := toolBuild(t, b, binding, buildInput)
	ctx := t.Context()
	owner := session.Actor{Kind: "mcp", Account: true, Incarnation: binding.AccountID, User: "owner@example.com"}
	buildOK(t, session.UpsertSession(ctx, s.DB, session.SessionInfo{ID: build.SessionID, CrewLink: &session.CrewLink{ThreadID: binding.ThreadID, AgentID: binding.AgentID}, Transport: "acp", ConversationState: "needs_you", StartedBy: &owner}))
	_, err := s.DB.Exec("INSERT INTO conversation_events(session_id,seq,body) VALUES(?,?,?),(?,?,?)", build.SessionID, 1, `{"kind":"prompt","payload":{}}`, build.SessionID, 2, `{"kind":"agent_message_chunk","payload":{"text":{"text":"Which release?"}}}`)
	buildOK(t, err)
	buildOK(t, b.Reconcile(ctx))
	_, err = s.DB.Exec("UPDATE sessions SET conversation_state='idle' WHERE id=?", build.SessionID)
	buildOK(t, err)
	_, err = s.DB.Exec("INSERT INTO conversation_events(session_id,seq,body) VALUES(?,?,?),(?,?,?)", build.SessionID, 3, `{"kind":"tool_call","payload":{}}`, build.SessionID, 4, `{"kind":"turn_end","payload":{}}`)
	buildOK(t, err)
	buildOK(t, b.Reconcile(ctx))
	items, _, err := s.CrewItems(ctx, binding.AccountID, binding.ThreadID, 0, 20)
	buildOK(t, err)
	turns, err := s.CrewTurns(ctx, binding.AccountID, binding.ThreadID, "queued")
	buildOK(t, err)
	if len(items) != 3 || len(turns) != 1 {
		t.Fatal(len(items), len(turns))
	}
	var first, result state.CrewBuild
	buildOK(t, json.Unmarshal(items[1].Body, &first))
	buildOK(t, json.Unmarshal(items[2].Body, &result))
	if first.State != "finished" || result.State != "needs_you" || result.Result != "Which release?" {
		t.Fatal(first, result)
	}
	_, next := toolBuild(t, b, binding, strings.Replace(buildInput, "Ship this", "Next build", 1))
	if next.SessionID == build.SessionID || next.State != "starting" {
		t.Fatal(next)
	}
}
