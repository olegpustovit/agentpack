package gateway

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/acp"
	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state/statetest"
)

func TestUsageReportsPeerCoverageWithoutProbing(t *testing.T) {
	g, _ := identityGateway(t, t.TempDir(), nil)
	library, err := registry.NewWithStore(g.store, filepath.Join(g.options.Home, "registry"))
	if err != nil {
		t.Fatal(err)
	}
	g.options.Library.Store = library
	for _, id := range []string{"birch", "cedar", "ash", "maple"} {
		if err := g.options.Library.Store.EnrollPeer(id); err != nil {
			t.Fatal(err)
		}
	}
	if err := g.options.Library.Store.EnrollOwnMachine("library-only"); err != nil {
		t.Fatal(err)
	}
	now := time.Now().UTC().Truncate(time.Second)
	g.replicaStatus.Store("birch", replicaContact{Reachable: true, LastSuccess: now})
	g.replicaStatus.Store("cedar", replicaContact{LastSuccess: now, Error: "unreachable"})
	g.replicaStatus.Store("maple", replicaContact{Reachable: true, LastSuccess: now, Error: "peer needs update"})
	recorder := httptest.NewRecorder()
	g.serveUsage(recorder, httptest.NewRequest(http.MethodGet, "/api/usage?from=0&to=3600", nil))
	var report usageReport
	if err := json.Unmarshal(recorder.Body.Bytes(), &report); recorder.Code != http.StatusOK || err != nil {
		t.Fatalf("usage response: %d %v", recorder.Code, err)
	}
	local, err := g.nodeID(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	want := map[string]string{local: "current", "birch": "current", "cedar": "offline", "ash": "pending", "maple": "stale"}
	if len(report.Coverage) != len(want) {
		t.Fatalf("coverage = %+v", report.Coverage)
	}
	for _, row := range report.Coverage {
		if row.State != want[row.NodeID] || (row.NodeID == "cedar" && !row.LastSync.Equal(now)) {
			t.Fatalf("unexpected coverage row %+v", row)
		}
	}
}

func TestFinishedTurnsRefreshTheirAgentsLimitsOncePerGate(t *testing.T) {
	g, _ := identityGateway(t, t.TempDir(), nil)
	store := g.store
	if err := session.UpsertSession(t.Context(), store.DB, session.SessionInfo{ID: "chat", Transport: "acp", Harness: "claude"}); err != nil {
		t.Fatal(err)
	}
	// Real time: last_event_at is stamped with the clock, and the report selects sessions by it.
	now := time.Now().Truncate(time.Hour)
	var reads []string
	turns := &turnLimits{store: store, now: func() time.Time { return now }, read: func(_ context.Context, name string) (harness.LimitSnapshot, bool) {
		reads = append(reads, name)
		return harness.LimitSnapshot{Harness: name, State: "available", Windows: []harness.LimitWindow{{ID: "five_hour", RemainingPercent: new(40.0)}}}, true
	}}
	turn := func(seq int64) {
		changes := acp.LogChanges{LastSeq: seq, Entries: []acp.LogEntry{{Seq: seq, TS: now.UnixMilli(), Kind: "turn_end", Payload: json.RawMessage(`{}`)}}}
		if err := network.PersistConversationChangesSince(t.Context(), store.DB, "chat", changes, 0, false); err != nil {
			t.Fatal(err)
		}
	}
	check := func() {
		if err := turns.check(t.Context()); err != nil {
			t.Fatal(err)
		}
	}
	turn(1)
	check() // the first check only records where turns stand
	turn(2)
	check()
	turn(3)
	now = now.Add(limitsTurnGate - time.Second)
	check()
	if len(reads) != 1 || reads[0] != "claude" {
		t.Fatalf("one refresh inside the gate, got %v", reads)
	}
	now = now.Add(time.Second)
	check()
	if len(reads) != 2 {
		t.Fatalf("a turn inside the gate must refresh once it passes, got %v", reads)
	}
	report, err := readUsage(t.Context(), store.Reader, now.Add(-2*time.Hour).Unix(), now.Add(time.Hour).Unix())
	if err != nil {
		t.Fatal(err)
	}
	if len(report.Samples) != 1 || *report.Samples[0].UsedPercent != 60 || report.Samples[0].WindowID != "five_hour" {
		t.Fatalf("limit samples: %+v", report.Samples)
	}
	if len(report.Sessions) != 1 || report.Sessions[0].Turns != 3 || len(report.Hourly) != 1 || report.Hourly[0].Turns != 3 {
		t.Fatalf("usage report: %+v", report)
	}
}

func TestUsageRejectsUnboundedRanges(t *testing.T) {
	g, _ := identityGateway(t, t.TempDir(), nil)
	for _, query := range []string{"", "from=10&to=5", "from=0&to=9000000"} {
		recorder := httptest.NewRecorder()
		g.serveUsage(recorder, httptest.NewRequest(http.MethodGet, "/api/usage?"+query, nil))
		if recorder.Code != http.StatusBadRequest {
			t.Errorf("%q: status %d", query, recorder.Code)
		}
	}
	recorder := httptest.NewRecorder()
	g.serveUsage(recorder, httptest.NewRequest(http.MethodGet, "/api/usage?from=0&to=3600", nil))
	var report usageReport
	err := json.Unmarshal(recorder.Body.Bytes(), &report)
	if recorder.Code != http.StatusOK || err != nil || len(report.Hourly) != 0 || len(report.Sessions) != 0 || len(report.Samples) != 0 ||
		report.Hourly == nil || report.Sessions == nil || report.Samples == nil {
		t.Fatalf("empty usage: %d %s", recorder.Code, recorder.Body)
	}
}

func TestLimitSamplesKeepTheHoursLastReadingForAWeekPerMachine(t *testing.T) {
	store := statetest.Open(t, t.TempDir())
	write := func(node string, at time.Time, used float64) {
		t.Helper()
		tx, err := store.DB.Begin()
		if err != nil {
			t.Fatal(err)
		}
		defer tx.Rollback()
		remaining := 100 - used
		// RemainingPercent alone is converted to used.
		snapshot := harness.LimitSnapshot{Harness: "codex", Windows: []harness.LimitWindow{{ID: "codex/primary", RemainingPercent: &remaining}}}
		if err := writeLimitSamples(t.Context(), tx, node, at, []harness.LimitSnapshot{snapshot}); err != nil {
			t.Fatal(err)
		}
		if err := tx.Commit(); err != nil {
			t.Fatal(err)
		}
	}
	samples := func(node string) map[int64]float64 {
		rows, err := store.Reader.Query("SELECT hour,used_percent FROM limit_samples WHERE node_id=?", node)
		if err != nil {
			t.Fatal(err)
		}
		defer rows.Close()
		out := map[int64]float64{}
		for rows.Next() {
			var hour int64
			var used float64
			if err := rows.Scan(&hour, &used); err != nil {
				t.Fatal(err)
			}
			out[hour] = used
		}
		return out
	}
	start := time.Date(2026, 11, 1, 10, 5, 0, 0, time.UTC)
	write("peer", start, 10)
	write("local", start, 20)
	write("local", start.Add(40*time.Minute), 25) // same hour: the last reading wins
	if got := samples("local"); len(got) != 1 || got[start.Truncate(time.Hour).Unix()] != 25 {
		t.Fatalf("hour's last reading: %v", got)
	}
	later := start.Add(8 * 24 * time.Hour)
	write("local", later, 50)
	if got := samples("local"); len(got) != 1 || got[later.Truncate(time.Hour).Unix()] != 50 {
		t.Fatalf("week-old samples kept: %v", got)
	}
	if got := samples("peer"); len(got) != 1 {
		t.Fatalf("another machine's samples were deleted: %v", got)
	}
}

// Work in a worktree counts under its main folder's project: worktree_of names it, and a row
// from an older peer without it falls back to the definition root of a worktree path.
func TestUsageCountsWorktreesUnderTheirProject(t *testing.T) {
	store := statetest.Open(t, t.TempDir())
	main := "/src/app"
	for _, info := range []session.SessionInfo{
		{ID: "session-main", Directory: main, FolderID: "f-main"},
		{ID: "session-new", Directory: "/home/u/.local/share/agentpack/worktrees/0123456789abcdef/fix", FolderID: "f-new", DefinitionRoot: "/src", WorktreeOf: main},
		{ID: "session-old", Directory: "/home/u/.local/share/agentpack/worktrees/0123456789abcdef/old/sub", FolderID: "f-old", DefinitionRoot: main},
		{ID: "session-orphan", Directory: "/w/worktrees/fedcba9876543210/x", FolderID: "f-orphan", WorktreeOf: "/src/gone"},
		{ID: "session-other", Directory: "/src/other", FolderID: "f-other", DefinitionRoot: main},
	} {
		info.Harness, info.Transport = "claude", "acp"
		if err := session.UpsertSession(t.Context(), store.DB, info); err != nil {
			t.Fatal(err)
		}
	}
	local, _ := store.NodeID(t.Context())
	report := usageReport{}
	for _, id := range []string{"f-main", "f-new", "f-old", "f-orphan", "f-other"} {
		report.Hourly = append(report.Hourly, usageHour{NodeID: local, FolderID: id})
		report.Sessions = append(report.Sessions, usageSession{NodeID: local, FolderID: id, Directory: "d-" + id})
	}
	tx, err := store.Reader.BeginTx(t.Context(), nil)
	if err != nil {
		t.Fatal(err)
	}
	defer tx.Rollback()
	if err := attributeWorktrees(t.Context(), tx, &report); err != nil {
		t.Fatal(err)
	}
	want := []struct{ folder, directory string }{{"f-main", "d-f-main"}, {"f-main", main}, {"f-main", main}, {"dir:/src/gone", "/src/gone"}, {"f-other", "d-f-other"}}
	for i, w := range want {
		if report.Hourly[i].FolderID != w.folder || report.Sessions[i].FolderID != w.folder || report.Sessions[i].Directory != w.directory {
			t.Fatalf("row %d: hour %q session %+v, want %+v", i, report.Hourly[i].FolderID, report.Sessions[i], w)
		}
	}
}
