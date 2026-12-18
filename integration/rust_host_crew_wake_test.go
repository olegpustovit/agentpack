package integration

import (
	"context"
	"crypto/sha256"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/state"
	"github.com/olegpustovit/agentpack/internal/state/statetest"
)

// The gated Rust worker fixture consumes the same cases and checks the same durable state.
func TestRustCrewWakeOutcomesGoParity(t *testing.T) {
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	data, err := os.ReadFile("../rustlibs/host/src/gateway/crew_tool_auth/tests/wake_cases.json")
	if err != nil {
		t.Fatal(err)
	}
	var cases []struct {
		Name         string `json:"name"`
		Outcome      string `json:"outcome"`
		Want         string `json:"want"`
		Reply        bool   `json:"reply,omitempty"`
		Once         bool   `json:"once,omitempty"`
		Expires      bool   `json:"expires,omitempty"`
		Replaced     bool   `json:"replaced,omitempty"`
		Failures     int    `json:"failures"`
		Silent       int    `json:"silent"`
		WantEnabled  bool   `json:"want_enabled"`
		WantFailures int    `json:"want_failures"`
		WantSilent   int    `json:"want_silent"`
	}
	if err := json.Unmarshal(data, &cases); err != nil {
		t.Fatal(err)
	}
	recorded := cases[:0:0]
	for _, tc := range cases {
		t.Run(tc.Name, func(t *testing.T) {
			must := func(err error) {
				t.Helper()
				if err != nil {
					t.Fatal(err)
				}
			}
			const account, thread, agent, id, key = "fixture-account", "fixture-thread", "fixture-agent", "fixture-wake", "fixture-schedule"
			const slot = "due:11000"
			ctx := context.Background()
			s := statetest.Open(t, t.TempDir())
			_, err := s.DB.Exec(`
				UPDATE local_node SET node_id='fixture-node';
				INSERT INTO users(email,incarnation,role) VALUES('owner@example.com','fixture-account','owner');
				INSERT INTO crew_agents(id,account) VALUES('fixture-agent','fixture-account');
				INSERT INTO crew_threads(id,account,node_id) VALUES('fixture-thread','fixture-account','fixture-node');
				INSERT INTO crew_members(thread_id,agent_id,account,spec) VALUES('fixture-thread','fixture-agent','fixture-account','{"active":true,"joined_seq":1}');`)
			must(err)
			wake := state.CrewWake{ID: id, ThreadID: thread, AgentID: agent, ScheduleKey: key, Rev: 1,
				Name: "Synthetic wake", Kind: "daily", Enabled: true, NextDue: 11000, Failures: tc.Failures, SilentRuns: tc.Silent}
			nextDue := int64(22000)
			if tc.Once {
				wake.Kind, nextDue = "once", 0
			}
			if tc.Expires {
				wake.ExpiresAt = 12000
			}
			spec, err := json.Marshal(wake)
			must(err)
			_, err = s.DB.Exec("INSERT INTO crew_wakes(id,account,thread_id,agent_id,spec) VALUES(?,?,?,?,?)", id, account, thread, agent, string(spec))
			must(err)
			item := state.CrewItem{Body: json.RawMessage(`{"wake_id":"fixture-wake","slot":"due:11000","status":"queued"}`)}
			trigger := state.CrewWakeSlot{DueAt: 11000, NextDue: nextDue, Status: "queued", SourceSince: 9000, CIState: "success"}
			now := time.UnixMilli(trigger.DueAt)
			if claimed, err := s.ClaimCrewWakeSlot(ctx, account, wake, trigger, now, &item); err != nil || !claimed {
				t.Fatalf("initial slot claim = %v, %v", claimed, err)
			}
			duplicate := func() {
				t.Helper()
				if claimed, err := s.ClaimCrewWakeSlot(ctx, account, wake, trigger, now, &item); err != nil || claimed {
					t.Fatalf("duplicate slot claim = %v, %v", claimed, err)
				}
			}
			duplicate()
			turn := fmt.Sprintf("wake:%s:%x", id, sha256.Sum256([]byte(slot)))
			current, err := s.ClaimCrewTurn(ctx, account, turn, time.UnixMilli(13000))
			wantCI, wantRev := "success", int64(1)
			if tc.Expires {
				if !errors.Is(err, state.ErrCrewConflict) || current.Status != "canceled" || current.Attempt != 0 {
					t.Fatalf("expired turn = %s/%d, %v", current.Status, current.Attempt, err)
				}
			} else {
				must(err)
				if current.Attempt != 1 || current.TriggerSeq != 1 || current.ChainRoot != turn || current.ChainDepth != 1 {
					t.Fatalf("claimed turn = %+v", current)
				}
				if tc.Replaced {
					wake, err := s.CrewWake(ctx, account, id)
					must(err)
					wake.Spec.Time = "12:00"
					_, err = s.SaveCrewWake(ctx, account, wake)
					must(err)
					wantCI, wantRev = "", 2
				}
				result := state.CrewTurnExecution{Status: tc.Outcome}
				if tc.Reply {
					_, err = s.FinishCrewTurnAndAppend(ctx, account, turn, 1, result, time.UnixMilli(14000),
						state.CrewItem{Kind: "message", Body: json.RawMessage(`{"text":"synthetic reply"}`), ReplyTo: 1, OpID: "final:" + turn})
				} else {
					_, err = s.FinishCrewTurn(ctx, account, turn, 1, result, time.UnixMilli(14000))
				}
				must(err)
				if _, err := s.FinishCrewTurn(ctx, account, turn, 1, result, time.UnixMilli(15000)); !errors.Is(err, state.ErrCrewConflict) {
					t.Fatalf("duplicate finish = %v", err)
				}
			}
			duplicate()
			out, err := s.CrewWake(ctx, account, id)
			must(err)
			if out.ActiveTurn != "" || out.Enabled != tc.WantEnabled || out.Failures != tc.WantFailures || out.SilentRuns != tc.WantSilent ||
				out.LastStatus != tc.Want || out.LastSlot != slot || out.LastRunAt != 11000 || out.NextDue != nextDue ||
				out.SourceSince != 9000 || out.CIState != wantCI || out.Rev != wantRev {
				t.Fatalf("persisted wake = %+v", out)
			}
			runs, err := s.CrewWakeRuns(ctx, account, out)
			must(err)
			if len(runs) != 1 || runs[0].Status != tc.Outcome || runs[0].Slot != slot || runs[0].TurnID != turn {
				t.Fatalf("wake runs = %+v", runs)
			}
			tc.Outcome = runs[0].Status
			tc.Want = out.LastStatus
			tc.WantEnabled = out.Enabled
			tc.WantFailures = out.Failures
			tc.WantSilent = out.SilentRuns
			recorded = append(recorded, tc)
		})
	}
	if len(recorded) != 0 && len(recorded) == len(cases) {
		recordGoParity(t, "outcomes.json", recorded)
	}
}
