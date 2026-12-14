package state

import (
	"bytes"
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"io/fs"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"testing/fstest"
	"time"
)

func crewOK(t *testing.T, err error) {
	t.Helper()
	if err != nil {
		t.Fatal(err)
	}
}

func crewFixture(t *testing.T) (*Store, CrewAgent, CrewThread) {
	t.Helper()
	s, err := Open(t.TempDir())
	crewOK(t, err)
	t.Cleanup(func() { crewOK(t, s.Close()) })
	ctx := t.Context()
	_, err = s.DB.Exec("INSERT INTO users(email,incarnation) VALUES ('owner@example.com','owner-a'),('other@example.com','owner-b')")
	crewOK(t, err)
	a, err := s.SaveCrewAgent(ctx, "owner-a", CrewAgent{Name: "Agent"})
	crewOK(t, err)
	thread, err := s.SaveCrewThread(ctx, "owner-a", CrewThread{Title: "Thread"}, []string{a.ID})
	crewOK(t, err)
	return s, a, thread
}

func TestCrewAccountIsolationAndRevision(t *testing.T) {
	s, a, thread := crewFixture(t)
	ctx := t.Context()
	if a.Builds != "ask" || a.Connectors == nil || thread.Lead != a.ID {
		t.Fatalf("unexpected defaults: %+v %+v", a, thread)
	}
	if _, err := s.CrewAgent(ctx, "owner-b", a.ID); !errors.Is(err, ErrCrewNotFound) {
		t.Fatalf("cross-account read: %v", err)
	}
	if _, err := s.SaveCrewAgent(ctx, "owner-b", a); !errors.Is(err, ErrCrewNotFound) {
		t.Fatalf("cross-account update: %v", err)
	}
	if _, err := s.SaveCrewThread(ctx, "owner-b", CrewThread{Title: "Invalid"}, []string{a.ID}); !errors.Is(err, ErrCrewNotFound) {
		t.Fatalf("cross-account member: %v", err)
	}
	a.Name = "Renamed"
	saved, err := s.SaveCrewAgent(ctx, "owner-a", a)
	crewOK(t, err)
	if saved.Rev != 2 {
		t.Fatal(saved.Rev)
	}
	if _, err := s.SaveCrewAgent(ctx, "owner-a", a); !errors.Is(err, ErrCrewConflict) {
		t.Fatalf("stale update: %v", err)
	}
	if _, err := s.DB.Exec("UPDATE users SET incarnation='changed' WHERE email='owner@example.com'"); err == nil {
		t.Fatal("incarnation changed in place")
	}
	_, err = s.DB.Exec("DELETE FROM users WHERE email='owner@example.com'; INSERT INTO users(email,incarnation) VALUES ('owner@example.com','owner-new')")
	crewOK(t, err)
	for _, account := range []string{"owner-a", "owner-new"} {
		got, err := s.CrewThreads(ctx, account)
		if err != nil || len(got) != 0 {
			t.Fatalf("reset leaked threads for %s: %v %v", account, got, err)
		}
		if _, err := s.CrewThread(ctx, account, thread.ID); !errors.Is(err, ErrCrewNotFound) {
			t.Fatalf("reset leaked thread for %s: %v", account, err)
		}
	}
}

