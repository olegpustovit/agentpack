package crew

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/http/httptest"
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
	_, err = s.DB.Exec("INSERT INTO users(email,incarnation,role) VALUES ('owner@example.com','owner-a','owner')")
	buildOK(t, err)
	// No project list: every eligible checkout is in scope.
	a, err := s.SaveCrewAgent(ctx, "owner-a", state.CrewAgent{Name: "Pip", Harness: "claude", Builds: grant, BuildsMax: 1})
	buildOK(t, err)
	seedCheckout(t, s, "checkout-"+node, node, "example.com/repo")
	thread, err := s.SaveCrewThread(ctx, "owner-a", state.CrewThread{Title: "Weekly release"}, []string{a.ID})
	buildOK(t, err)
	_, turn, err := s.AppendItemAndEnqueue(ctx, "owner-a", state.CrewItem{ThreadID: thread.ID, AuthorKind: "owner", Kind: "message", Body: json.RawMessage(`{"text":"hello"}`), OpID: "first"}, state.CrewTurn{AgentID: a.ID})
	buildOK(t, err)
	turn, err = s.ClaimCrewTurn(ctx, "owner-a", turn.ID, time.Now())
	buildOK(t, err)
	return home, s, runtimecrew.Binding{AccountID: "owner-a", ThreadID: thread.ID, AgentID: a.ID, TurnID: turn.ID, Attempt: turn.Attempt}, node
}

// seedCheckout records a chat folder for a project, which makes it an eligible Build checkout.
func seedCheckout(t *testing.T, s *state.Store, id, node, project string) {
	t.Helper()
	_, err := s.DB.Exec("INSERT OR IGNORE INTO mesh_nodes(node_id) VALUES (?)", node)
	buildOK(t, err)
	_, err = s.DB.Exec("INSERT INTO sessions(id,node_id,directory,project_key,transport,last_used) VALUES (?,?,?,?,'acp',1)", id, node, "/src/"+id, project)
	buildOK(t, err)
}

const buildInput = `{"project_key":"example.com/repo","objective":"Ship this","done_when":"Tests pass","verify":"go test ./..."}`

func toolBuild(t *testing.T, s *Service, binding runtimecrew.Binding, input string) (state.CrewItem, state.CrewBuild) {
	t.Helper()
	raw, err := s.CallCrewTool(t.Context(), binding, "start_build", json.RawMessage(input))
	buildOK(t, err)
	var item state.CrewItem
	buildOK(t, json.Unmarshal(raw, &item))
	var build state.CrewBuild
	buildOK(t, json.Unmarshal(item.Body, &build))
	return item, build
}

func TestCoordinatorGuidanceOnOwnerAndBuildResultTurns(t *testing.T) {
	s, h, mux, thread, ids := fixture(t, 2)
	ctx := t.Context()
	agent, err := s.store.CrewAgent(ctx, "owner", ids[1])
	ok(t, err)
	agent.Instructions = "Use the existing project test suite."
	agent.Builds = "auto"
	agent.BuildsMax = 1
	_, err = s.store.SaveCrewAgent(ctx, "owner", agent)
	ok(t, err)
	seedCheckout(t, s.store, "checkout", "build-node", "example.com/repo")
	_, err = s.store.AppendItem(ctx, "owner", state.CrewItem{
		ThreadID: thread.ID, AuthorKind: "agent", AuthorID: agent.ID, Kind: "build", OpID: "active-build",
		Body: json.RawMessage(`{"session_id":"active-coordinator","machine":"build-node","project_key":"example.com/repo","state":"working"}`),
	})
	ok(t, err)
	prompts := make(chan string, 3)
	h.launch = func(_ context.Context, _ state.CrewAgent, prompt string, _ runtimecrew.Binding) (runtimecrew.Result, error) {
		prompts <- prompt
		return runtimecrew.Result{Message: "Received"}, nil
	}
	start(t, s)
	for _, id := range ids {
		body := string(jsonBody(postInput{OpID: "project-work-" + id, Text: "Check the project", To: []string{id}}))
		w := request(mux, "POST", "/api/crew/threads/"+thread.ID+"/items", body, "owner", "browser")
		status(t, w, http.StatusOK)
	}
	_, _, err = s.store.AppendItemAndEnqueue(ctx, "owner", state.CrewItem{
		ThreadID: thread.ID, AuthorKind: "system", Kind: "build", OpID: "build-result",
		Body: json.RawMessage(`{"session_id":"active-coordinator","machine":"build-node","state":"finished","result":"Verification passed"}`),
	}, state.CrewTurn{AgentID: agent.ID})
	ok(t, err)
	s.signal()
	for _, want := range [][]string{{"Build policy: ask", "active-coordinator"}, {agent.Instructions, "Build policy: auto", "example.com/repo", "build-node", "active-coordinator"}, {"Verification passed"}} {
		select {
		case prompt := <-prompts:
			for _, part := range append(want, "one Agentpack coordinator Build per request", "tools.start_build", "Build scope", "tools.send_message") {
				if !strings.Contains(prompt, part) {
					t.Errorf("prompt missing %q", part)
				}
			}
		case <-time.After(5 * time.Second):
			t.Fatal("turn never launched")
		}
	}
}

