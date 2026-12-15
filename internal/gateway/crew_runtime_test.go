package gateway

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/modelcontextprotocol/go-sdk/mcp"
	"github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestCrewRuntimeReusesChatAndCancelsPrompt(t *testing.T) {
	home := t.TempDir()
	var g *Gateway
	var starts int
	var cancels atomic.Int32
	prompted := make(chan struct{}, 1)
	g, _ = identityGateway(t, home, func(ctx context.Context, info session.SessionInfo, _ string) (string, error) {
		starts++
		if !info.Tools || !info.CodeMode || info.CrewLink == nil || !info.CrewLink.TurnChat {
			t.Error("crew chat lost launch settings")
		}
		// The worker refuses to persist an ACP owner without a user and a machine.
		if owner := info.StartedBy; owner == nil || owner.User == "" || owner.Node == "" && owner.StableNodeID == "" {
			t.Errorf("crew chat owner %+v cannot be recorded", owner)
		}
		log, err := network.NewConversationLog(ctx, g.store, info.ID, func(err error) { t.Error(err) }, nil)
		if err != nil {
			return "", err
		}
		t.Cleanup(func() { _ = log.Close() })
		var activeAttempt atomic.Value
		activeAttempt.Store("")
		worker := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			switch r.Method + " " + r.URL.Path {
			case "POST /conversation/prompt":
				prompt, _, ok := network.ReadPromptRequest(w, r)
				if !ok {
					return
				}
				log.Append("prompt", 1, network.PromptLogPayload(prompt))
				if !strings.Contains(prompt.Text, "tools.sh runs shell commands on this machine") {
					t.Error("crew prompt does not say where the agent runs")
				}
				if strings.HasSuffix(prompt.Text, "hold") {
					activeAttempt.Store(prompt.QueueID)
					prompted <- struct{}{}
				} else {
					log.Append("agent_message_chunk", 2, json.RawMessage(`{"text":{"text":"ready"}}`))
					log.Append("turn_end", 3, json.RawMessage(`{"stopReason":"end_turn"}`))
				}
			case "DELETE /conversation/crew-attempts/" + activeAttempt.Load().(string):
				w.WriteHeader(http.StatusNoContent)
				cancels.Add(1)
				log.Append("turn_end", 3, json.RawMessage(`{"stopReason":"cancelled"}`))
			default:
				http.NotFound(w, r)
			}
			if err := log.Flush(); err != nil {
				t.Error(err)
			}
		}))
		t.Cleanup(worker.Close)
		dir := filepath.Join(home, "network", "sessions", info.ID)
		if err := os.MkdirAll(dir, 0700); err != nil {
			return "", err
		}
		if err := network.PublishWorkerEndpoint(dir, network.WorkerRecord{ID: info.ID, Address: strings.TrimPrefix(worker.URL, "http://"), Secret: strings.Repeat("w", 64)}); err != nil {
			return "", err
		}
		log.Append("agent_configuration", 1, json.RawMessage(`{"configOptions":[{"id":"stream","currentValue":true},{"id":"model","currentValue":"default-model"}]}`))
		if err := log.Flush(); err != nil {
			return "", err
		}
		_, err = g.store.DB.ExecContext(ctx, "UPDATE sessions SET conversation_state='idle',agent_session_id=? WHERE id=?", "native-"+info.ID, info.ID)
		return info.ID, err
	})
	ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
	defer cancel()
	check := func(err error) {
		t.Helper()
		if err != nil {
			t.Fatal(err)
		}
	}
	_, err := g.store.DB.Exec("UPDATE users SET incarnation='owner',role='owner' WHERE email=?", testBrowserEmail)
	check(err)
	agent, err := g.store.SaveCrewAgent(ctx, "owner", state.CrewAgent{Name: "Pip"})
	check(err)
	thread, err := g.store.SaveCrewThread(ctx, "owner", state.CrewThread{}, []string{agent.ID})
	check(err)
	_, turn, err := g.store.AppendItemAndEnqueue(ctx, "owner", state.CrewItem{ThreadID: thread.ID, AuthorKind: "owner", Kind: "message", Body: json.RawMessage(`{"text":"Start"}`), OpID: "post"}, state.CrewTurn{AgentID: agent.ID})
	check(err)
	turn, err = g.store.ClaimCrewTurn(ctx, "owner", turn.ID, time.Now())
	check(err)
	binding := crew.Binding{AccountID: "owner", ThreadID: thread.ID, AgentID: agent.ID, TurnID: turn.ID, Attempt: turn.Attempt}
	first, err := g.crewRuntime().RunCrewTurn(ctx, agent, "claude", "", func(_ context.Context, _, model string) (string, []crew.Image, error) {
		if model != "default-model" {
			t.Fatalf("model = %q", model)
		}
		return "run", nil, nil
	}, binding)
	check(err)
	if first.Message != "ready" || first.SessionID == "" {
		t.Fatalf("first turn = %+v", first)
	}
	ownerCtx := session.WithActor(ctx, session.Actor{Kind: "browser", Account: true, User: testBrowserEmail, Incarnation: "owner"})
	listed, err := g.Sessions(ownerCtx, "", true)
	check(err)
	if slices.ContainsFunc(listed, func(info session.SessionInfo) bool { return info.ID == first.SessionID }) {
		t.Fatal("turn chat appeared in the Build list")
	}
	recent, err := network.RecentIn(ctx, g.store.Reader)
	check(err)
	if len(recent) != 0 {
		t.Fatalf("agent workspace appeared in recent folders: %+v", recent)
	}
	_, err = g.store.FinishCrewTurn(ctx, "owner", turn.ID, turn.Attempt, state.CrewTurnExecution{Status: "completed"}, time.Now())
	check(err)
	_, turn, err = g.store.AppendItemAndEnqueue(ctx, "owner", state.CrewItem{ThreadID: thread.ID, AuthorKind: "owner", Kind: "message", Body: json.RawMessage(`{"text":"Continue"}`), OpID: "next"}, state.CrewTurn{AgentID: agent.ID})
	check(err)
	turn, err = g.store.ClaimCrewTurn(ctx, "owner", turn.ID, time.Now())
	check(err)
	binding.TurnID, binding.Attempt = turn.ID, turn.Attempt
	turnCtx, stop := context.WithCancel(ctx)
	defer stop()
	go func() {
		select {
		case <-prompted:
			stop()
		case <-turnCtx.Done():
		}
	}()
	second, err := g.crewRuntime().RunCrewTurn(turnCtx, agent, "claude", "", func(context.Context, string, string) (string, []crew.Image, error) { return "hold", nil, nil }, binding)
	g.starting.Wait()
	if !errors.Is(err, context.Canceled) || second.SessionID != first.SessionID || starts != 1 || cancels.Load() != 1 {
		t.Fatalf("starts=%d cancels=%d first=%s second=%s err=%v", starts, cancels.Load(), first.SessionID, second.SessionID, err)
	}
}