func TestCrewConcurrentAppendAndTurnBudget(t *testing.T) {
	s, a, thread := crewFixture(t)
	ctx := t.Context()
	post := CrewItem{ThreadID: thread.ID, AuthorKind: "owner", Kind: "message", Body: json.RawMessage(`{"text":"hello"}`), OpID: "first"}
	type result struct {
		item CrewItem
		turn CrewTurn
		err  error
	}
	results := make(chan result, 8)
	var wg sync.WaitGroup
	for range cap(results) {
		wg.Go(func() {
			i, turn, err := s.AppendItemAndEnqueue(ctx, "owner-a", post, CrewTurn{AgentID: a.ID})
			results <- result{i, turn, err}
		})
	}
	wg.Wait()
	close(results)
	var first CrewTurn
	for r := range results {
		crewOK(t, r.err)
		if r.item.Seq != 1 || first.ID != "" && r.turn.ID != first.ID {
			t.Fatalf("duplicate advanced history: %+v", r)
		}
		first = r.turn
	}
	post.Body = json.RawMessage(`"different"`)
	if _, err := s.AppendItem(ctx, "owner-a", post); !errors.Is(err, ErrCrewConflict) {
		t.Fatalf("operation payload changed: %v", err)
	}
	post.OpID = "second"
	secondItem, second, err := s.AppendItemAndEnqueue(ctx, "owner-a", post, CrewTurn{AgentID: a.ID})
	crewOK(t, err)
	if secondItem.Seq != 2 {
		t.Fatal(secondItem.Seq)
	}
	post.OpID = "third"
	_, third, err := s.AppendItemAndEnqueue(ctx, "owner-a", post, CrewTurn{AgentID: a.ID})
	crewOK(t, err)
	now := time.Now()
	first, err = s.ClaimCrewTurn(ctx, "owner-a", first.ID, now)
	crewOK(t, err)
	if _, err := s.ClaimCrewTurn(ctx, "owner-a", second.ID, now); !errors.Is(err, ErrCrewBusy) {
		t.Fatalf("second live turn: %v", err)
	}
	if _, err := s.FinishCrewTurn(ctx, "owner-a", first.ID, first.Attempt+1, CrewTurnExecution{Status: "completed"}, now); !errors.Is(err, ErrCrewConflict) {
		t.Fatalf("wrong attempt: %v", err)
	}
	_, err = s.FinishCrewTurnAndAppend(ctx, "owner-a", first.ID, first.Attempt, CrewTurnExecution{Status: "completed"}, now, CrewItem{
		Kind: "message", Body: json.RawMessage(`"finished"`), OpID: "final:" + first.ID,
	})
	crewOK(t, err)
	second, err = s.ClaimCrewTurn(ctx, "owner-a", second.ID, now)
	crewOK(t, err)
	_, err = s.FinishCrewTurn(ctx, "owner-a", second.ID, second.Attempt, CrewTurnExecution{Status: "completed"}, now)
	crewOK(t, err)
	if last, err := s.CrewLastTurn(ctx, "owner-a", thread.ID); err != nil || last.ID != third.ID {
		t.Fatalf("last turn = %+v, %v", last, err)
	}
	if _, err := s.CrewLastTurn(ctx, "owner-a", "missing"); !errors.Is(err, ErrCrewNotFound) {
		t.Fatalf("missing thread: %v", err)
	}
	// No daily reply cap: the third turn starts like the others.
	_, err = s.ClaimCrewTurn(ctx, "owner-a", third.ID, now)
	crewOK(t, err)
	items, high, err := s.CrewItems(ctx, "owner-a", thread.ID, 0, 200)
	crewOK(t, err)
	if high != 4 || len(items) != 4 || items[3].AuthorID != a.ID {
		t.Fatalf("items = %+v, high=%d", items, high)
	}
}

func TestCrewMemorySearchReplicationAndRebuild(t *testing.T) {
	a, agent, thread := crewFixture(t)
	ctx := t.Context()
	keeper, err := a.AddCrewMemory(ctx, "owner-a", CrewMemory{Scope: "owner", Kind: "fact", Text: "prefer granite counters", Author: "owner", Stated: true, CrewMemoryState: CrewMemoryState{Status: "active"}})
	crewOK(t, err)
	successor, err := a.AddCrewMemory(ctx, "owner-a", CrewMemory{Scope: "owner", Kind: "fact", Text: "prefer quartz counters", Author: "owner", Supersedes: keeper.ID, Stated: true, CrewMemoryState: CrewMemoryState{Status: "active"}})
	crewOK(t, err)
	hasSearch := func(s *Store, account, query, want string) {
		t.Helper()
		found, err := s.SearchCrewMemories(ctx, account, query, []CrewMemoryScope{{Scope: "owner"}}, 5)
		crewOK(t, err)
		if want == "" && len(found) != 0 || want != "" && (len(found) != 1 || found[0].ID != want) {
			t.Fatalf("search %s: %+v", query, found)
		}
	}
	hasSearch(a, "owner-a", "granite", "")
	hasSearch(a, "owner-a", "quartz", successor.ID)
	hasSearch(a, "owner-b", "quartz", "")
	keeper, err = a.ChangeCrewMemory(ctx, "owner-a", keeper.ID, "restore", keeper.Rev+1)
	crewOK(t, err)
	hasSearch(a, "owner-a", "granite", keeper.ID)
	hasSearch(a, "owner-a", "quartz", "")
	wake, err := a.SaveCrewWake(ctx, "owner-a", CrewWake{AgentID: agent.ID, ThreadID: thread.ID, Name: "once", Kind: "once", Enabled: true, NextDue: 100})
	crewOK(t, err)
	slot := CrewWakeSlot{Key: "100", DueAt: 100, Status: "run"}
	claimed, err := a.ClaimCrewWakeSlot(ctx, "owner-a", wake, slot, time.UnixMilli(100), &CrewItem{Body: json.RawMessage(`"wake"`)})
	crewOK(t, err)
	if !claimed {
		t.Fatal("slot was not claimed")
	}
	claimed, err = a.ClaimCrewWakeSlot(ctx, "owner-a", wake, slot, time.UnixMilli(100), nil)
	crewOK(t, err)
	if claimed {
		t.Fatal("slot claimed twice")
	}
	home := t.TempDir()
	b, err := Open(home)
	crewOK(t, err)
	next := replicateCrew(t, a, b, 0)
	hasSearch(b, "owner-a", "granite", keeper.ID)
	members, err := b.CrewMembers(ctx, "owner-a", thread.ID)
	crewOK(t, err)
	replicatedWake, err := b.CrewWake(ctx, "owner-a", wake.ID)
	crewOK(t, err)
	turns, err := b.CrewTurns(ctx, "owner-a", thread.ID, "queued")
	crewOK(t, err)
	if len(members) != 1 || members[0].AgentID != agent.ID || len(turns) != 1 || replicatedWake.NextDue != 0 {
		t.Fatalf("replica mismatch: %+v %+v %+v", members, turns, replicatedWake)
	}
	_, err = b.DB.Exec("DROP TABLE crew_memory_fts")
	crewOK(t, err)
	crewOK(t, b.Close())
	b, err = Open(home)
	crewOK(t, err)
	defer b.Close()
	hasSearch(b, "owner-a", "granite", keeper.ID)
	keeper, err = a.ChangeCrewMemory(ctx, "owner-a", keeper.ID, "forget", keeper.Rev)
	crewOK(t, err)
	if _, err := a.ChangeCrewMemory(ctx, "owner-a", keeper.ID, "restore", keeper.Rev); !errors.Is(err, ErrCrewConflict) {
		t.Fatalf("restored forgotten row: %v", err)
	}
	replicateCrew(t, a, b, next)
	hasSearch(b, "owner-a", "granite", "")
}