func TestBuildLaunchDoesNotBlockStop(t *testing.T) {
	for _, policy := range []string{"auto", "ask"} {
		t.Run(policy, func(t *testing.T) {
			_, store, binding, _ := buildFixture(t, policy)
			ctx, cancel := context.WithTimeout(t.Context(), time.Second)
			defer cancel()
			entered := make(chan time.Time, 1)
			release := make(chan struct{})
			service := New(store, &fakeHost{}, func(rpc context.Context, _ string, _ state.CrewBuild) error {
				deadline, _ := rpc.Deadline()
				entered <- deadline
				select {
				case <-release:
					return nil
				case <-ctx.Done():
					return ctx.Err()
				}
			})
			mux := http.NewServeMux()
			service.Register(mux, &WakeScheduler{})
			path := "/api/crew/threads/" + binding.ThreadID
			launch := func() error {
				_, err := service.CallCrewTool(t.Context(), binding, "start_build", json.RawMessage(buildInput))
				return err
			}
			if policy == "ask" {
				approval, _ := toolBuild(t, service, binding, buildInput)
				launch = func() error {
					w := request(mux, "POST", fmt.Sprintf("%s/items/%d/answer", path, approval.Seq), `{"op_id":"approve","value":"Start"}`, binding.AccountID, "browser")
					if w.Code != http.StatusOK {
						return fmt.Errorf("approval returned %d", w.Code)
					}
					return nil
				}
			}
			launched := make(chan error, 1)
			go func() { launched <- launch() }()
			select {
			case deadline := <-entered:
				if remaining := time.Until(deadline); remaining <= 0 || remaining > buildLaunchTimeout {
					t.Errorf("launch has no independent timeout: %s", remaining)
				}
			case <-ctx.Done():
				t.Error("target was never contacted")
			}
			stopped := make(chan *httptest.ResponseRecorder, 1)
			go func() { stopped <- request(mux, "POST", path+"/stop", "", binding.AccountID, "browser") }()
			select {
			case w := <-stopped:
				if w.Code != http.StatusNoContent {
					t.Errorf("Stop returned %d", w.Code)
				}
			case <-ctx.Done():
				t.Error("Stop waited for the build RPC")
				close(release)
				<-launched
				<-stopped
				return
			}
			close(release)
			buildOK(t, <-launched)
			items, err := store.CrewBuildItems(t.Context(), binding.AccountID, binding.ThreadID, 0, 100, 1)
			buildOK(t, err)
			if len(items) != 1 {
				t.Fatalf("expected a stable reservation, got %d builds", len(items))
			}
			var build state.CrewBuild
			buildOK(t, json.Unmarshal(items[0].Body, &build))
			if build.State != "starting" {
				t.Fatal(build.State)
			}
		})
	}
}

func TestBuildOutcomeRequiresThreadOwner(t *testing.T) {
	_, store, binding, _ := buildFixture(t, "auto")
	service := New(store, nil, func(ctx context.Context, _ string, _ state.CrewBuild) error {
		_, err := store.DB.ExecContext(ctx, "UPDATE crew_threads SET node_id='remote' WHERE id=?", binding.ThreadID)
		buildOK(t, err)
		return nil
	})
	_, err := service.CallCrewTool(t.Context(), binding, "start_build", json.RawMessage(buildInput))
	if !errors.Is(err, state.ErrCrewThreadOffline) {
		t.Fatalf("non-owner committed the build outcome: %v", err)
	}
	items, err := store.CrewBuildItems(t.Context(), binding.AccountID, binding.ThreadID, 0, 100, 1)
	buildOK(t, err)
	if len(items) != 1 {
		t.Fatalf("expected a stable reservation, got %d builds", len(items))
	}
	var build state.CrewBuild
	buildOK(t, json.Unmarshal(items[0].Body, &build))
	if build.State != "unknown" || build.SessionID == "" {
		t.Fatal(build)
	}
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
			service := New(s, nil, func(context.Context, string, state.CrewBuild) error { t.Fatal("ungranted build launched"); return nil })
			if _, err := service.CallCrewTool(t.Context(), binding, "start_build", json.RawMessage(tt.input)); err == nil {
				t.Fatal("ungranted request accepted")
			}
		})
	}
}

