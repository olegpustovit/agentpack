package gateway

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"slices"
	"strings"
	"testing"

	runtimecrew "github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestCrewGatewayStateInvalidation(t *testing.T) {
	g, origin := identityGateway(t, t.TempDir(), nil)
	ctx := t.Context()
	if _, err := g.store.DB.Exec("UPDATE users SET incarnation = ? WHERE email = ?", "crew-owner", testBrowserEmail); err != nil {
		t.Fatal(err)
	}
	before, err := g.stateDigest(ctx)
	if err != nil {
		t.Fatal(err)
	}
	r := httptest.NewRequest("POST", origin.String()+"/api/crew/agents", strings.NewReader(`{"job":"Review release notes","seed":42}`))
	r.Header.Set("Authorization", "Bearer "+g.local.Secret)
	w := httptest.NewRecorder()
	g.Handler().ServeHTTP(w, r)
	if w.Code != 200 {
		t.Fatalf("create crew agent: %d %s", w.Code, w.Body.String())
	}
	var wire struct {
		ID        string `json:"id"`
		Rev       int64  `json:"rev"`
		Seed      int    `json:"seed"`
		CreatedAt string `json:"created_at"`
	}
	if err := json.Unmarshal(w.Body.Bytes(), &wire); err != nil {
		t.Fatal(err)
	}
	if wire.Seed != 42 || !strings.HasSuffix(wire.CreatedAt, "Z") {
		t.Fatal(w.Body.String())
	}
	r = httptest.NewRequest("PATCH", origin.String()+"/api/crew/agents/"+wire.ID, strings.NewReader(fmt.Sprintf(`{"job":"Review docs","rev":%d}`, wire.Rev)))
	r.Header.Set("Authorization", "Bearer "+g.local.Secret)
	w = httptest.NewRecorder()
	g.Handler().ServeHTTP(w, r)
	if w.Code != http.StatusOK || !strings.Contains(w.Body.String(), "Review docs") {
		t.Fatalf("update crew agent: %d %s", w.Code, w.Body.String())
	}
	after, err := g.stateDigest(ctx)
	if err != nil {
		t.Fatal(err)
	}
	tables := g.changedTables(ctx, before, after)
	if !slices.Contains(tables, "crew_agents") {
		t.Fatalf("crew tables = %v", tables)
	}
}

func TestCrewProxyStatusPreservesOldPeerAndMasksTransportFailure(t *testing.T) {
	for _, code := range []int{http.StatusBadGateway, http.StatusServiceUnavailable, http.StatusGatewayTimeout, http.StatusNotFound} {
		target := httptest.NewRecorder()
		proxy := &crewForwardResponse{ResponseWriter: target}
		http.Error(proxy, "upstream", code)
		if code == http.StatusNotFound {
			if target.Code != code || !strings.Contains(target.Body.String(), "upstream") {
				t.Fatalf("legacy route response %d %s", target.Code, target.Body)
			}
		} else if target.Code != http.StatusServiceUnavailable || strings.TrimSpace(target.Body.String()) != `{"error":"thread_offline"}` {
			t.Fatalf("unavailable response %d %s", target.Code, target.Body)
		}
	}
}

func TestCrewRuntimeLendsClaudeSignInOnlyToTheOwner(t *testing.T) {
	if !runtimecrew.Supported("claude") {
		t.Skip("crew isolation is unavailable")
	}
	g, _ := identityGateway(t, t.TempDir(), nil)
	ctx := t.Context()
	if _, err := g.store.DB.Exec("UPDATE users SET incarnation = 'crew-owner', role = 'owner' WHERE email = ?", testBrowserEmail); err != nil {
		t.Fatal(err)
	}
	if _, err := g.store.DB.Exec("INSERT INTO users(email, role, incarnation) VALUES('member@example.com', 'member', 'crew-member')"); err != nil {
		t.Fatal(err)
	}
	if _, err := g.crewRuntime(ctx, "claude", runtimecrew.Binding{AccountID: "crew-member"}); err == nil || !strings.Contains(err.Error(), "owner") {
		t.Fatalf("member got the owner's sign-in: %v", err)
	}
	// A web UI sign-out is an empty shared row; the local file must not be used behind it.
	if err := g.publishAgentCredential(ctx, "claude/.credentials.json", sharedAgentCredential{Rev: 1, Modified: 1}); err != nil {
		t.Fatal(err)
	}
	if _, err := g.crewRuntime(ctx, "claude", runtimecrew.Binding{AccountID: "crew-owner"}); err == nil || !strings.Contains(err.Error(), "not signed in") {
		t.Fatalf("signed-out owner: %v", err)
	}
	binding := runtimecrew.Binding{AccountID: "crew-owner"}
	if name, _, err := g.crewTurnRuntime(ctx, "", binding); err == nil || name != "" {
		t.Fatalf("Auto selected a signed-out harness: %q, %v", name, err)
	}
	g.options.CrewRuntime = func(_ context.Context, b runtimecrew.Binding) (network.CrewRuntime, error) {
		if b != binding {
			t.Fatalf("provisioned for the wrong binding: %+v", b)
		}
		return network.CrewRuntime{}, nil
	}
	if name, _, err := g.crewTurnRuntime(ctx, "", binding); err != nil || name != "claude" {
		t.Fatalf("Auto resolved to %q, %v", name, err)
	}
}

func TestCrewOfflineOwnerKeepsThreadHistoryReadable(t *testing.T) {
	g, origin := identityGateway(t, t.TempDir(), nil)
	ctx := t.Context()
	if _, err := g.store.DB.Exec("UPDATE users SET incarnation='crew-owner' WHERE email=?", testBrowserEmail); err != nil {
		t.Fatal(err)
	}
	agent, err := g.store.SaveCrewAgent(ctx, "crew-owner", state.CrewAgent{Name: "Pip"})
	if err != nil {
		t.Fatal(err)
	}
	thread, err := g.store.SaveCrewThread(ctx, "crew-owner", state.CrewThread{}, []string{agent.ID})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := g.store.AppendItem(ctx, "crew-owner", state.CrewItem{ThreadID: thread.ID, AuthorKind: "owner", Kind: "message", Body: json.RawMessage("\"saved history\""), OpID: "saved"}); err != nil {
		t.Fatal(err)
	}
	if _, err := g.store.DB.Exec("UPDATE crew_threads SET node_id='unreachable-node' WHERE id=?", thread.ID); err != nil {
		t.Fatal(err)
	}
	path := origin.String() + "/api/crew/threads/" + thread.ID + "/items"
	for _, req := range []struct {
		method, body, text string
		status             int
	}{
		{http.MethodGet, "", "saved history", http.StatusOK},
		{http.MethodPost, "{\"op_id\":\"offline\",\"text\":\"hello\"}", "{\"error\":\"thread_offline\"}", http.StatusServiceUnavailable},
	} {
		r := httptest.NewRequest(req.method, path, strings.NewReader(req.body))
		r.Header.Set("Authorization", "Bearer "+g.local.Secret)
		w := httptest.NewRecorder()
		g.Handler().ServeHTTP(w, r)
		if w.Code != req.status || !strings.Contains(w.Body.String(), req.text) {
			t.Fatalf("%s: %d %s", req.method, w.Code, w.Body)
		}
	}
}