func replicateCrew(t *testing.T, a, b *Store, since int64) int64 {
	t.Helper()
	ctx := t.Context()
	changes, next, err := a.Replicator().Changes(ctx, since, nil, 1<<20)
	crewOK(t, err)
	site, err := a.SiteID(ctx)
	crewOK(t, err)
	rejected, err := b.Replicator().ApplyPage(ctx, changes, site, next)
	crewOK(t, err)
	if len(rejected) != 0 {
		t.Fatalf("replication rejected: %+v", rejected)
	}
	return next
}

func openBeforeCrew(t *testing.T) (string, *Store) {
	t.Helper()
	ctx := t.Context()
	home := t.TempDir()
	db, err := openStateWriter("file:" + filepath.Join(home, "state.db"))
	crewOK(t, err)
	t.Cleanup(func() { crewOK(t, db.Close()) })
	previous := fstest.MapFS{}
	files, err := fs.Glob(migrationFiles, "migrations/*.sql")
	crewOK(t, err)
	for _, name := range files[:66] {
		data, err := migrationFiles.ReadFile(name)
		crewOK(t, err)
		previous[name] = &fstest.MapFile{Data: data}
	}
	crewOK(t, migrate(ctx, db, previous))
	fields, err := loadFields(ctx, db, 66)
	crewOK(t, err)
	s := &Store{DB: db, Reader: db, fields: fields, replicationReads: db}
	s.replicator = newReplicator(s)
	return home, s
}

func TestCrewLegacyIncarnationUpgradeAndReplay(t *testing.T) {
	home, before := openBeforeCrew(t)
	_, err := before.DB.Exec("INSERT INTO users(email,created_at) VALUES ('owner@example.com',54)")
	crewOK(t, err)
	crewOK(t, before.DB.Close())
	a, err := Open(home)
	crewOK(t, err)
	defer a.Close()
	var clockMatches bool
	var creationHLC, replayHLC int64
	crewOK(t, a.Reader.QueryRow(`SELECT incarnation.hlc=creation.hlc AND incarnation.node=creation.node,
	 creation.hlc, (SELECT max(hlc) FROM sync_log WHERE "table"='users' AND "column"='incarnation' AND pk=creation.pk AND value LIKE 'legacy:%')
	 FROM field_clock creation JOIN field_clock incarnation USING ("table",pk)
	 WHERE creation."table"='users' AND creation."column"='-row' AND incarnation."column"='incarnation'`).Scan(&clockMatches, &creationHLC, &replayHLC))
	if !clockMatches || replayHLC <= creationHLC {
		t.Fatalf("incarnation clock matches creation: %t, creation=%d replay=%d", clockMatches, creationHLC, replayHLC)
	}
	b, err := Open(t.TempDir())
	crewOK(t, err)
	defer b.Close()
	replicateCrew(t, a, b, 0)
	get := func(s *Store) string {
		var id string
		crewOK(t, s.Reader.QueryRow("SELECT incarnation FROM users WHERE email='owner@example.com'").Scan(&id))
		return id
	}
	if first, second := get(a), get(b); first == "" || first != second {
		t.Fatalf("legacy incarnation diverged: %q, %q", first, second)
	}
}

