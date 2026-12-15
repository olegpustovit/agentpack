package gateway

import (
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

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
		Workspace struct{ Node, Path string }
	}
	if err := json.Unmarshal(w.Body.Bytes(), &wire); err != nil {
		t.Fatal(err)
	}
	if wire.Seed != 42 || !strings.HasSuffix(wire.CreatedAt, "Z") {
		t.Fatal(w.Body.String())
	}
	if wire.Workspace.Node == "" || wire.Workspace.Path != filepath.Join(g.options.Home, "crew", "agents", wire.ID) {
		t.Fatalf("workspace = %+v", wire.Workspace)
	}
	if data, err := os.ReadFile(filepath.Join(wire.Workspace.Path, "agentpack.toml")); err != nil || len(data) != 0 {
		t.Fatalf("empty workspace manifest: %v", err)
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

func TestForwardCrewRefusesOnlyPeerTransport(t *testing.T) {
	r := httptest.NewRequest(http.MethodPost, "/api/crew/threads/x/items", nil)
	w := httptest.NewRecorder()
	(&Gateway{}).ForwardCrew(w, r.WithContext(withCaller(r.Context(), callerPeer)), "other")
	if w.Code != http.StatusServiceUnavailable || !strings.Contains(w.Body.String(), "thread_offline") {
		t.Fatal(w.Code, w.Body.String())
	}
}