func TestBuildAskAndAmbiguousRetryUseSameClaim(t *testing.T) {
	_, s, binding, node := buildFixture(t, "ask")
	var calls []state.CrewBuild
	service := New(s, nil, func(_ context.Context, account string, build state.CrewBuild) error {
		if account != binding.AccountID || build.Machine != node || build.SessionID == "" {
			t.Fatal(account, build)
		}
		calls = append(calls, build)
		if len(calls) <= 3 {
			return context.DeadlineExceeded
		}
		return nil
	})
	request, pending := toolBuild(t, service, binding, buildInput)
	if request.Kind != "build_request" || pending.State != "requested" || pending.SessionID != "" || len(calls) != 0 {
		t.Fatal(request, pending, calls)
	}
	declined, _ := toolBuild(t, service, binding, strings.Replace(buildInput, "Ship this", "Skip this", 1))
	_, err := service.builds.Answer(t.Context(), binding.AccountID, binding.ThreadID, declined.Seq, "decline", "Not now")
	buildOK(t, err)
	if len(calls) != 0 {
		t.Fatal(calls)
	}
	linked, err := service.builds.Answer(t.Context(), binding.AccountID, binding.ThreadID, request.Seq, "approve", "Start")
	buildOK(t, err)
	var unknown state.CrewBuild
	buildOK(t, json.Unmarshal(linked.Body, &unknown))
	if linked.Kind != "build" || unknown.State != "unknown" || unknown.SessionID != calls[0].SessionID {
		t.Fatal(linked, unknown)
	}
	agent, err := s.CrewAgent(t.Context(), binding.AccountID, binding.AgentID)
	buildOK(t, err)
	agent.Builds = "never"
	agent, err = s.SaveCrewAgent(t.Context(), binding.AccountID, agent)
	buildOK(t, err)
	if _, err := service.builds.Answer(t.Context(), binding.AccountID, binding.ThreadID, request.Seq, "approve", "Start"); !errors.Is(err, state.ErrCrewBuildsOff) || len(calls) != 1 {
		t.Fatalf("replay bypassed revoked grant: %v, %d calls", err, len(calls))
	}
	agent.Builds = "ask"
	_, err = s.SaveCrewAgent(t.Context(), binding.AccountID, agent)
	buildOK(t, err)
	_, err = service.builds.Answer(t.Context(), binding.AccountID, binding.ThreadID, request.Seq, "approve", "Start")
	buildOK(t, err)
	if len(calls) != 2 || calls[0] != calls[1] {
		t.Fatal(calls)
	}
	_, err = service.builds.Answer(t.Context(), binding.AccountID, binding.ThreadID, linked.Seq, "retry", "Retry")
	buildOK(t, err)
	retried, err := service.builds.Answer(t.Context(), binding.AccountID, binding.ThreadID, linked.Seq, "retry", "Retry")
	buildOK(t, err)
	var started state.CrewBuild
	buildOK(t, json.Unmarshal(retried.Body, &started))
	if len(calls) != 4 || calls[0] != calls[2] || calls[0] != calls[3] || started.State != "starting" {
		t.Fatal(calls, started)
	}
}

