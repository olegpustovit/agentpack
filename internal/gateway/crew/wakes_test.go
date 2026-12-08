package crew

import (
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

const wakeOwner = "wake-owner"

func wakeOK(t *testing.T, err error) {
	t.Helper()
	if err != nil {
		t.Fatal(err)
	}
}

func wakeTime(t *testing.T, value string) time.Time {
	t.Helper()
	parsed, err := time.Parse(time.RFC3339, value)
	wakeOK(t, err)
	return parsed
}

func wakeFixture(t *testing.T) (*WakeScheduler, *time.Time, state.CrewAgent, state.CrewThread) {
	t.Helper()
	store, err := state.Open(t.TempDir())
	wakeOK(t, err)
	t.Cleanup(func() { wakeOK(t, store.Close()) })
	ctx := t.Context()
	node, err := store.NodeID(ctx)
	wakeOK(t, err)
	_, err = store.DB.ExecContext(ctx, "INSERT INTO users(email,incarnation,role) VALUES ('owner@example.test',?,'owner'),('other@example.test','other','owner')", wakeOwner)
	wakeOK(t, err)
	_, err = store.DB.ExecContext(ctx, "INSERT INTO mesh_settings(key,value) VALUES ('main_node',?),('main_epoch','1')", node)
	wakeOK(t, err)
	_, err = store.ClaimCrewAuthority(ctx, 1)
	wakeOK(t, err)
	agent, err := store.SaveCrewAgent(ctx, wakeOwner, state.CrewAgent{Name: "Agent", BudgetReplies: 50})
	wakeOK(t, err)
	thread, err := store.SaveCrewThread(ctx, wakeOwner, state.CrewThread{Title: "Wakes"}, []string{agent.ID})
	wakeOK(t, err)
	now := time.Now().UTC().Truncate(time.Millisecond)
	return &WakeScheduler{Store: store, Clock: func() time.Time { return now }}, &now, agent, thread
}

func createWake(t *testing.T, s *WakeScheduler, a state.CrewAgent, thread state.CrewThread, kind string, spec state.CrewWakeSchedule) state.CrewWake {
	t.Helper()
	w := state.CrewWake{AgentID: a.ID, ThreadID: thread.ID, Name: kind, Kind: kind, Spec: spec, Enabled: true}
	wakeOK(t, configureWake(&w, state.CrewWake{}, s.now(), false))
	saved, err := s.Store.SaveCrewWake(t.Context(), wakeOwner, w)
	wakeOK(t, err)
	return saved
}

func currentWake(t *testing.T, s *WakeScheduler, id string) state.CrewWake {
	t.Helper()
	wake, err := s.Store.CrewWake(t.Context(), wakeOwner, id)
	wakeOK(t, err)
	return wake
}

func wakeRuns(t *testing.T, s *WakeScheduler, w state.CrewWake, want int) []state.CrewWakeRun {
	t.Helper()
	rows, err := s.Store.CrewWakeRuns(t.Context(), wakeOwner, w)
	wakeOK(t, err)
	if len(rows) != want {
		t.Fatalf("got %d runs, want %d: %+v", len(rows), want, rows)
	}
	return rows
}

func tickWake(t *testing.T, s *WakeScheduler) {
	t.Helper()
	_, err := s.tick(t.Context())
	wakeOK(t, err)
}

func finishWake(t *testing.T, s *WakeScheduler, w state.CrewWake, status string, visible bool) {
	t.Helper()
	turn, err := s.Store.ClaimCrewTurn(t.Context(), wakeOwner, currentWake(t, s, w.ID).ActiveTurn, 1, s.now())
	wakeOK(t, err)
	_, err = s.Store.FinishCrewTurn(t.Context(), wakeOwner, turn.ID, 1, turn.Attempt, state.CrewTurnExecution{Status: status, Visible: visible}, s.now())
	wakeOK(t, err)
}

func TestWakeDailyWallTime(t *testing.T) {
	for _, tt := range []struct{ zone, clock, after, want string }{
		{"America/New_York", "01:30", "2026-11-01T04:30:00Z", "2026-11-01T05:30:00Z"},
		{"America/New_York", "01:30", "2026-11-01T05:30:00Z", "2026-11-02T06:30:00Z"},
		{"America/New_York", "02:30", "2026-03-08T05:00:00Z", "2026-03-09T06:30:00Z"},
		{"Australia/Lord_Howe", "01:45", "2026-04-04T14:00:00Z", "2026-04-04T14:45:00Z"},
		{"Pacific/Apia", "09:00", "2011-12-29T20:00:00Z", "2011-12-30T19:00:00Z"},
	} {
		got, err := nextDaily(state.CrewWakeSchedule{Time: tt.clock, TZ: tt.zone}, wakeTime(t, tt.after))
		wakeOK(t, err)
		if !got.Equal(wakeTime(t, tt.want)) {
			t.Errorf("%s after %s = %s, want %s", tt.zone, tt.after, got, tt.want)
		}
	}
	for _, spec := range []state.CrewWakeSchedule{{Time: "2:30", TZ: "UTC"}, {Time: "02:30", TZ: "Local"}, {Time: "02:30", TZ: "no/such-zone"}} {
		if _, err := nextDaily(spec, time.Now()); !errors.Is(err, state.ErrCrewInvalid) {
			t.Errorf("invalid daily input: %v", err)
		}
	}
}

func TestWakeCatchesUpOnceAndPauseWins(t *testing.T) {
	s, now, a, thread := wakeFixture(t)
	*now = wakeTime(t, "2026-03-06T06:00:00Z")
	w := createWake(t, s, a, thread, "daily", state.CrewWakeSchedule{Time: "02:30", TZ: "America/New_York"})
	*now = wakeTime(t, "2026-03-09T14:00:00Z")
	caughtUp := false
	s.CaughtUp = func() bool { return caughtUp }
	tickWake(t, s)
	wakeRuns(t, s, w, 0)
	caughtUp = true
	wakeOK(t, s.schedule(t.Context(), 1, w, *now))
	wakeOK(t, s.schedule(t.Context(), 1, w, *now))
	tickWake(t, s)
	run := wakeRuns(t, s, w, 1)[0]
	if run.Slot != fmt.Sprintf("due:%d", w.NextDue) || run.Status != "queued" {
		t.Fatalf("run: %+v", run)
	}
	current := currentWake(t, s, w.ID)
	if got, want := time.UnixMilli(current.NextDue), wakeTime(t, "2026-03-10T06:30:00Z"); !got.Equal(want) {
		t.Fatalf("due %s, want %s", got, want)
	}
	if _, err := s.claim(t.Context(), wakeOwner, 2, current, state.CrewWakeSlot{Key: "stale", Manual: true}, *now, ""); !errors.Is(err, state.ErrCrewUnavailable) {
		t.Fatalf("stale epoch: %v", err)
	}
	current.Enabled = false
	_, err := s.Store.SaveCrewWake(t.Context(), wakeOwner, current)
	wakeOK(t, err)
	if _, err = s.Store.ClaimCrewTurn(t.Context(), wakeOwner, run.TurnID, 1, *now); !errors.Is(err, state.ErrCrewConflict) {
		t.Fatalf("dispatch after disable: %v", err)
	}
	if got := wakeRuns(t, s, w, 1)[0].Status; got != "canceled" {
		t.Fatalf("run status = %s", got)
	}
}

func TestWakeRoutesManualExpiryAndHistory(t *testing.T) {
	s, now, a, thread := wakeFixture(t)
	node, err := s.Store.NodeID(t.Context())
	wakeOK(t, err)
	handler := http.NewServeMux()
	New(s.Store, &fakeHost{node: node}, nil).Register(handler, s)
	request := func(account, method, path, body string, want int) *httptest.ResponseRecorder {
		t.Helper()
		r := httptest.NewRequest(method, "/api/crew/wakes"+path, strings.NewReader(body))
		r = r.WithContext(session.WithActor(r.Context(), session.Actor{Kind: "browser", Incarnation: account}))
		r.Header.Set("Idempotency-Key", "repeat")
		rec := httptest.NewRecorder()
		handler.ServeHTTP(rec, r)
		if rec.Code != want {
			t.Fatalf("%s %s: %d want %d: %s", method, path, rec.Code, want, rec.Body)
		}
		return rec
	}
	request("", "GET", "", "", 404)
	request(wakeOwner, "POST", "", "{\"kind\":\"invalid\"}", 400)
	rec := request(wakeOwner, "POST", "", fmt.Sprintf(`{"name":"daily","kind":"daily","agent_id":%q,"thread_id":%q,"spec":{"time":"10:30","tz":"UTC"},"enabled":false}`, a.ID, thread.ID), 200)
	var created wakeResponse
	wakeOK(t, json.Unmarshal(rec.Body.Bytes(), &created))
	if created.NextDue == "" || created.ExpiresAt == "" || created.Enabled {
		t.Fatalf("unexpected response: %s", rec.Body)
	}
	id := "/" + created.ID
	request("other", "GET", id+"/runs", "", 404)
	request("other", "POST", id+"/run", "", 404)
	request(wakeOwner, "GET", "", "", 200)
	request(wakeOwner, "PATCH", id, `{"rev":999,"enabled":true}`, 409)
	request(wakeOwner, "POST", id+"/run", "", 202)
	request(wakeOwner, "POST", id+"/run", "", 202)
	w := currentWake(t, s, created.ID)
	wakeRuns(t, s, w, 1)
	finishWake(t, s, w, "completed", true)
	request(wakeOwner, "GET", id+"/runs", "", 200)
	w = currentWake(t, s, w.ID)
	request(wakeOwner, "PATCH", id, fmt.Sprintf(`{"rev":%d,"enabled":true}`, w.Rev), 200)
	*now = now.Add(wakeLifetime)
	tickWake(t, s)
	w = currentWake(t, s, w.ID)
	if w.Enabled || w.LastStatus != "expired" {
		t.Fatalf("expiration: %+v", w)
	}
	request(wakeOwner, "PATCH", id, fmt.Sprintf(`{"rev":%d,"enabled":true,"renew":true}`, w.Rev), 200)
	w = currentWake(t, s, w.ID)
	if !w.Enabled || w.ExpiresAt != now.Add(wakeLifetime).UnixMilli() {
		t.Fatalf("renewal: %+v", w)
	}
	request(wakeOwner, "DELETE", id, "", 400)
	request(wakeOwner, "DELETE", id+fmt.Sprintf("?rev=%d", w.Rev), "", 204)
	request(wakeOwner, "GET", id+"/runs", "", 404)
}

func TestWakeRunOutcomesAndInterval(t *testing.T) {
	s, now, a, thread := wakeFixture(t)
	for _, tt := range []struct {
		status string
		n      int
	}{{"failed", 3}, {"completed", 10}} {
		w := createWake(t, s, a, thread, "daily", state.CrewWakeSchedule{Time: "01:00", TZ: "UTC"})
		for i := range tt.n {
			w = currentWake(t, s, w.ID)
			_, err := s.claim(t.Context(), wakeOwner, 1, w, state.CrewWakeSlot{Key: fmt.Sprint(i), Manual: true, Status: "queued"}, *now, "")
			wakeOK(t, err)
			finishWake(t, s, w, tt.status, false)
			w = currentWake(t, s, w.ID)
			if _, err = s.claim(t.Context(), wakeOwner, 1, w, state.CrewWakeSlot{Key: "too soon", Manual: true, Status: "queued"}, *now, ""); !errors.Is(err, state.ErrCrewBusy) {
				t.Fatalf("interval: %v", err)
			}
			if w.Enabled != (i < tt.n-1) {
				t.Fatalf("threshold: %+v", w)
			}
			*now = now.Add(state.CrewWakeInterval)
		}
		wakeRuns(t, s, w, tt.n)
	}
}

func TestWakeOnceDisablesAfterFinishing(t *testing.T) {
	s, now, a, thread := wakeFixture(t)
	due := now.Add(time.Hour)
	w := createWake(t, s, a, thread, "once", state.CrewWakeSchedule{Time: due.Format(time.RFC3339Nano)})
	*now = due.Add(time.Hour)
	tickWake(t, s)
	finishWake(t, s, w, "needs_you", false)
	tickWake(t, s)
	wakeRuns(t, s, w, 1)
	if w = currentWake(t, s, w.ID); w.Enabled || w.SilentRuns != 0 || w.LastStatus != "needs_you" {
		t.Fatalf("once completion: %+v", w)
	}
}

func TestWakeBuildTransitions(t *testing.T) {
	s, now, a, thread := wakeFixture(t)
	finished := createWake(t, s, a, thread, "build_finished", state.CrewWakeSchedule{})
	needs := createWake(t, s, a, thread, "build_needs_you", state.CrewWakeSchedule{ProjectKey: "github.com/owner/project"})
	ctx := t.Context()
	db := s.Store.DB
	for _, build := range []struct {
		id, inc, project string
		linked           bool
	}{
		{"ours", wakeOwner, "github.com/owner/project", true},
		{"unlinked", wakeOwner, "github.com/owner/project", false},
		{"wrong-inc", "other", "github.com/owner/project", true},
		{"wrong-project", wakeOwner, "github.com/owner/different", true},
	} {
		_, err := db.ExecContext(ctx, `INSERT INTO sessions(id,owner_email,started_by,project_key,conversation_state,node_id) VALUES (?,'owner@example.test',json_object('incarnation',?),?,'working',`+state.LocalNodeSQL+`)`, build.id, build.inc, build.project)
		wakeOK(t, err)
		if build.linked {
			_, err = s.Store.AppendItem(ctx, wakeOwner, state.CrewItem{ThreadID: thread.ID, Kind: "build", AuthorKind: "system", OpID: build.id, Body: json.RawMessage(fmt.Sprintf(`{"session_id":%q}`, build.id))})
			wakeOK(t, err)
		}
	}
	*now = now.Add(time.Minute)
	_, err := db.ExecContext(ctx, `INSERT INTO conversation_events(session_id,seq,body) SELECT id,1,json_object('ts',?,'kind','permission_request') FROM sessions WHERE id<>'ours'`, now.UnixMilli())
	wakeOK(t, err)
	s.OnSessionChange(ctx, "unlinked", "needs_you")
	select {
	case <-s.signal():
	default:
		t.Fatal("session notification lost")
	}
	tickWake(t, s)
	wakeRuns(t, s, needs, 0)
	_, err = db.ExecContext(ctx, `UPDATE sessions SET conversation_state='needs_you' WHERE id='ours'`)
	wakeOK(t, err)
	tickWake(t, s)
	wakeRuns(t, s, needs, 1)
	finishWake(t, s, needs, "completed", true)
	*now = now.Add(time.Minute)
	_, err = db.ExecContext(ctx, `INSERT INTO conversation_events(session_id,seq,body) VALUES ('ours',1,json_object('ts',?,'kind','turn_end'))`, now.UnixMilli())
	wakeOK(t, err)
	tickWake(t, s)
	finishWake(t, s, finished, "completed", true)
	*now = now.Add(state.CrewWakeInterval)
	tickWake(t, s)
	runs := wakeRuns(t, s, finished, 1)
	if !strings.HasPrefix(runs[0].Slot, "event:ours:") {
		t.Fatalf("build slot: %+v", runs[0])
	}
	wakeRuns(t, s, needs, 1)
}