func TestNativeLegacyIncarnationMatchesGo(t *testing.T) {
	if lib := stateDBLibrary(); lib == nil || !lib.legacyIncarnation {
		if os.Getenv("AGENTPACK_REQUIRE_DB_LEGACY_INCARNATION") == "1" && os.Getenv("AGENTPACK_IMPL_DB") != "go" {
			t.Fatal("qualification library lacks native legacy incarnation lookup")
		}
		t.Skip("native legacy incarnation lookup unavailable")
	}
	t.Setenv("AGENTPACK_IMPL_DB_APPLY", "rust")
	for _, mode := range []struct{ name, sender, receiver string }{{"go-to-native", "go", ""}, {"native-to-go", "", "go"}} {
		t.Run(mode.name, func(t *testing.T) {
			ctx := t.Context()
			t.Setenv("AGENTPACK_IMPL_DB", mode.sender)
			home, old := openBeforeCrew(t)
			const email = "owner@example.com"
			executeSQL(t, old, "INSERT INTO users(email,created_at) VALUES (?,54)", email)
			site, err := old.SiteID(ctx)
			crewOK(t, err)
			t.Setenv("AGENTPACK_IMPL_DB", mode.receiver)
			receiver, err := Open(t.TempDir())
			crewOK(t, err)
			defer receiver.Close()
			if rejected := pullLog(t, old, receiver, site); len(rejected) != 0 {
				t.Fatalf("initial account rejected: %v", rejected)
			}
			crewOK(t, old.DB.Close())
			before, err := receiver.Replicator().Position(ctx, site)
			crewOK(t, err)
			t.Setenv("AGENTPACK_IMPL_DB", mode.sender)
			sender, err := Open(home)
			crewOK(t, err)
			defer sender.Close()
			wire, next, err := sender.Replicator().LogPage(ctx, site, before, 1<<20)
			crewOK(t, err)
			var changes []Change
			crewOK(t, json.Unmarshal(wire, &changes))
			if len(changes) != 1 || changes[0].Table != "users" || changes[0].Column != "incarnation" {
				t.Fatalf("expected just the legacy backfill, got %d changes", len(changes))
			}
			id, err := changes[0].Value.value()
			crewOK(t, err)
			var creationHLC int64
			var creationNode string
			crewOK(t, receiver.Reader.QueryRow(`SELECT hlc,node FROM field_clock WHERE "table"='users' AND pk=? AND "column"='-row'`, changes[0].PK).Scan(&creationHLC, &creationNode))
			if mode.receiver == "" {
				crewOK(t, receiver.WriteTransaction(ctx, func(tx *sql.Tx) error {
					var hlc int64
					var node string
					op := withDBOp(ctx, dbReadLegacyStamp)
					crewOK(t, tx.QueryRowContext(op, "", changes[0].PK, email, id).Scan(&hlc, &node))
					if hlc != creationHLC || node != creationNode {
						t.Fatalf("native lookup returned stamp %d/%q, want %d/%q", hlc, node, creationHLC, creationNode)
					}
					if err := tx.QueryRowContext(op, "", changes[0].PK, email, "legacy:wrong").Scan(&hlc, &node); !errors.Is(err, sql.ErrNoRows) {
						t.Fatalf("wrong incarnation should produce no row: %v", err)
					}
					return nil
				}))
			}
			executeSQL(t, receiver, `CREATE TRIGGER reject_incarnation_clock BEFORE INSERT ON field_clock
				WHEN NEW."table"='users' AND NEW."column"='incarnation'
				AND (SELECT incarnation FROM users WHERE email='owner@example.com')<>''
				BEGIN SELECT RAISE(ABORT,'incarnation clock fault'); END`)
			if rejected, err := receiver.Replicator().ApplyLog(ctx, changes, site, next); err == nil || !strings.Contains(err.Error(), "incarnation clock fault") {
				t.Fatalf("expected clock failure to roll back the backfill: %v %v", rejected, err)
			}
			var incarnation string
			crewOK(t, receiver.Reader.QueryRow("SELECT incarnation FROM users WHERE email=?", email).Scan(&incarnation))
			if got, err := receiver.Replicator().Position(ctx, site); incarnation != "" || err != nil || got != before {
				t.Fatalf("rollback incarnation=%q cursor=%d want empty/%d: %v", incarnation, got, before, err)
			}
			executeSQL(t, receiver, "DROP TRIGGER reject_incarnation_clock")
			if rejected, err := receiver.Replicator().ApplyLog(ctx, changes, site, next); err != nil || len(rejected) != 0 {
				t.Fatalf("retry backfill: %v %v", rejected, err)
			}
			var hlc int64
			var node string
			crewOK(t, receiver.Reader.QueryRow(`SELECT u.incarnation,f.hlc,f.node FROM users u JOIN field_clock f
				ON f."table"='users' AND f.pk=? AND f."column"='incarnation' WHERE u.email=?`, changes[0].PK, email).Scan(&incarnation, &hlc, &node))
			if incarnation != id || hlc != creationHLC || node != creationNode {
				t.Fatalf("backfill incarnation=%q stamp=%d/%q, want %q at %d/%q", incarnation, hlc, node, id, creationHLC, creationNode)
			}
			if relayed, after, err := receiver.Replicator().LogPage(ctx, site, before, 1<<20); err != nil || after != next || !bytes.Equal(relayed, wire) {
				t.Fatalf("backfill relay changed the wire, next=%d want=%d: %v", after, next, err)
			}
		})
	}
}