func TestBuildReservationEnforcesConcurrentLimitAndReplays(t *testing.T) {
	_, s, binding, _ := buildFixture(t, "auto")
	calls := 0
	service := New(s, nil, func(context.Context, string, state.CrewBuild) error { calls++; return nil })
	results := make(chan error, 2)
	var wg sync.WaitGroup
	for _, input := range []string{buildInput, strings.Replace(buildInput, "Ship this", "Another thing", 1)} {
		wg.Go(func() {
			_, err := service.CallCrewTool(t.Context(), binding, "start_build", json.RawMessage(input))
			results <- err
		})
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
	same, replay := toolBuild(t, service, binding, strings.Replace(buildInput, "Ship this", build.Objective, 1))
	if same.ID != items[0].ID || replay.SessionID != build.SessionID || calls != 1 {
		t.Fatal(same, replay, calls)
	}
}

func TestBuildResultAndWakeOnceAfterReopen(t *testing.T) {
	home, s, binding, _ := buildFixture(t, "auto")
	service := New(s, nil, func(context.Context, string, state.CrewBuild) error { return nil })
	_, build := toolBuild(t, service, binding, buildInput)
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
	buildOK(t, service.builds.Reconcile(ctx, false))
	buildOK(t, s.Close())
	reopened, err := state.Open(home)
	buildOK(t, err)
	defer reopened.Close()
	buildOK(t, (&Builds{Store: reopened}).Reconcile(ctx, false))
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
	service := New(s, nil, func(context.Context, string, state.CrewBuild) error { return nil })
	_, build := toolBuild(t, service, binding, buildInput)
	ctx := t.Context()
	owner := session.Actor{Kind: "mcp", Account: true, Incarnation: binding.AccountID, User: "owner@example.com"}
	buildOK(t, session.UpsertSession(ctx, s.DB, session.SessionInfo{ID: build.SessionID, CrewLink: &session.CrewLink{ThreadID: binding.ThreadID, AgentID: binding.AgentID}, Transport: "acp", ConversationState: "needs_you", StartedBy: &owner}))
	_, err := s.DB.Exec("INSERT INTO conversation_events(session_id,seq,body) VALUES(?,?,?),(?,?,?)", build.SessionID, 1, `{"kind":"prompt","payload":{}}`, build.SessionID, 2, `{"kind":"agent_message_chunk","payload":{"text":{"text":"Which release?"}}}`)
	buildOK(t, err)
	buildOK(t, service.builds.Reconcile(ctx, false))
	waiting, err := s.CrewBuildItems(ctx, binding.AccountID, binding.ThreadID, 0, 100, 1)
	buildOK(t, err)
	if len(waiting) != 1 || waiting[0].AuthorKind != "system" {
		t.Fatal(waiting)
	}
	_, err = s.DB.Exec("UPDATE sessions SET conversation_state='idle' WHERE id=?", build.SessionID)
	buildOK(t, err)
	_, err = s.DB.Exec("INSERT INTO conversation_events(session_id,seq,body) VALUES(?,?,?),(?,?,?)", build.SessionID, 3, `{"kind":"tool_call","payload":{}}`, build.SessionID, 4, `{"kind":"turn_end","payload":{}}`)
	buildOK(t, err)
	buildOK(t, service.builds.Reconcile(ctx, false))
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
	if items[2].ID != waiting[0].ID || items[2].OpID != waiting[0].OpID || first.State != "finished" || result.State != "finished" || result.Result != "" {
		t.Fatal(first, result)
	}
	// Older writers left the system result at needs_you after committing the terminal state.
	_, err = s.DB.Exec("UPDATE crew_items SET body=? WHERE id=?", string(waiting[0].Body), waiting[0].ID)
	buildOK(t, err)
	buildOK(t, service.builds.Reconcile(ctx, true))
	repaired, err := s.CrewItem(ctx, binding.AccountID, binding.ThreadID, waiting[0].Seq)
	buildOK(t, err)
	if string(repaired.Body) != string(items[2].Body) {
		t.Fatalf("stale result was not repaired: %s", repaired.Body)
	}
	_, next := toolBuild(t, service, binding, strings.Replace(buildInput, "Ship this", "Next build", 1))
	if next.SessionID == build.SessionID || next.State != "starting" {
		t.Fatal(next)
	}
}

func TestBuildThatNeverStartedFreesSlotAfterDeadline(t *testing.T) {
	_, s, binding, _ := buildFixture(t, "auto")
	service := New(s, nil, func(context.Context, string, state.CrewBuild) error { return errors.New("target unreachable") })
	stuck, _ := toolBuild(t, service, binding, buildInput)
	ctx := t.Context()
	other := json.RawMessage(strings.Replace(buildInput, "Ship this", "Another thing", 1))
	if _, err := service.CallCrewTool(ctx, binding, "start_build", other); !errors.Is(err, state.ErrCrewBuildLimit) {
		t.Fatal(err)
	}
	buildOK(t, service.builds.Reconcile(ctx, false))
	if item, err := s.CrewItem(ctx, binding.AccountID, binding.ThreadID, stuck.Seq); err != nil || !strings.Contains(string(item.Body), `"state":"unknown"`) {
		t.Fatal("reconciled before the deadline", err)
	}
	_, err := s.DB.Exec("UPDATE crew_items SET at=1 WHERE id=?", stuck.ID)
	buildOK(t, err)
	buildOK(t, service.builds.Reconcile(ctx, false))
	item, err := s.CrewItem(ctx, binding.AccountID, binding.ThreadID, stuck.Seq)
	buildOK(t, err)
	var build state.CrewBuild
	buildOK(t, json.Unmarshal(item.Body, &build))
	turns, err := s.CrewTurns(ctx, binding.AccountID, binding.ThreadID, "queued")
	buildOK(t, err)
	if build.State != "failed" || len(turns) != 1 {
		t.Fatal(build.State, turns)
	}
	if _, err := service.CallCrewTool(ctx, binding, "start_build", other); err != nil {
		t.Fatal(err)
	}
}
