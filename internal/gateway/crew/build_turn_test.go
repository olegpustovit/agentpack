package crew

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"testing"
	"time"

	runtimecrew "github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

// An owner message starts a Crew turn whose chat calls start_build through the session tool path, with no
// project list configured: Ask posts one approval that starts one Build, Auto starts it, Never refuses, and a
// call after the turn ended is refused as no active turn.
func TestOwnerTurnStartsBuildThroughSessionTool(t *testing.T) {
	for _, policy := range []string{"ask", "auto", "never"} {
		t.Run(policy, func(t *testing.T) {
			s, h, mux, thread, ids := fixture(t, 1)
			ctx := t.Context()
			agent, err := s.store.CrewAgent(ctx, "owner", ids[0])
			ok(t, err)
			agent.Builds, agent.BuildsMax = policy, 1
			_, err = s.store.SaveCrewAgent(ctx, "owner", agent)
			ok(t, err)
			node, err := s.store.NodeID(ctx)
			ok(t, err)
			seedCheckout(t, s.store, "checkout", node, "example.com/repo")
			var starts []state.CrewBuild
			s.builds.Start = func(_ context.Context, _ string, b state.CrewBuild) error {
				starts = append(starts, b)
				return nil
			}
			h.sessionID = "crew-chat"
			actor := session.Actor{Kind: "mcp", Account: true, Incarnation: "owner", Chat: "crew-chat"}
			link := session.CrewLink{TurnChat: true, ThreadID: thread.ID, AgentID: ids[0]}
			call := func() (json.RawMessage, error) {
				return s.CallSessionTool(context.WithoutCancel(ctx), actor, link, "start_build", json.RawMessage(`{"project_key":"example.com/repo","objective":"Fix it","done_when":"Tests pass"}`))
			}
			type result struct {
				out json.RawMessage
				err error
			}
			results := make(chan result, 1)
			h.launch = func(context.Context, state.CrewAgent, string, runtimecrew.Binding) (runtimecrew.Result, error) {
				out, err := call()
				results <- result{out, err}
				return runtimecrew.Result{Message: "Requested"}, nil
			}
			start(t, s)
			w := request(mux, "POST", "/api/crew/threads/"+thread.ID+"/items", string(jsonBody(postInput{OpID: "ask", Text: "Fix the bug"})), "owner", "browser")
			status(t, w, 200)
			var got result
			select {
			case got = <-results:
			case <-time.After(5 * time.Second):
				t.Fatal("turn never launched")
			}
			if policy == "never" {
				if !errors.Is(got.err, state.ErrCrewBuildsOff) {
					t.Fatalf("never: %v", got.err)
				}
				return
			}
			ok(t, got.err)
			var item state.CrewItem
			ok(t, json.Unmarshal(got.out, &item))
			var build state.CrewBuild
			ok(t, json.Unmarshal(item.Body, &build))
			if build.Machine != node {
				t.Fatalf("machine = %q, want the checkout's %q", build.Machine, node)
			}
			if policy == "ask" {
				if item.Kind != "build_request" || len(starts) != 0 {
					t.Fatalf("ask: %+v, %d starts", item, len(starts))
				}
				for range 2 { // A repeated approval starts nothing more.
					w := request(mux, "POST", fmt.Sprintf("/api/crew/threads/%s/items/%d/answer", thread.ID, item.Seq), `{"op_id":"approve","value":"Start"}`, "owner", "browser")
					status(t, w, 200)
				}
			}
			if len(starts) != 1 || starts[0].ProjectKey != "example.com/repo" || starts[0].Machine != node {
				t.Fatalf("starts = %+v", starts)
			}
			deadline := time.Now().Add(5 * time.Second)
			for {
				if _, err := call(); errors.Is(err, runtimecrew.ErrNoActiveTurn) {
					break
				} else if time.Now().After(deadline) {
					t.Fatalf("call after the turn: %v", err)
				}
				time.Sleep(10 * time.Millisecond)
			}
		})
	}
}