func TestCrewOfflineUpgradeAfterAccountReset(t *testing.T) {
	ctx := t.Context()
	mainHome, oldMain := openBeforeCrew(t)
	offlineHome, oldOffline := openBeforeCrew(t)
	_, err := oldMain.DB.Exec("INSERT INTO users(email,password_hash,created_at) VALUES ('owner@example.com','old',54)")
	crewOK(t, err)
	replicateCrew(t, oldMain, oldOffline, 0)
	crewOK(t, oldMain.DB.Close())
	main, err := Open(mainHome)
	crewOK(t, err)
	defer main.Close()
	var legacy string
	crewOK(t, main.Reader.QueryRow("SELECT incarnation FROM users").Scan(&legacy))
	_, err = main.DB.Exec("INSERT INTO crew_threads(id,account) VALUES ('old-thread',?)", legacy)
	crewOK(t, err)
	_, err = main.CrewThread(ctx, legacy, "old-thread")
	crewOK(t, err)
	_, err = main.DB.Exec("DELETE FROM users")
	crewOK(t, err)
	const recreated = "0123456789abcdef0123456789abcdef"
	_, err = main.DB.Exec("INSERT INTO users(email,password_hash,created_at,incarnation) VALUES ('owner@example.com','new',55,?)", recreated)
	crewOK(t, err)
	var resetHLC int64
	crewOK(t, main.Reader.QueryRow("SELECT hlc FROM sync_meta WHERE id=1").Scan(&resetHLC))
	// Force the offline migration's transaction to sort after the reset without waiting.
	_, err = oldOffline.DB.Exec("UPDATE sync_meta SET hlc=max(hlc,?) WHERE id=1", resetHLC)
	crewOK(t, err)
	crewOK(t, oldOffline.DB.Close())
	offline, err := Open(offlineHome)
	crewOK(t, err)
	defer offline.Close()
	var offlineLegacy string
	crewOK(t, offline.Reader.QueryRow("SELECT incarnation FROM users").Scan(&offlineLegacy))
	if offlineLegacy == "" || offlineLegacy != legacy {
		t.Fatalf("offline backfill = %q, want %q", offlineLegacy, legacy)
	}

	assertReset := func(t *testing.T, peer *Store) {
		t.Helper()
		var incarnation, password string
		var created int64
		crewOK(t, peer.Reader.QueryRow("SELECT incarnation,password_hash,created_at FROM users WHERE email='owner@example.com'").Scan(&incarnation, &password, &created))
		if _, err := peer.CrewThread(ctx, incarnation, "old-thread"); !errors.Is(err, ErrCrewNotFound) {
			t.Errorf("recreated account can read old thread or lookup failed: %v", err)
		}
		if incarnation != recreated || password != "new" || created != 55 {
			t.Errorf("reset account = (%q, %q, %d), want recreated account", incarnation, password, created)
		}
	}
	for _, order := range []struct {
		name          string
		first, second *Store
	}{
		{"backfill-first", offline, main},
		{"reset-first", main, offline},
	} {
		t.Run(order.name, func(t *testing.T) {
			peer, err := Open(t.TempDir())
			crewOK(t, err)
			defer peer.Close()
			replicateCrew(t, order.first, peer, 0)
			replicateCrew(t, order.second, peer, 0)
			assertReset(t, peer)
		})
	}
	t.Run("local-backfill", func(t *testing.T) {
		replicateCrew(t, main, offline, 0)
		assertReset(t, offline)
	})
}

func TestCrewMeshConfigAndThreadOwner(t *testing.T) {
	a, first, thread := crewFixture(t)
	ctx := t.Context()
	second, err := a.SaveCrewAgent(ctx, "owner-a", CrewAgent{Name: "Second"})
	crewOK(t, err)
	wake, err := a.SaveCrewWake(ctx, "owner-a", CrewWake{AgentID: first.ID, ThreadID: thread.ID, Name: "Daily", Kind: "daily", Enabled: true, NextDue: 100})
	crewOK(t, err)
	b, err := Open(t.TempDir())
	crewOK(t, err)
	defer b.Close()
	fromA := replicateCrew(t, a, b, 0)

	first.Name, second.Name = "Edited on A", "Edited on B"
	_, err = a.SaveCrewAgent(ctx, "owner-a", first)
	crewOK(t, err)
	_, err = b.SaveCrewAgent(ctx, "owner-a", second)
	crewOK(t, err)
	slot := CrewWakeSlot{DueAt: 100, NextDue: 200, Status: "queued"}
	now := time.UnixMilli(100)
	item := CrewItem{Body: json.RawMessage("{}")}
	if _, err := b.ClaimCrewWakeSlot(ctx, "owner-a", wake, slot, now, &item); !errors.Is(err, ErrCrewThreadOffline) {
		t.Fatalf("replica claimed a wake: %v", err)
	}
	wake.Name = "Renamed on B"
	_, err = b.SaveCrewWake(ctx, "owner-a", wake)
	crewOK(t, err)
	claimed, err := a.ClaimCrewWakeSlot(ctx, "owner-a", wake, slot, now, &item)
	crewOK(t, err)
	if !claimed {
		t.Fatal("thread owner did not claim wake")
	}
	replicateCrew(t, a, b, fromA)
	replicateCrew(t, b, a, 0)
	for _, s := range []*Store{a, b} {
		for _, want := range []CrewAgent{first, second} {
			got, err := s.CrewAgent(ctx, "owner-a", want.ID)
			crewOK(t, err)
			if got.Name != want.Name {
				t.Errorf("agent name = %q, want %q", got.Name, want.Name)
			}
		}
		got, err := s.CrewWake(ctx, "owner-a", wake.ID)
		crewOK(t, err)
		if got.Name != wake.Name || got.NextDue != 200 || got.ActiveTurn == "" {
			t.Fatalf("config or run progress lost: %+v", got)
		}
	}
	pending, err := a.CrewPendingTurns(ctx)
	crewOK(t, err)
	if len(pending) != 1 {
		t.Fatalf("owner queue = %+v", pending)
	}
	if _, err := b.ClaimCrewTurn(ctx, "owner-a", pending[0].ID, now); !errors.Is(err, ErrCrewThreadOffline) {
		t.Fatalf("replica claimed a turn: %v", err)
	}
	remote, err := b.CrewPendingTurns(ctx)
	crewOK(t, err)
	if len(remote) != 0 {
		t.Fatalf("replica queue = %+v", remote)
	}
	turn, err := a.ClaimCrewTurn(ctx, "owner-a", pending[0].ID, now)
	crewOK(t, err)
	if turn.Status != "running" {
		t.Fatalf("owner claim = %+v", turn)
	}
}

