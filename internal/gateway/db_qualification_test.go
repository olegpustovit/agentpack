//go:build db_qualification

package gateway

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"reflect"
	"strconv"
	"strings"
	"testing"
	"time"

	"github.com/ncruces/go-sqlite3"
	sqliteDriver "github.com/ncruces/go-sqlite3/driver"

	"github.com/olegpustovit/agentpack/internal/acp"
	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
	"github.com/olegpustovit/agentpack/internal/state/statetest"
)

func TestArchiveCrashAfterCopyRetriesWithoutLosingChangedEvents(t *testing.T) {
	g, _ := identityGateway(t, t.TempDir(), nil)
	local, err := g.store.NodeID(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	archiveRoles(t, g, local, local)
	now := time.Now()
	archiveFixture(t, g, "session-crash", now.Add(-8*24*time.Hour), 1, 1)
	if _, err := g.store.DB.Exec(`CREATE TRIGGER crash_after_copy BEFORE DELETE ON conversation_events BEGIN SELECT RAISE(ABORT,'simulated crash'); END`); err != nil {
		t.Fatal(err)
	}
	if _, err := g.archivePass(t.Context(), now); err == nil {
		t.Fatal("crash did not stop pruning")
	}
	archive, err := state.ReadArchive(g.options.Home)
	if err != nil {
		t.Fatal(err)
	}
	var rows int
	if err := archive.QueryRow("SELECT count(*) FROM conversation_events").Scan(&rows); err != nil || rows != 1 {
		t.Fatalf("copy not committed before prune: %d %v", rows, err)
	}
	archive.Close()
	if err := g.store.Reader.QueryRow("SELECT count(*) FROM conversation_events").Scan(&rows); err != nil || rows != 1 {
		t.Fatalf("crash removed replicated history: %d %v", rows, err)
	}
	if _, err := g.store.DB.Exec(`DROP TRIGGER crash_after_copy;
 UPDATE conversation_events SET body='{"seq":1,"kind":"message","payload":{"text":"new coalesced body"}}'`); err != nil {
		t.Fatal(err)
	}
	if count, err := g.archivePass(t.Context(), now); err != nil || count != 1 {
		t.Fatalf("retry: %d %v", count, err)
	}
	archive, err = state.ReadArchive(g.options.Home)
	if err != nil {
		t.Fatal(err)
	}
	defer archive.Close()
	var body string
	if err := archive.QueryRow("SELECT body FROM conversation_events WHERE session_id='session-crash'").Scan(&body); err != nil || !strings.Contains(body, "new coalesced body") {
		t.Fatalf("retry preserved stale copy: %s %v", body, err)
	}
}

func TestArchiveCountMismatchKeepsReplicatedHistory(t *testing.T) {
	g, _ := identityGateway(t, t.TempDir(), nil)
	local, err := g.store.NodeID(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	archiveRoles(t, g, local, local)
	now := time.Now()
	archiveFixture(t, g, "session-count", now.Add(-8*24*time.Hour), 1, 1)
	archive, err := state.OpenArchive(g.options.Home)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := archive.Exec(`CREATE TRIGGER reject_copy BEFORE INSERT ON conversation_events BEGIN SELECT RAISE(IGNORE); END`); err != nil {
		t.Fatal(err)
	}
	archive.Close()
	if _, err := g.archivePass(t.Context(), now); err == nil || !strings.Contains(err.Error(), "row count") {
		t.Fatalf("unverified copy accepted: %v", err)
	}
	var rows int
	var archived bool
	if err := g.store.Reader.QueryRow("SELECT count(*) FROM conversation_events").Scan(&rows); err != nil || rows != 1 {
		t.Fatalf("lost history: %d %v", rows, err)
	}
	if err := g.store.Reader.QueryRow("SELECT archived_at>0 FROM sessions WHERE id='session-count'").Scan(&archived); err != nil || archived {
		t.Fatalf("marked an incomplete copy: %v %v", archived, err)
	}
}

func TestArchiveMarkerWaitsForActiveTurnAndCompleteFreshTail(t *testing.T) {
	main, _ := identityGateway(t, t.TempDir(), nil)
	worker, _ := identityGateway(t, t.TempDir(), nil)
	if err := main.auth.store.BindNode(t.Context(), "main"); err != nil {
		t.Fatal(err)
	}
	if err := worker.auth.store.BindNode(t.Context(), "worker"); err != nil {
		t.Fatal(err)
	}
	archiveRoles(t, main, "main", "main")
	now := time.Now()
	archiveFixture(t, worker, "session-fresh-tail", now.Add(-8*24*time.Hour), 1, 1)
	syncArchiveFixture(t, worker.auth.store, main.auth.store)
	if count, err := main.archivePass(t.Context(), now); err != nil || count != 1 {
		t.Fatalf("archive: %d %v", count, err)
	}
	apply := func() error {
		site, err := worker.auth.store.SiteID(t.Context())
		if err != nil {
			return err
		}
		changes, _, err := main.auth.store.Replicator().Changes(t.Context(), 0, site, 4<<20)
		if err != nil {
			return err
		}
		return worker.auth.store.Replicator().Apply(t.Context(), changes)
	}
	if err := network.PatchWorkerConversationState(t.Context(), worker.auth.store.DB, "session-fresh-tail", "working"); err != nil {
		t.Fatal(err)
	}
	if err := apply(); !errors.Is(err, state.ErrArchivePending) {
		t.Fatalf("pruned an active turn: %v", err)
	}
	if err := network.PersistConversationChangesSince(t.Context(), worker.auth.store.DB, "session-fresh-tail", acp.LogChanges{LastSeq: 2, Entries: []acp.LogEntry{{Seq: 2, Kind: "turn_end", Payload: json.RawMessage(`{}`)}}}, 0, false); err != nil {
		t.Fatal(err)
	}
	syncArchiveFixture(t, worker.auth.store, main.auth.store)
	if count, err := main.archivePass(t.Context(), now); err != nil || count != 0 {
		t.Fatalf("finalized an active late turn: %d %v", count, err)
	}
	if err := network.PatchWorkerConversationState(t.Context(), worker.auth.store.DB, "session-fresh-tail", "idle"); err != nil {
		t.Fatal(err)
	}
	if err := apply(); err != nil {
		t.Fatalf("idle tail did not survive the archive marker: %v", err)
	}
	syncArchiveFixture(t, worker.auth.store, main.auth.store)
	if count, err := main.archivePass(t.Context(), now); err != nil || count != 1 {
		t.Fatalf("complete tail: %d %v", count, err)
	}
	if err := apply(); err != nil {
		t.Fatal(err)
	}
	var count int
	if err := worker.auth.store.Reader.QueryRow("SELECT count(*) FROM conversation_events WHERE session_id='session-fresh-tail'").Scan(&count); err != nil || count != 0 {
		t.Fatalf("tail not released: %d %v", count, err)
	}
}

func TestArchiveCopyAllowsWorkerWriteAndRetainsEditedLiveRows(t *testing.T) {
	g, _ := identityGateway(t, t.TempDir(), nil)
	ctx := t.Context()
	local, err := g.store.NodeID(ctx)
	if err != nil {
		t.Fatal(err)
	}
	archiveRoles(t, g, local, local)
	now := time.Now()
	const id = "session-concurrent-edit"
	archiveFixture(t, g, id, now.Add(-8*24*time.Hour), 1, 1)
	archive, err := state.OpenArchive(g.options.Home)
	if err != nil {
		t.Fatal(err)
	}
	defer archive.Close()
	conn, err := archive.Conn(ctx)
	if err != nil {
		t.Fatal(err)
	}
	err = conn.Raw(func(raw any) error {
		return raw.(sqliteDriver.Conn).Raw().CreateFunction("edit_live_history", 0, 0, func(sqlCtx sqlite3.Context, _ ...sqlite3.Value) {
			writeCtx, cancel := context.WithTimeout(ctx, 500*time.Millisecond)
			defer cancel()
			_, err := g.store.DB.ExecContext(writeCtx, `UPDATE conversation_events
 SET body='{"seq":1,"kind":"message","payload":{"text":"new body"}}' WHERE session_id=? AND seq=1`, id)
			if err != nil {
				sqlCtx.ResultError(err)
			}
		})
	})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := conn.ExecContext(ctx, `CREATE TEMP TRIGGER edit_during_copy BEFORE INSERT ON conversation_events
 BEGIN SELECT edit_live_history(); END`); err != nil {
		t.Fatal(err)
	}
	if err := conn.Close(); err != nil {
		t.Fatal(err)
	}
	if moved, err := g.archiveSession(ctx, archive, id, now); err != nil || moved {
		t.Fatalf("archive moved changed history: %v %v", moved, err)
	}
	var live string
	if err := g.store.Reader.QueryRowContext(ctx, "SELECT body FROM conversation_events WHERE session_id=?", id).Scan(&live); err != nil || !strings.Contains(live, "new body") {
		t.Fatalf("worker change lost: %q %v", live, err)
	}
}

func TestArchiveMarkerAppliesToEndedSessionWithStaleWorkingState(t *testing.T) {
	main, _ := identityGateway(t, t.TempDir(), nil)
	worker, _ := identityGateway(t, t.TempDir(), nil)
	local, err := main.auth.store.NodeID(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	archiveRoles(t, main, local, local)
	now := time.Now()
	const id = "session-ended-working"
	archiveFixture(t, worker, id, now.Add(-8*24*time.Hour), 1, 1)
	if _, err := worker.auth.store.DB.Exec("UPDATE sessions SET ended_at=1,conversation_state='working' WHERE id=?", id); err != nil {
		t.Fatal(err)
	}
	syncArchiveFixture(t, worker.auth.store, main.auth.store)
	if count, err := main.archivePass(t.Context(), now); err != nil || count != 1 {
		t.Fatalf("archive: %d %v", count, err)
	}
	syncArchiveFixture(t, main.auth.store, worker.auth.store)
	var archived bool
	if err := worker.auth.store.Reader.QueryRow("SELECT archived_at>0 FROM sessions WHERE id=?", id).Scan(&archived); err != nil || !archived {
		t.Fatalf("worker refused the archive marker: %v %v", archived, err)
	}
}

func TestArchiveGuardDefersOnlyTheLiveSessionAndReplaysAfterRestart(t *testing.T) {
	current := os.Getenv("AGENTPACK_IMPL_DB")
	t.Run("same backend", func(t *testing.T) { testArchiveGuardReplay(t, current, current) })
	if current != "go" && os.Getenv("AGENTPACK_LIB_DB") != "" && os.Getenv("AGENTPACK_IMPL_DB_APPLY") != "go" {
		t.Run("replay on native after Go", func(t *testing.T) { testArchiveGuardReplay(t, "go", "") })
		t.Run("replay on Go after native", func(t *testing.T) { testArchiveGuardReplay(t, "", "go") })
	}
}

func testArchiveGuardReplay(t *testing.T, before, after string) {
	t.Setenv("AGENTPACK_IMPL_DB", before)
	main, _ := identityGateway(t, t.TempDir(), nil)
	worker, _ := identityGateway(t, t.TempDir(), nil)
	if err := main.auth.store.BindNode(t.Context(), "main"); err != nil {
		t.Fatal(err)
	}
	if err := worker.auth.store.BindNode(t.Context(), "worker"); err != nil {
		t.Fatal(err)
	}
	archiveRoles(t, main, "main", "main")
	now := time.Now()
	const id = "session-guarded"
	archiveFixture(t, worker, id, now.Add(-8*24*time.Hour), 1, 1)
	syncArchiveFixture(t, worker.auth.store, main.auth.store)
	if count, err := main.archivePass(t.Context(), now); err != nil || count != 1 {
		t.Fatalf("archive: %d %v", count, err)
	}
	if err := network.PatchWorkerConversationState(t.Context(), worker.auth.store.DB, id, "working"); err != nil {
		t.Fatal(err)
	}
	// A later version on the same chat must wait behind the archive marker; other chats apply.
	if _, err := main.store.DB.Exec("UPDATE sessions SET title='renamed on main' WHERE id=?", id); err != nil {
		t.Fatal(err)
	}
	archiveFixture(t, main, "session-unrelated", now, 1, 1)
	syncArchiveFixture(t, main.auth.store, worker.auth.store)
	mainSite, err := main.auth.store.SiteID(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	high, err := main.auth.store.DBVersion(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	if cursor, err := worker.auth.store.Replicator().Cursor(t.Context(), mainSite); err != nil || cursor != high {
		t.Fatalf("guarded version held the peer cursor: %d of %d %v", cursor, high, err)
	}
	expect := func(store *state.Store, events, archived, deferred int, title string) {
		t.Helper()
		var gotEvents, gotArchived, gotDeferred, unrelated int
		var gotTitle string
		if err := store.Reader.QueryRow(`SELECT (SELECT count(*) FROM conversation_events WHERE session_id=?),
 (SELECT archived_at>0 FROM sessions WHERE id=?),(SELECT count(*) FROM sync_deferred),
 (SELECT count(*) FROM sessions WHERE id='session-unrelated'),(SELECT title FROM sessions WHERE id=?)`, id, id, id).Scan(&gotEvents, &gotArchived, &gotDeferred, &unrelated, &gotTitle); err != nil {
			t.Fatal(err)
		}
		if gotEvents != events || gotArchived != archived || gotDeferred != deferred || unrelated != 1 || gotTitle != title {
			t.Fatalf("events %d archived %d deferred %d unrelated %d title %q", gotEvents, gotArchived, gotDeferred, unrelated, gotTitle)
		}
	}
	expect(worker.auth.store, 1, 0, 2, "")
	// A clean restart can replay the durable queue with either backend.
	if err := worker.auth.store.Close(); err != nil {
		t.Fatal(err)
	}
	t.Setenv("AGENTPACK_IMPL_DB", after)
	restarted, err := state.Open(worker.options.Home)
	if err != nil {
		t.Fatal(err)
	}
	defer restarted.Close()
	syncArchiveFixture(t, main.auth.store, restarted)
	expect(restarted, 1, 0, 2, "")
	beforeWire, beforeCursor, err := restarted.Replicator().LogPage(t.Context(), mainSite, 0, 4<<20)
	if err != nil || len(beforeWire) == 0 {
		t.Fatalf("read relay before replay: %v", err)
	}
	if err := network.PatchWorkerConversationState(t.Context(), restarted.DB, id, "idle"); err != nil {
		t.Fatal(err)
	}
	syncArchiveFixture(t, main.auth.store, restarted)
	expect(restarted, 0, 1, 0, "renamed on main")
	afterWire, afterCursor, err := restarted.Replicator().LogPage(t.Context(), mainSite, 0, 4<<20)
	if err != nil || beforeCursor != afterCursor || string(beforeWire) != string(afterWire) {
		t.Fatalf("replay changed the relayed origin page at cursors %d and %d: %v", beforeCursor, afterCursor, err)
	}
}

func TestStateEventsNameTheTablesThatChanged(t *testing.T) {
	auth, err := testGatewayAuth(t, t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	g := &Gateway{store: auth.store, auth: auth}
	before, err := auth.store.DBVersion(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	if err := session.UpsertSession(t.Context(), auth.store.DB, session.SessionInfo{ID: "session-tables"}); err != nil {
		t.Fatal(err)
	}
	after, err := auth.store.DBVersion(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	tables := g.changedTables(t.Context(), strconv.FormatInt(before, 10), strconv.FormatInt(after, 10))
	if len(tables) != 1 || tables[0] != "sessions" {
		t.Fatalf("changed tables %v between %d and %d", tables, before, after)
	}
	if g.changedTables(t.Context(), "", "5") != nil {
		t.Fatal("an unknown baseline must report unknown tables")
	}
}

func TestStreamingProgressOnASessionRowIsNotASessionsChange(t *testing.T) {
	auth, err := testGatewayAuth(t, t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	g := &Gateway{store: auth.store, auth: auth}
	if err := session.UpsertSession(t.Context(), auth.store.DB, session.SessionInfo{ID: "session-stream"}); err != nil {
		t.Fatal(err)
	}
	before, _ := auth.store.DBVersion(t.Context())
	if err := network.PersistConversationChangesSince(t.Context(), auth.store.DB, "session-stream", acp.LogChanges{LastSeq: 1, Entries: []acp.LogEntry{{Seq: 1, Kind: "agent_message_chunk", Payload: json.RawMessage(`{}`)}}}, 0, false); err != nil {
		t.Fatal(err)
	}
	after, _ := auth.store.DBVersion(t.Context())
	if tables := g.changedTables(t.Context(), strconv.FormatInt(before, 10), strconv.FormatInt(after, 10)); !reflect.DeepEqual(tables, []string{"conversation_events"}) {
		t.Fatalf("a streamed chunk reported %v", tables)
	}
}

func TestLimitsPersistPerNodeAndReplaceOnlyTheirOwnRows(t *testing.T) {
	home := t.TempDir()
	store, err := state.Open(home)
	if err != nil {
		t.Fatal(err)
	}
	probe := func(context.Context) []harness.LimitSnapshot {
		// A window that has not started has no reset time.
		return []harness.LimitSnapshot{{Harness: "codex", Windows: []harness.LimitWindow{{ID: "untouched", UsedPercent: new(0.0), ResetText: "starts on first use"}}}, {Harness: "claude"}}
	}
	a, err := newLimitsCache(store, "node-a", probe)
	if err != nil {
		t.Fatal(err)
	}
	a.collect(context.Background(), limitsCacheTTL)
	b, err := newLimitsCache(store, "node-b", probe)
	if err != nil {
		t.Fatal(err)
	}
	b.collect(context.Background(), limitsCacheTTL)
	var reset int64
	if err := store.Reader.QueryRow("SELECT reset_at FROM limit_samples WHERE node_id='node-b' AND window_id='untouched'").Scan(&reset); err != nil || reset != 0 {
		t.Fatalf("untouched sample reset_at=%d err=%v", reset, err)
	}
	if err := a.save(savedLimits{At: time.Now(), Snapshots: []harness.LimitSnapshot{{Harness: "claude"}}}); err != nil {
		t.Fatal(err)
	}
	var count int
	if err := store.Reader.QueryRow("SELECT count(*) FROM limits WHERE node_id='node-a'").Scan(&count); err != nil || count != 1 {
		t.Fatalf("own rows=%d err=%v", count, err)
	}
	if err := store.Reader.QueryRow("SELECT count(*) FROM limits WHERE node_id='node-b'").Scan(&count); err != nil || count != 2 {
		t.Fatalf("other node rows=%d err=%v", count, err)
	}
	if err := store.Close(); err != nil {
		t.Fatal(err)
	}
	store, err = state.Open(home)
	if err != nil {
		t.Fatal(err)
	}
	defer store.Close()
	restarted, err := newLimitsCache(store, "node-a", probe)
	if err != nil {
		t.Fatal(err)
	}
	if got := restarted.current().Snapshots; len(got) != 1 || got[0].Harness != "claude" {
		t.Fatalf("lost persisted replacement: %#v", got)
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
