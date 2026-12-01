package gateway

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/state"
)

func TestUIUsageRejectsTextIDsAndRequiresBrowserSession(t *testing.T) {
	g, origin := identityGateway(t, t.TempDir(), nil)
	testBrowserSession(t, g.auth, testBrowserEmail, "browser")
	handler := g.Handler()
	post := func(body, token string) int {
		r := httptest.NewRequest("POST", origin.String()+"/api/telemetry", strings.NewReader(body))
		r.Header.Set("Origin", origin.String())
		if token != "" {
			r.AddCookie(&http.Cookie{Name: "agentpack_session", Value: token})
		}
		w := httptest.NewRecorder()
		handler.ServeHTTP(w, r)
		return w.Code
	}
	if code := post(`{"uses":[{"id":"Session row","route":"/sessions","device":"desktop","n":1}]}`, "browser"); code != 400 {
		t.Fatal("text-shaped id", code)
	}
	if code := post(`{"uses":[{"id":"toolbar.commands","route":"not-a-route","device":"desktop","n":1}]}`, "browser"); code != 400 {
		t.Fatal("bad route", code)
	}
	oversized := make([]any, 201)
	for i := range oversized {
		oversized[i] = map[string]any{"id": "toolbar.commands", "route": "/sessions", "device": "desktop", "n": 1}
	}
	body, _ := json.Marshal(map[string]any{"uses": oversized})
	if code := post(string(body), "browser"); code != 400 {
		t.Fatal("over-limit batch", code)
	}
	if code := post(`{"uses":[{"id":"toolbar.commands","route":"/sessions","device":"desktop","n":2}]}`, ""); code != 401 {
		t.Fatal("unauthenticated uses", code)
	}
	local := httptest.NewRequest("POST", origin.String()+"/api/telemetry", strings.NewReader(`{"uses":[{"id":"toolbar.commands","route":"/sessions","device":"desktop","n":1}]}`))
	local.Header.Set("Authorization", "Bearer "+g.local.Secret)
	w := httptest.NewRecorder()
	handler.ServeHTTP(w, local)
	if w.Code != 401 {
		t.Fatal("CLI bearer accepted uses", w.Code)
	}
	if code := post(`{"uses":[{"id":"toolbar.commands","route":"/_app/sessions/$machine/$sessionId","device":"desktop","n":3}]}`, "browser"); code != 204 {
		t.Fatal("valid uses", code)
	}
	if code := post(`{"uses":[{"id":"view.app.sessions","route":"/_app/sessions","device":"phone","n":1}]}`, "browser"); code != 204 {
		t.Fatal("view use", code)
	}
}

func TestUIUsageAggregatesByDayAndNeedsUpdateOnMissingRoute(t *testing.T) {
	g, origin := identityGateway(t, t.TempDir(), nil)
	testBrowserSession(t, g.auth, testBrowserEmail, "browser")
	day := time.Now().UTC().Format(time.DateOnly)
	if err := g.store.RecordUIUsage(t.Context(), day, []state.UIUsageRow{
		{Day: day, ID: "toolbar.commands", Route: "/sessions", Device: "desktop", N: 4},
		{Day: day, ID: "toolbar.commands", Route: "/sessions", Device: "phone", N: 2},
		{Day: day, ID: "view.app.sessions", Route: "/_app/sessions", Device: "desktop", N: 1},
		{Day: day, ID: "sidebar.work", Route: "/sessions", Device: "desktop", N: 1},
	}); err != nil {
		t.Fatal(err)
	}
	older := time.Now().UTC().AddDate(0, 0, -1).Format(time.DateOnly)
	if err := g.store.RecordUIUsage(t.Context(), older, []state.UIUsageRow{
		{Day: older, ID: "toolbar.commands", Route: "/sessions", Device: "desktop", N: 1},
	}); err != nil {
		t.Fatal(err)
	}
	handler := g.Handler()
	req := httptest.NewRequest("GET", origin.String()+"/api/ui-usage?days=30", nil)
	req.Header.Set("Origin", origin.String())
	req.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "browser"})
	rec := httptest.NewRecorder()
	handler.ServeHTTP(rec, req)
	if rec.Code != 200 {
		t.Fatalf("read %d %s", rec.Code, rec.Body)
	}
	var report uiUsageResponse
	if err := json.Unmarshal(rec.Body.Bytes(), &report); err != nil {
		t.Fatal(err)
	}
	if report.Days != 30 || len(report.Rows) != 2 || report.Rows[0].ID != "toolbar.commands" || report.Rows[0].Uses != 7 || report.Rows[0].Days != 2 {
		t.Fatalf("aggregate %+v", report)
	}
	if len(report.Viewed) != 1 || report.Viewed[0] != "view.app.sessions" {
		t.Fatalf("viewed %+v", report.Viewed)
	}
	missing := httptest.NewRequest("GET", origin.String()+"/api/ui-usage-missing", nil)
	missing.Header.Set("Origin", origin.String())
	missing.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "browser"})
	miss := httptest.NewRecorder()
	handler.ServeHTTP(miss, missing)
	if miss.Code != 404 || !strings.Contains(miss.Body.String(), "not found") {
		t.Fatalf("older peer shape %d %s", miss.Code, miss.Body)
	}
}

func TestUIUsagePruneKeeps180Days(t *testing.T) {
	g, _ := identityGateway(t, t.TempDir(), nil)
	now := time.Date(2026, 3, 1, 12, 0, 0, 0, time.UTC)
	keep := now.AddDate(0, 0, -10).Format(time.DateOnly)
	drop := now.AddDate(0, 0, -200).Format(time.DateOnly)
	if err := g.store.RecordUIUsage(t.Context(), keep, []state.UIUsageRow{{Day: keep, ID: "toolbar.commands", Route: "/", Device: "desktop", N: 1}}); err != nil {
		t.Fatal(err)
	}
	if err := g.store.RecordUIUsage(t.Context(), drop, []state.UIUsageRow{{Day: drop, ID: "toolbar.commands", Route: "/", Device: "desktop", N: 1}}); err != nil {
		t.Fatal(err)
	}
	n, err := g.store.PruneUIUsage(t.Context(), now, 180)
	if err != nil || n != 1 {
		t.Fatalf("prune %d %v", n, err)
	}
	rows, _, err := g.store.ListUIUsage(t.Context(), "1970-01-01")
	if err != nil || len(rows) != 1 || rows[0].ID != "toolbar.commands" || rows[0].Uses != 1 {
		t.Fatalf("kept %+v %v", rows, err)
	}
}