func TestCrewLegacyThreadAdoptsOnWriteAndFollowsNodeBinding(t *testing.T) {
	a, _, _ := crewFixture(t)
	b, err := Open(t.TempDir())
	crewOK(t, err)
	defer b.Close()
	checkCrewLegacyThreadAdoption(t, a, b)
}

func checkCrewLegacyThreadAdoption(t *testing.T, a, b *Store) {
	t.Helper()
	ctx := t.Context()
	_, err := a.DB.Exec("INSERT INTO crew_threads(id,account,spec) VALUES ('legacy','owner-a','{\"rev\":1}')")
	crewOK(t, err)
	replicateCrew(t, a, b, 0)
	legacy, err := b.CrewThread(ctx, "owner-a", "legacy")
	crewOK(t, err)
	if legacy.NodeID != "" {
		t.Fatalf("reading claimed legacy thread: %+v", legacy)
	}
	post := CrewItem{ThreadID: legacy.ID, AuthorKind: "owner", Kind: "message", Body: json.RawMessage("\"Hello\""), OpID: "first"}
	_, err = b.AppendItem(ctx, "owner-a", post)
	crewOK(t, err)
	replicateCrew(t, b, a, 0)
	items, high, err := a.CrewItems(ctx, "owner-a", legacy.ID, 0, 10)
	crewOK(t, err)
	if len(items) != 1 || high != 1 {
		t.Fatalf("replica history = %+v, high water = %d", items, high)
	}
	post.OpID = "other"
	if _, err := a.AppendItem(ctx, "owner-a", post); !errors.Is(err, ErrCrewThreadOffline) {
		t.Fatalf("non-owner appended: %v", err)
	}
	site, err := b.SiteID(ctx)
	crewOK(t, err)
	previous, err := a.CrewThread(ctx, "owner-a", legacy.ID)
	crewOK(t, err)
	before, err := a.Replicator().Position(ctx, site)
	crewOK(t, err)
	crewOK(t, b.BindNode(ctx, "bound-node"))
	wire, next, err := b.Replicator().LogPage(ctx, site, before, 1<<20)
	crewOK(t, err)
	if next <= before {
		t.Fatal("binding did not record an origin batch")
	}
	var changes []Change
	crewOK(t, json.Unmarshal(wire, &changes))
	executeSQL(t, a, `CREATE TRIGGER reject_thread_binding BEFORE INSERT ON field_clock
		WHEN NEW."table"='crew_threads' AND NEW."column"='node_id' AND NEW.pk=CAST('["legacy"]' AS BLOB)
		AND (SELECT node_id FROM crew_threads WHERE id='legacy')='bound-node'
		BEGIN SELECT RAISE(ABORT,'thread binding fault'); END`)
	if rejected, err := a.Replicator().ApplyLog(ctx, changes, site, next); err == nil || !strings.Contains(err.Error(), "thread binding fault") {
		t.Fatalf("expected the injected clock failure to roll back the binding: %v %v", rejected, err)
	}
	thread, err := a.CrewThread(ctx, "owner-a", legacy.ID)
	crewOK(t, err)
	if got, err := a.Replicator().Position(ctx, site); thread.NodeID != previous.NodeID || err != nil || got != before {
		t.Fatalf("failed binding owner=%q cursor=%d want %q/%d: %v", thread.NodeID, got, previous.NodeID, before, err)
	}
	executeSQL(t, a, "DROP TRIGGER reject_thread_binding")
	if rejected, err := a.Replicator().ApplyLog(ctx, changes, site, next); err != nil || len(rejected) != 0 {
		t.Fatalf("retry binding: %v %v", rejected, err)
	}
	if relayed, after, err := a.Replicator().LogPage(ctx, site, before, 1<<20); err != nil || next != after || !bytes.Equal(relayed, wire) {
		t.Fatalf("binding relay changed the wire, next=%d want=%d: %v", after, next, err)
	}
	thread, err = a.CrewThread(ctx, "owner-a", legacy.ID)
	crewOK(t, err)
	if thread.NodeID != "bound-node" {
		t.Fatalf("thread owner after bind = %q", thread.NodeID)
	}
}