func TestCrewToolsAreVisibleOnlyInLinkedChats(t *testing.T) {
	h := newOAuthHarness(t)
	for _, linked := range []bool{false, true} {
		id := "session-unlinked"
		if linked {
			id = "session-linked"
		}
		token := chatFixture(t, h, id, "")
		if linked {
			if _, err := h.gateway.store.DB.Exec(`UPDATE sessions SET crew_link='{"thread_id":"thread","agent_id":"agent","turn_chat":true}' WHERE id=?`, id); err != nil {
				t.Fatal(err)
			}
		}
		client := mcpClient(t, h, token)
		listed, err := client.ListTools(t.Context(), nil)
		if err != nil {
			t.Fatal(err)
		}
		for _, name := range []string{"save_skill", "report_progress", "post_update"} {
			if found := slices.ContainsFunc(listed.Tools, func(tool *mcp.Tool) bool { return tool.Name == name }); found != linked {
				t.Fatalf("linked=%t %s=%t", linked, name, found)
			}
		}
		if _, err := h.gateway.store.DB.Exec("UPDATE sessions SET code_mode=1 WHERE id=?", id); err != nil {
			t.Fatal(err)
		}
		listed, err = client.ListTools(t.Context(), nil)
		if err != nil {
			t.Fatal(err)
		}
		if found := slices.ContainsFunc(listed.Tools, func(tool *mcp.Tool) bool {
			return tool.Name == "execute" && strings.Contains(tool.Description, "save_skill(") && strings.Contains(tool.Description, "report_progress(")
		}); found != linked {
			t.Fatalf("linked=%t execute has save_skill=%t", linked, found)
		}
	}
}