func TestNativeCrewThreadOwnerMatchesGo(t *testing.T) {
	if lib := stateDBLibrary(); lib == nil || !lib.typedCrewThreadOwner {
		if os.Getenv("AGENTPACK_REQUIRE_DB_CREW_THREAD_OWNER") == "1" && os.Getenv("AGENTPACK_IMPL_DB") != "go" {
			t.Fatal("qualification library lacks stored Crew thread ownership arbitration")
		}
		t.Skip("native Crew thread ownership arbitration unavailable")
	}
	t.Setenv("AGENTPACK_IMPL_DB_APPLY", "rust")
	s, _, _ := crewFixture(t)
	ctx := t.Context()
	native := context.WithValue(ctx, dbApplyKey{}, true)
	var origin [16]byte
	executeSQL(t, s, `INSERT INTO crew_threads(id,account,spec,node_id) VALUES
		('claim','owner-a','{}','recorded'),('site','owner-a','{}','site:'||lower(hex(?))),('empty','owner-a','{}',''),
		('foreign','owner-a','{}','site:01000000000000000000000000000000')`, origin[:])
	pk := []byte(`["claim"]`)
	executeSQL(t, s, `INSERT INTO sync_log(batch,"table",pk,"column",hlc,node,value,op)
		VALUES (1,'crew_threads',?,'node_id',10,'recorded','recorded','update')`, pk)
	if _, err := s.DB.ExecContext(withDBOp(ctx, dbReadCrewThreadOwner), "", "claim", pk, "recorded", origin[:], "update", 0); err == nil || !strings.Contains(err.Error(), "requires a transaction") {
		t.Fatalf("native Crew ownership outside a transaction: %v", err)
	}
	tests := []struct {
		name, id, key, node, op string
		seen                    int64
		want                    bool
	}{
		{"missing", "new", `["new"]`, "claimant", "insert", 0, true},
		{"unowned", "empty", `["empty"]`, "claimant", "update", 0, true},
		{"site binding", "site", `["site"]`, "claimant", "update", 10, true},
		{"foreign site binding", "foreign", `["foreign"]`, "claimant", "update", 10, false},
		{"recorded owner", "claim", string(pk), "recorded", "update", 10, true},
		{"competing first adoption", "claim", string(pk), "claimant", "update", 0, true},
		{"noncanonical proof key", "claim", `[ "claim" ]`, "claimant", "update", 0, false},
		{"second insert", "claim", string(pk), "claimant", "insert", 0, false},
		{"non-owner update", "claim", string(pk), "claimant", "update", 10, false},
	}
	crewOK(t, s.WriteTransaction(ctx, func(tx *sql.Tx) error {
		for _, tc := range tests {
			t.Run(tc.name, func(t *testing.T) {
				c := receivedChange{Change: Change{Table: "crew_threads", PK: []byte(tc.key), Node: tc.node, SiteID: origin[:], Op: tc.op, OwnerHLC: tc.seen}, keys: []any{tc.id}, value: tc.node}
				fallback, goReason, goErr := s.Replicator().authorizeCrewThreadOwner(ctx, tx, c)
				got, nativeReason, nativeErr := s.Replicator().authorizeCrewThreadOwner(native, tx, c)
				if goErr != nil || nativeErr != nil || fallback != tc.want || got != tc.want || goReason != nativeReason {
					t.Fatalf("Go=%t/%q/%v native=%t/%q/%v want=%t", fallback, goReason, goErr, got, nativeReason, nativeErr, tc.want)
				}
			})
		}
		return nil
	}))
	for _, mode := range []struct{ name, receiver, sender string }{{"go-to-native", "", "go"}, {"native-to-go", "go", ""}} {
		t.Run(mode.name, func(t *testing.T) {
			t.Setenv("AGENTPACK_IMPL_DB", mode.receiver)
			receiver, _, _ := crewFixture(t)
			t.Setenv("AGENTPACK_IMPL_DB", mode.sender)
			sender, err := Open(t.TempDir())
			crewOK(t, err)
			defer sender.Close()
			checkCrewLegacyThreadAdoption(t, receiver, sender)
		})
	}
}

func TestCrewForgetWinsOverConcurrentPin(t *testing.T) {
	a, _, _ := crewFixture(t)
	b, err := Open(t.TempDir())
	crewOK(t, err)
	defer b.Close()
	checkCrewMemoryForget(t, a, b)
}

func TestNativeCrewMemoryDecisionMatchesGo(t *testing.T) {
	if lib := stateDBLibrary(); lib == nil || !lib.crewMemoryDecision {
		if os.Getenv("AGENTPACK_REQUIRE_DB_CREW_MEMORY_DECISION") == "1" && os.Getenv("AGENTPACK_IMPL_DB") != "go" {
			t.Fatal("qualification library lacks native Crew memory arbitration")
		}
		t.Skip("native Crew memory arbitration unavailable")
	}
	t.Setenv("AGENTPACK_IMPL_DB_APPLY", "rust")
	for _, mode := range []struct{ name, sender, receiver string }{{"go-to-native", "go", ""}, {"native-to-go", "", "go"}} {
		t.Run(mode.name, func(t *testing.T) {
			t.Setenv("AGENTPACK_IMPL_DB", mode.sender)
			a, _, _ := crewFixture(t)
			t.Setenv("AGENTPACK_IMPL_DB", mode.receiver)
			b, err := Open(t.TempDir())
			crewOK(t, err)
			defer b.Close()
			if mode.receiver == "" {
				var wins bool
				err := b.DB.QueryRowContext(withDBOp(t.Context(), dbReadCrewMemoryWin), "", "missing", false, false).Scan(&wins)
				if err == nil || !strings.Contains(err.Error(), "requires a transaction") {
					t.Fatalf("native Crew memory lookup outside a transaction: %v", err)
				}
			}
			checkCrewMemoryForget(t, a, b)
		})
	}
}

func checkCrewMemoryForget(t *testing.T, a, b *Store) {
	t.Helper()
	ctx := t.Context()
	memory, err := a.AddCrewMemory(ctx, "owner-a", CrewMemory{Scope: "owner", Kind: "fact", Text: "a detail to forget", Author: "owner", CrewMemoryState: CrewMemoryState{Status: "active"}})
	crewOK(t, err)
	replicateCrew(t, a, b, 0)
	site, err := a.SiteID(ctx)
	crewOK(t, err)
	before, err := b.Replicator().Position(ctx, site)
	crewOK(t, err)
	_, err = a.ChangeCrewMemory(ctx, "owner-a", memory.ID, "forget", memory.Rev)
	crewOK(t, err)
	var forgetClock int64
	crewOK(t, a.Reader.QueryRow("SELECT hlc FROM sync_meta WHERE id=1").Scan(&forgetClock))
	_, err = b.DB.Exec("UPDATE sync_meta SET hlc=? WHERE id=1", forgetClock)
	crewOK(t, err)
	_, err = b.ChangeCrewMemory(ctx, "owner-a", memory.ID, "pin", memory.Rev)
	crewOK(t, err)
	wire, next, err := a.Replicator().LogPage(ctx, site, before, 1<<20)
	crewOK(t, err)
	var changes []Change
	crewOK(t, json.Unmarshal(wire, &changes))
	if len(changes) != 1 || changes[0].Table != "crew_memories" || changes[0].Column != "state" {
		t.Fatalf("expected the forget state, got %d changes", len(changes))
	}
	key := changes[0].PK
	current := func() (state string, clock int64) {
		t.Helper()
		crewOK(t, b.Reader.QueryRow(`SELECT m.state,f.hlc FROM crew_memories m JOIN field_clock f
			ON f."table"='crew_memories' AND f.pk=? AND f."column"='state' WHERE m.id=?`, key, memory.ID).Scan(&state, &clock))
		return
	}
	pinned, pinClock := current()
	if pinClock <= changes[0].ColVersion {
		t.Fatalf("pin did not rank above the forget stamp: %d <= %d", pinClock, changes[0].ColVersion)
	}
	executeSQL(t, b, `CREATE TRIGGER reject_forget_clock BEFORE INSERT ON field_clock
		WHEN NEW."table"='crew_memories' AND NEW."column"='state'
		AND EXISTS(SELECT 1 FROM crew_memories WHERE json_extract(state,'$.status')='forgotten')
		BEGIN SELECT RAISE(ABORT,'forget clock fault'); END`)
	if rejected, err := b.Replicator().ApplyLog(ctx, changes, site, next); err == nil || !strings.Contains(err.Error(), "forget clock fault") {
		t.Fatalf("expected the forget to win then roll back: %v %v", rejected, err)
	}
	position, err := b.Replicator().Position(ctx, site)
	crewOK(t, err)
	if state, clock := current(); state != pinned || clock != pinClock || position != before {
		t.Fatalf("failed forget left state=%q stamp=%d cursor=%d", state, clock, position)
	}
	executeSQL(t, b, "DROP TRIGGER reject_forget_clock")
	if rejected, err := b.Replicator().ApplyLog(ctx, changes, site, next); err != nil || len(rejected) != 0 {
		t.Fatalf("retry forget: %v %v", rejected, err)
	}
	if relayed, after, err := b.Replicator().LogPage(ctx, site, before, 1<<20); err != nil || next != after || !bytes.Equal(relayed, wire) {
		t.Fatalf("retry changed relay bytes at %d, want %d: %v", after, next, err)
	}
	replicateCrew(t, b, a, 0)
	for _, s := range []*Store{a, b} {
		rows, err := s.SearchCrewMemories(ctx, "owner-a", "detail", []CrewMemoryScope{{Scope: "owner"}}, 5)
		crewOK(t, err)
		if len(rows) != 0 {
			t.Fatalf("stale pin revived forgotten memory: %+v", rows)
		}
	}
}
