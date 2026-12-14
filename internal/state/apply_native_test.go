package state

import (
	"bytes"
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
)

func TestNativeApplyPersistenceMatchesGo(t *testing.T) {
	lib := stateDBLibrary()
	if (lib == nil || !lib.batchPersist) && os.Getenv("AGENTPACK_REQUIRE_DB_BATCH_PERSIST") == "1" && os.Getenv("AGENTPACK_IMPL_DB") != "go" {
		t.Fatal("qualification library lacks native batch persistence")
	}
	if lib == nil || !lib.typedApply {
		if os.Getenv("AGENTPACK_IMPL_DB") != "go" && os.Getenv("AGENTPACK_IMPL_DB_APPLY") == "rust" && os.Getenv("AGENTPACK_LIB_DB") != "" {
			t.Fatal("requested native library lacks typed apply")
		}
		t.Skip("native typed apply unavailable")
	}
	t.Setenv("AGENTPACK_IMPL_DB_APPLY", "rust")
	ctx := t.Context()
	stores := originStores(t, "source", "receiver")
	source, receiver := stores[0], stores[1]
	executeSQL(t, source, "UPDATE sync_meta SET hlc=200000000000000000 WHERE id=1")
	executeSQL(t, source, "BEGIN; INSERT INTO mesh_settings VALUES ('remove','value'); INSERT INTO agent_defaults VALUES ('typed-blob',X'00FF'); COMMIT;")
	executeSQL(t, source, "DELETE FROM mesh_settings WHERE key='remove'")
	site, err := source.SiteID(ctx)
	if err != nil {
		t.Fatal(err)
	}
	if lib.batchPersist {
		persist := withDBOp(ctx, dbApplyPersistBatch)
		if _, err := receiver.DB.ExecContext(persist, "", 1, site, 1, nil, nil); err == nil || !strings.Contains(err.Error(), "requires a transaction") {
			t.Fatalf("batch persistence outside transaction: %v", err)
		}
		abort := errors.New("test batch persistence without relay rows")
		err := Transaction(ctx, receiver.DB, func(tx *sql.Tx) error {
			if _, err := tx.ExecContext(persist, "", 1, site, 1, nil, nil); err == nil || !strings.Contains(err.Error(), "missing reserved replication batch") {
				return errors.New("unreserved batch accepted")
			}
			if _, err := tx.ExecContext(persist, "", 1, site, 1, "[]", nil); err == nil || !strings.Contains(err.Error(), "invalid deferred batch payload") {
				return errors.New("incomplete deferred payload accepted")
			}
			for _, seq := range []int{2, 1} {
				var id int64
				if err := tx.QueryRowContext(ctx, "INSERT INTO sync_batches(origin,seq) VALUES (?,?) RETURNING id", site, seq).Scan(&id); err != nil {
					return err
				}
				if _, err := tx.ExecContext(persist, "", id, site, seq, nil, nil); err != nil {
					return err
				}
			}
			var seq, count int
			if err := tx.QueryRowContext(ctx, "SELECT seq,(SELECT count(*) FROM sync_log) FROM peer_positions WHERE origin=?", site).Scan(&seq, &count); err != nil {
				return err
			}
			if seq != 2 || count != 0 {
				return errors.New("empty relay did not preserve the monotonic origin position")
			}
			return abort
		})
		if !errors.Is(err, abort) {
			t.Fatalf("empty relay and invalid ABI inputs: %v", err)
		}
	}
	wire, cursor, err := source.Replicator().ChangePage(ctx, 0, nil, 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	var page []Change
	if err := json.Unmarshal(wire, &page); err != nil {
		t.Fatal(err)
	}
	page = append(page, Change{Table: "invalid", DBVersion: cursor})

	// Native apply ops must run on the active writer transaction, and must
	// select their statement by ID even when no fallback SQL is available.
	op := withDBOp(ctx, dbApplyMergeHLC)
	if _, err := receiver.DB.ExecContext(op, "invalid fallback SQL", 99); err == nil || !strings.Contains(err.Error(), "requires a transaction") {
		t.Fatalf("typed apply outside transaction: %v", err)
	}
	tx, err := receiver.DB.BeginTx(ctx, nil)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := tx.ExecContext(op, "invalid fallback SQL", 99); err != nil {
		tx.Rollback()
		t.Fatal(err)
	}
	if err := tx.Rollback(); err != nil {
		t.Fatal(err)
	}
	if err := receiver.Close(); err != nil {
		t.Fatal(err)
	}
	baseline, err := os.ReadFile(filepath.Join(receiver.home, "state.db"))
	if err != nil {
		t.Fatal(err)
	}

	type snapshot struct {
		relay                           string
		cursor, origin, hlc             int64
		quarantine, tombstones, batches int64
		rejected                        []RejectedChange
	}
	test := func() snapshot {
		t.Helper()
		home := t.TempDir()
		if err := os.WriteFile(filepath.Join(home, "state.db"), baseline, 0600); err != nil {
			t.Fatal(err)
		}
		store, err := Open(home)
		if err != nil {
			t.Fatal(err)
		}
		defer store.Close()
		r := store.Replicator()
		executeSQL(t, store, `CREATE TRIGGER reject_batch_position BEFORE INSERT ON peer_positions
			WHEN EXISTS(SELECT 1 FROM sync_batches b JOIN sync_log l ON l.batch=b.id WHERE b.origin=NEW.origin AND b.seq=NEW.seq)
			BEGIN SELECT RAISE(ABORT,'batch position fault'); END`)
		if _, err := r.ApplyPage(ctx, page, site, cursor); err == nil || !strings.Contains(err.Error(), "batch position fault") {
			t.Fatalf("expected position failure after relay append: %v", err)
		}
		var dirty int
		if err := store.Reader.QueryRow(`SELECT applying + (SELECT count(*) FROM sync_batches) + (SELECT count(*) FROM sync_log)
			+ (SELECT count(*) FROM field_clock) + (SELECT count(*) FROM peer_positions WHERE origin=?) + (SELECT count(*) FROM sync_source_cursors)
			+ (SELECT count(*) FROM agent_defaults) FROM sync_meta`, site).Scan(&dirty); err != nil || dirty != 0 {
			t.Fatalf("batch persistence rollback left state: %d, %v", dirty, err)
		}
		executeSQL(t, store, "DROP TRIGGER reject_batch_position")
		var state snapshot
		state.rejected, err = r.ApplyPage(ctx, page, site, cursor)
		if err != nil {
			t.Fatal(err)
		}
		if _, err := r.ApplyPage(ctx, page, site, cursor); err != nil {
			t.Fatal(err)
		}
		relay, _, err := r.ChangePage(ctx, 0, nil, 1<<20)
		if err != nil {
			t.Fatal(err)
		}
		state.relay = string(relay)
		state.cursor, err = r.Cursor(ctx, site)
		if err != nil {
			t.Fatal(err)
		}
		state.origin, err = r.Position(ctx, site)
		if err != nil {
			t.Fatal(err)
		}
		if err := store.Reader.QueryRowContext(ctx, "SELECT hlc, (SELECT count(*) FROM sync_quarantine), (SELECT count(*) FROM field_clock WHERE deleted), (SELECT count(*) FROM sync_batches) FROM sync_meta WHERE id=1").Scan(&state.hlc, &state.quarantine, &state.tombstones, &state.batches); err != nil {
			t.Fatal(err)
		}
		return state
	}
	native := test()
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	rollback := test()
	if !reflect.DeepEqual(native, rollback) {
		t.Fatalf("native and Go apply differ:\nNative: %#v\nGo: %#v", native, rollback)
	}
	if native.relay != string(wire) || native.cursor != cursor || native.origin != cursor || native.batches != 2 || native.quarantine != 1 || native.tombstones != 1 || native.hlc != 200_000_000_000_000_002 {
		t.Fatalf("unexpected committed replication state: %#v", native)
	}
}

func TestNativeArchiveReadsAndPruneRollback(t *testing.T) {
	lib := stateDBLibrary()
	if (lib == nil || !lib.archiveReads) && os.Getenv("AGENTPACK_REQUIRE_DB_ARCHIVE_READS") == "1" && os.Getenv("AGENTPACK_IMPL_DB") != "go" {
		t.Fatal("qualification library lacks native archive replication reads")
	}
	t.Setenv("AGENTPACK_IMPL_DB_APPLY", "rust")
	origin, worker := bytes.Repeat([]byte{2}, 16), bytes.Repeat([]byte{3}, 16)
	pk := []byte(`["chat",1]`)
	const body = `{"seq":1,"text":"newer body ☃"}`
	prune := Change{Table: "conversation_events", PK: pk, Column: "-1", Value: SQLiteValue{Type: "null", Data: json.RawMessage("null")},
		ColVersion: 4, DBVersion: 1, SiteID: origin, OriginSeq: 1, Node: "main", Op: "prune"}
	marker := Change{Table: "sessions", PK: []byte(`["chat"]`), Column: "archived_at", Value: SQLiteValue{Type: "integer", Data: json.RawMessage("10")},
		ColVersion: 5, DBVersion: 1, SiteID: origin, OriginSeq: 1, Node: "main", Op: "update"}
	page := []Change{prune, marker}
	var expected bytes.Buffer
	enc := json.NewEncoder(&expected)
	expected.WriteByte('[')
	for i, change := range page {
		if i != 0 {
			expected.WriteByte(',')
		}
		crewOK(t, enc.Encode(change))
	}
	expected.WriteByte(']')
	modes := []struct{ name, before, after string }{{"go", "go", "go"}}
	if lib != nil {
		modes = []struct{ name, before, after string }{{"native-to-go", "", "go"}, {"go-to-native", "go", ""}}
	}
	for _, mode := range modes {
		t.Run(mode.name, func(t *testing.T) {
			ctx := t.Context()
			t.Setenv("AGENTPACK_IMPL_DB", mode.before)
			s := originStore(t, "worker")
			executeSQL(t, s, "UPDATE sync_meta SET applying=1")
			executeSQL(t, s, "INSERT INTO sessions(id,node_id,conversation_state) VALUES ('chat','worker','working')")
			executeSQL(t, s, "INSERT INTO conversation_events(session_id,seq,body) VALUES ('chat',1,?)", body)
			executeSQL(t, s, "INSERT INTO event_clock(pk,hlc,node,origin,version) VALUES (?,6,'worker',?,1)", pk, worker)
			proof, err := json.Marshal(archiveClock{CL: 1, Version: 1, Site: worker, PrunedBy: origin})
			crewOK(t, err)
			executeSQL(t, s, "INSERT INTO archive_event_clocks(pk,clock) VALUES (?,?)", pk, string(proof))
			executeSQL(t, s, "UPDATE sync_meta SET applying=0")
			if err := s.Replicator().Apply(ctx, page); !errors.Is(err, ErrArchivePending) {
				t.Fatalf("active local turn must hold the batch: %v", err)
			}
			checkRollback := func() {
				t.Helper()
				var live, archived, edits, logs, capture int
				crewOK(t, s.Reader.QueryRow(`SELECT (SELECT count(*) FROM conversation_events),
					(SELECT archived_at FROM sessions WHERE id='chat'), (SELECT count(*) FROM archive_edits),
					(SELECT count(*) FROM sync_log), applying FROM sync_meta`).Scan(&live, &archived, &edits, &logs, &capture))
				cursor, err := s.Replicator().Cursor(ctx, origin)
				crewOK(t, err)
				position, err := s.Replicator().Position(ctx, origin)
				crewOK(t, err)
				if live != 1 || archived != 0 || edits != 0 || logs != 0 || capture != 0 || cursor != 0 || position != 0 {
					t.Fatalf("rollback live=%d marker=%d journal=%d log=%d applying=%d cursor=%d position=%d", live, archived, edits, logs, capture, cursor, position)
				}
			}
			checkRollback()
			executeSQL(t, s, `UPDATE sync_meta SET applying=1; UPDATE sessions SET conversation_state='idle'; UPDATE sync_meta SET applying=0`)
			for _, statement := range []string{"BEFORE UPDATE OF hlc ON sync_meta", "BEFORE INSERT ON sync_source_cursors"} {
				executeSQL(t, s, "CREATE TRIGGER reject_prune "+statement+`
					WHEN EXISTS(SELECT 1 FROM archive_edits) AND NOT EXISTS(SELECT 1 FROM conversation_events)
					BEGIN SELECT RAISE(ABORT,'prune apply fault'); END`)
				if rejected, err := s.Replicator().ApplyPage(ctx, page, origin, 1); err == nil || !strings.Contains(err.Error(), "prune apply fault") {
					t.Fatalf("expected %s to fail after journal and prune: %v %v", statement, rejected, err)
				}
				checkRollback()
				executeSQL(t, s, "DROP TRIGGER reject_prune")
			}
			home := s.home
			crewOK(t, s.Close())
			t.Setenv("AGENTPACK_IMPL_DB", mode.after)
			retry, err := Open(home)
			crewOK(t, err)
			defer retry.Close()
			if rejected, err := retry.Replicator().ApplyPage(ctx, page, origin, 1); err != nil || len(rejected) != 0 {
				t.Fatalf("retry prune: %v %v", rejected, err)
			}
			var live, archived int
			var preserved, metadata string
			crewOK(t, retry.Reader.QueryRow(`SELECT (SELECT count(*) FROM conversation_events),
				(SELECT archived_at FROM sessions WHERE id='chat'),(SELECT body FROM archive_edits),(SELECT edit FROM archive_edits)`).Scan(&live, &archived, &preserved, &metadata))
			var edit archiveEdit
			crewOK(t, json.Unmarshal([]byte(metadata), &edit))
			if live != 0 || archived != 10 || preserved != body || !bytes.Equal(edit.Site, worker) {
				t.Fatalf("retry live=%d archived=%d preserved=%q edit origin=%x", live, archived, preserved, edit.Site)
			}
			if relayed, next, err := retry.Replicator().LogPage(ctx, origin, 0, 1<<20); err != nil || next != 1 || !bytes.Equal(relayed, expected.Bytes()) {
				t.Fatalf("prune relay changed the wire, next=%d: %v\nreceived %q\nrelayed %q", next, err, expected.Bytes(), relayed)
			}
		})
	}
}

func TestArchiveJournalAcknowledgementAndRollback(t *testing.T) {
	if os.Getenv("AGENTPACK_IMPL_DB_APPLY") == "rust" && os.Getenv("AGENTPACK_LIB_DB") != "" && os.Getenv("AGENTPACK_IMPL_DB") != "go" {
		if lib := stateDBLibrary(); lib == nil || !lib.archiveJournal {
			t.Fatal("qualification library lacks native archive journal apply")
		}
	}
	s, err := Open(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	defer s.Close()
	ctx := t.Context()
	if driver, native := s.DB.Driver().(dbConnector); native && driver.lib.typedArchiveJournal {
		op := withDBOp(ctx, dbTypedArchiveJournal)
		if _, err := s.DB.ExecContext(op, "", "id", "{}", ""); err == nil || !strings.Contains(err.Error(), "requires a transaction") {
			t.Fatalf("journal accepted outside a transaction: %v", err)
		}
		err := Transaction(ctx, s.DB, func(tx *sql.Tx) error {
			_, err := tx.ExecContext(op, "", "id", "{}", []byte("not text"))
			return err
		})
		if err == nil || !strings.Contains(err.Error(), "requires three text parameters") {
			t.Fatalf("journal accepted a non-text body: %v", err)
		}
	}
	if os.Getenv("AGENTPACK_IMPL_DB_APPLY") == "rust" {
		ctx = context.WithValue(ctx, dbApplyKey{}, true)
	}
	abort := errors.New("abort archive apply")
	apply := func(key string, want bool, finish error) {
		t.Helper()
		err := Transaction(ctx, s.DB, func(tx *sql.Tx) error {
			if _, err := tx.ExecContext(ctx, archiveApplyModeSQL, 1); err != nil {
				return err
			}
			inserted, err := s.Replicator().recordArchiveEdit(ctx, tx, key, "{}", "")
			if err != nil {
				return err
			}
			if inserted != want {
				t.Fatalf("journal insert for %q = %t, want %t", key, inserted, want)
			}
			var applying int
			if err := tx.QueryRowContext(ctx, "SELECT applying FROM sync_meta").Scan(&applying); err != nil {
				return err
			}
			if applying != 1 {
				t.Fatalf("capture mode after journal write = %d", applying)
			}
			if _, err := tx.ExecContext(ctx, archiveApplyModeSQL, 0); err != nil {
				return err
			}
			return finish
		})
		if !errors.Is(err, finish) {
			t.Fatalf("archive transaction: %v", err)
		}
	}
	apply("rolled-back", true, abort)
	var count int
	if err := s.Reader.QueryRow("SELECT count(*) FROM sync_log WHERE \"table\"='archive_edits'").Scan(&count); err != nil || count != 0 {
		t.Fatalf("rollback retained %d capture entries: %v", count, err)
	}
	apply("retained", true, nil)
	apply("retained", false, nil)
	executeSQL(t, s, "DELETE FROM archive_edits WHERE id='retained'")
	apply("retained", false, nil)
	executeSQL(t, s, "DELETE FROM field_clock WHERE \"table\"='archive_edits'")
	apply("retained", false, nil)
	if err := s.Reader.QueryRow("SELECT count(*) FROM archive_edits").Scan(&count); err != nil || count != 0 {
		t.Fatalf("retained %d rolled-back or acknowledged journal entries: %v", count, err)
	}
}

func TestArchiveJournalReplayWireAndRollback(t *testing.T) {
	lib := stateDBLibrary()
	if (lib == nil || !lib.typedArchiveJournal) && os.Getenv("AGENTPACK_REQUIRE_DB_TYPED_ARCHIVE_JOURNAL") == "1" && os.Getenv("AGENTPACK_IMPL_DB") != "go" {
		t.Fatal("qualification library lacks typed archive journal apply")
	}
	t.Setenv("AGENTPACK_IMPL_DB_APPLY", "rust")
	ctx := t.Context()
	local, origin := bytes.Repeat([]byte{1}, 16), bytes.Repeat([]byte{2}, 16)
	pk := []byte(`["session",1]`)
	body := `{"seq":1,"text":"edited ☃\u0000"}`
	value, err := sqliteValue(body)
	if err != nil {
		t.Fatal(err)
	}
	page := []Change{{Table: "conversation_events", PK: pk, Column: "body", Value: value, ColVersion: 2,
		DBVersion: 1, SiteID: origin, OriginSeq: 1, Node: "origin", Owner: "origin", Op: "insert"}}
	test := func() []byte {
		t.Helper()
		s := originStore(t, "receiver")
		r := s.Replicator()
		executeSQL(t, s, "UPDATE sync_meta SET site=?,hlc=200000000000000000,applying=1", local)
		executeSQL(t, s, "INSERT INTO sessions(id,node_id) VALUES ('session','origin')")
		proof, err := json.Marshal(archiveClock{CL: 1, Version: 1, Site: origin})
		if err != nil {
			t.Fatal(err)
		}
		executeSQL(t, s, "INSERT INTO archive_event_clocks(pk,clock) VALUES (?,?)", pk, string(proof))
		executeSQL(t, s, "UPDATE sync_meta SET applying=0")
		executeSQL(t, s, `CREATE TRIGGER reject_journal_restore BEFORE UPDATE OF applying ON sync_meta
			WHEN OLD.applying=0 AND NEW.applying=1 AND EXISTS(SELECT 1 FROM archive_edits)
			BEGIN SELECT abs(-9223372036854775808); END`)
		if _, err := r.ApplyPage(ctx, page, origin, 1); err == nil || !strings.Contains(err.Error(), "integer overflow") {
			t.Fatalf("expected failure restoring apply mode after journal capture: %v", err)
		}
		var dirty int
		if err := s.Reader.QueryRow(`SELECT applying + (SELECT count(*) FROM archive_edits) + (SELECT count(*) FROM sync_batches)
			+ (SELECT count(*) FROM sync_log) + (SELECT count(*) FROM field_clock) + (SELECT count(*) FROM peer_positions WHERE seq>0)
			+ (SELECT count(*) FROM sync_source_cursors) FROM sync_meta`).Scan(&dirty); err != nil || dirty != 0 {
			t.Fatalf("journal failure left %d writes after rollback: %v", dirty, err)
		}
		executeSQL(t, s, "DROP TRIGGER reject_journal_restore")
		for i := 0; i < 2; i++ {
			if rejected, err := r.ApplyPage(ctx, page, origin, 1); err != nil || len(rejected) != 0 {
				t.Fatalf("archive edit apply %d: rejected=%v err=%v", i, rejected, err)
			}
		}
		var entries, live, applying int
		var savedBody string
		if err := s.Reader.QueryRow(`SELECT (SELECT count(*) FROM archive_edits), (SELECT body FROM archive_edits),
			(SELECT count(*) FROM conversation_events), applying FROM sync_meta`).Scan(&entries, &savedBody, &live, &applying); err != nil ||
			entries != 1 || savedBody != body || live != 0 || applying != 0 {
			t.Fatalf("journal state after retry entries=%d body=%q live=%d applying=%d: %v", entries, savedBody, live, applying, err)
		}
		if cursor, err := r.Cursor(ctx, origin); err != nil || cursor != 1 {
			t.Fatalf("journal cursor after retry = %d: %v", cursor, err)
		}
		relay, cursor, err := r.ChangePage(ctx, 0, nil, 1<<20)
		if err != nil || cursor != 2 || !bytes.Contains(relay, []byte(`"table":"archive_edits"`)) {
			t.Fatalf("expected incoming and local journal batches: cursor=%d %s: %v", cursor, relay, err)
		}
		return relay
	}
	actual := test()
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	if want := test(); !bytes.Equal(actual, want) {
		t.Fatalf("archive journal wire differs:\nselected: %s\nGo: %s", actual, want)
	}
}

func TestCompleteReplayVisibilityRollback(t *testing.T) {
	ctx := t.Context()
	if os.Getenv("AGENTPACK_IMPL_DB_APPLY") == "rust" {
		ctx = context.WithValue(ctx, dbApplyKey{}, true)
		if os.Getenv("AGENTPACK_IMPL_DB") != "go" && os.Getenv("AGENTPACK_LIB_DB") != "" {
			if lib := stateDBLibrary(); lib == nil || !lib.completeReplay {
				t.Fatal("qualification library lacks native replay completion")
			}
		}
	}
	s, err := Open(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	defer s.Close()
	executeSQL(t, s, "INSERT INTO sync_batches(origin,seq) VALUES (zeroblob(16),1)")
	executeSQL(t, s, "INSERT INTO sync_deferred(id,peer,version,sessions,changes) VALUES (1,zeroblob(16),1,'[]','[]')")
	const pk = "event"
	executeSQL(t, s, "INSERT INTO event_clock(pk,hlc,node,origin,version) VALUES (CAST('event' AS BLOB),1,'node',zeroblob(16),1)")
	executeSQL(t, s, "CREATE TRIGGER reject_visibility BEFORE UPDATE OF visibility ON event_clock BEGIN SELECT RAISE(ABORT,'replay visibility fault'); END")
	visible := []receivedChange{
		{Change: Change{Table: "sessions", Column: "title"}},
		{Change: Change{Table: "sessions", Column: "title"}},
		{Change: Change{Table: "conversation_events", Column: "body", PK: []byte(pk)}},
	}
	check := func(deferred, recorded, sequence, visibility int) {
		t.Helper()
		var d, r, v, e int
		err := s.Reader.QueryRow("SELECT (SELECT count(*) FROM sync_deferred), (SELECT count(*) FROM sync_replayed), (SELECT seq FROM sqlite_sequence WHERE name='sync_batches'), (SELECT visibility FROM event_clock)").Scan(&d, &r, &v, &e)
		if err != nil || d != deferred || r != recorded || v != sequence || e != visibility {
			t.Fatalf("replay state deferred=%d recorded=%d sequence=%d visibility=%d: %v", d, r, v, e, err)
		}
	}
	complete := func(visible []receivedChange) error {
		return Transaction(ctx, s.DB, func(tx *sql.Tx) error { return s.Replicator().completeReplay(ctx, tx, 1, visible) })
	}
	if err := complete(visible); err == nil || !strings.Contains(err.Error(), "replay visibility fault") {
		t.Fatalf("expected injected replay failure: %v", err)
	}
	check(1, 0, 1, 0)
	executeSQL(t, s, "DROP TRIGGER reject_visibility")
	if err := complete(visible); err != nil {
		t.Fatal(err)
	}
	check(0, 2, 2, 2)
	executeSQL(t, s, "INSERT INTO sync_deferred(id,peer,version,sessions,changes) VALUES (1,zeroblob(16),1,'[]','[]')")
	if err := complete(nil); err != nil {
		t.Fatal(err)
	}
	check(0, 2, 2, 2)
}

func TestConversationEventApplyArbitrationAndRollback(t *testing.T) {
	ctx := t.Context()
	if os.Getenv("AGENTPACK_IMPL_DB_APPLY") == "rust" {
		ctx = context.WithValue(ctx, dbApplyKey{}, true)
		if os.Getenv("AGENTPACK_IMPL_DB") != "go" && os.Getenv("AGENTPACK_LIB_DB") != "" {
			if lib := stateDBLibrary(); lib == nil || !lib.eventApply {
				t.Fatal("qualification library lacks native event apply")
			}
		}
	}
	s, err := Open(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	defer s.Close()
	pk := []byte("[\"session\",1]")
	executeSQL(t, s, "INSERT INTO sessions(id,node_id) VALUES ('session','owner')")
	site, err := s.SiteID(ctx)
	if err != nil {
		t.Fatal(err)
	}
	apply := func(op, node, text string, hlc, version int64) (bool, error) {
		t.Helper()
		c := receivedChange{Change: Change{Table: "conversation_events", PK: pk, SiteID: site, Node: node, ColVersion: hlc, Op: op}, keys: []any{"session", int64(1)}, value: text}
		var changed bool
		err := Transaction(ctx, s.DB, func(tx *sql.Tx) error {
			if _, err := tx.ExecContext(ctx, archiveApplyModeSQL, 1); err != nil {
				return err
			}
			var err error
			changed, err = s.Replicator().writeEvent(ctx, tx, version, c)
			if err != nil {
				return err
			}
			_, err = tx.ExecContext(ctx, archiveApplyModeSQL, 0)
			return err
		})
		return changed, err
	}
	test := func(op, node, text string, hlc, version int64, want bool) {
		t.Helper()
		if got, err := apply(op, node, text, hlc, version); err != nil || got != want {
			t.Fatalf("%s %d/%s batch %d: changed=%t want=%t: %v", op, hlc, node, version, got, want, err)
		}
	}
	test("insert", "b", "first", 10, 1, true)
	test("insert", "a", "earlier node", 10, 2, false)
	test("insert", "b", "same clock different batch", 10, 2, false)
	test("insert", "b", "same batch replacement", 10, 1, true)
	test("insert", "c", "later node", 10, 2, true)
	test("delete", "a", "", 11, 3, true)
	var tombstoneBatch int64
	if err := s.DB.QueryRow("INSERT INTO sync_batches(origin,seq) VALUES (zeroblob(16),1) RETURNING id").Scan(&tombstoneBatch); err != nil {
		t.Fatal(err)
	}
	executeSQL(t, s, "INSERT INTO sync_log(batch,\"table\",pk,\"column\",hlc,node,op) VALUES (?,'conversation_events',?,'-1',11,'a','delete')", tombstoneBatch, pk)
	executeSQL(t, s, "DELETE FROM event_clock WHERE pk=?", pk)
	test("insert", "z", "older than collected delete", 10, 4, false)
	test("insert", "b", "resurrected by later node", 11, 4, true)
	test("prune", "a", "", 1, 5, true)
	executeSQL(t, s, "CREATE TRIGGER reject_event_clock BEFORE UPDATE ON event_clock BEGIN SELECT RAISE(ABORT,'clock write fault'); END")
	if _, err := apply("insert", "a", "must roll back", 20, 6); err == nil || !strings.Contains(err.Error(), "clock write fault") {
		t.Fatalf("expected injected failure: %v", err)
	}
	var count, version int
	var deleted bool
	if err := s.Reader.QueryRow("SELECT (SELECT count(*) FROM conversation_events),version,deleted FROM event_clock WHERE pk=?", pk).Scan(&count, &version, &deleted); err != nil || count != 0 || version != 5 || !deleted {
		t.Fatalf("after rollback: bodies=%d version=%d deleted=%t: %v", count, version, deleted, err)
	}
}

func TestNativeTypedEventReplayWireMatchesGo(t *testing.T) {
	lib := stateDBLibrary()
	if lib == nil || !lib.typedEventApply {
		if os.Getenv("AGENTPACK_REQUIRE_DB_TYPED_EVENT") == "1" && os.Getenv("AGENTPACK_IMPL_DB") != "go" {
			t.Fatal("qualification library lacks native typed event apply")
		}
		t.Skip("native typed event apply unavailable")
	}
	t.Setenv("AGENTPACK_IMPL_DB_APPLY", "rust")
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	ctx := t.Context()
	old, next := originStore(t, "old"), originStore(t, "new")
	executeSQL(t, old, "INSERT INTO sessions(id,node_id) VALUES ('chat','old')")
	executeSQL(t, old, "UPDATE sessions SET node_id='new' WHERE id='chat'")
	oldSite, err := old.SiteID(ctx)
	if err != nil {
		t.Fatal(err)
	}
	if rejected := pullLog(t, old, next, oldSite); len(rejected) != 0 {
		t.Fatalf("handoff rejected: %v", rejected)
	}
	executeSQL(t, next, "INSERT INTO conversation_events(session_id,seq,body) VALUES ('chat',1,'{\"seq\":1}'),('chat',2,'{\"seq\":2}')")
	executeSQL(t, next, "UPDATE conversation_events SET body=CAST('{\"seq\":1,\"edited\":true}' AS BLOB) WHERE seq=1")
	executeSQL(t, next, "DELETE FROM conversation_events WHERE seq=2")
	nextSite, err := next.SiteID(ctx)
	if err != nil {
		t.Fatal(err)
	}
	page := func(t *testing.T, s *Store) string {
		t.Helper()
		wire, _, err := s.Replicator().LogPage(ctx, nextSite, 0, 1<<20)
		if err != nil {
			t.Fatal(err)
		}
		return string(wire)
	}
	wire := page(t, next)
	for _, mode := range []struct{ name, backend string }{{"native", ""}, {"go", "go"}} {
		t.Run(mode.name, func(t *testing.T) {
			t.Setenv("AGENTPACK_IMPL_DB", mode.backend)
			receiver := originStore(t, "receiver")
			if rejected := pullLog(t, next, receiver, nextSite); len(rejected) != 0 {
				t.Fatalf("events rejected before handoff: %v", rejected)
			}
			var pending int
			if err := receiver.Reader.QueryRow("SELECT count(*) FROM sync_deferred").Scan(&pending); err != nil || pending == 0 {
				t.Fatalf("expected deferred events before handoff, count=%d: %v", pending, err)
			}
			if rejected := pullLog(t, old, receiver, oldSite); len(rejected) != 0 {
				t.Fatalf("handoff rejected: %v", rejected)
			}
			var body, kind string
			var count int
			err := receiver.Reader.QueryRow("SELECT (SELECT count(*) FROM sync_deferred), (SELECT count(*) FROM conversation_events), body, typeof(body) FROM conversation_events WHERE session_id='chat' AND seq=1").Scan(&pending, &count, &body, &kind)
			if err != nil || pending != 0 || count != 1 || body != "{\"seq\":1,\"edited\":true}" || kind != "blob" {
				t.Fatalf("after replay pending=%d count=%d body=%q type=%s: %v", pending, count, body, kind, err)
			}
			if page(t, receiver) != wire {
				t.Fatal("replay changed the original wire bytes")
			}
		})
	}
}

func TestDeferredReplayReconciliationRollsBack(t *testing.T) {
	lib := stateDBLibrary()
	if (lib == nil || !lib.deferredReplay) && os.Getenv("AGENTPACK_REQUIRE_DB_DEFERRED_REPLAY") == "1" && os.Getenv("AGENTPACK_IMPL_DB") != "go" {
		t.Fatal("qualification library lacks native deferred replay")
	}
	modes := []struct{ name, backend string }{{"go", "go"}}
	if lib != nil {
		modes = append(modes, struct{ name, backend string }{"native", ""})
	}
	t.Setenv("AGENTPACK_IMPL_DB_APPLY", "rust")
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	ctx := t.Context()
	old, next := originStore(t, "old"), originStore(t, "new")
	executeSQL(t, old, "INSERT INTO sessions(id,node_id) VALUES ('chat','old')")
	executeSQL(t, old, "UPDATE sessions SET node_id='new' WHERE id='chat'")
	read := func(t *testing.T, s *Store, site []byte) ([]byte, int64) {
		t.Helper()
		wire, version, err := s.Replicator().LogPage(ctx, site, 0, 1<<20)
		if err != nil {
			t.Fatal(err)
		}
		return wire, version
	}
	site := func(s *Store) []byte {
		t.Helper()
		id, err := s.SiteID(ctx)
		if err != nil {
			t.Fatal(err)
		}
		return id
	}
	oldSite, newSite := site(old), site(next)
	if rejected := pullLog(t, old, next, oldSite); len(rejected) != 0 {
		t.Fatalf("handoff rejected: %v", rejected)
	}
	executeSQL(t, next, "INSERT INTO conversation_events(session_id,seq,body) VALUES ('chat',1,CAST('{\"seq\":1}' AS BLOB)),('chat',2,'{\"seq\":2}'),('chat',3,'{\"seq\":3}')")
	handoffWire, handoffVersion := read(t, old, oldSite)
	eventWire, eventVersion := read(t, next, newSite)
	var handoff, events []Change
	if err := json.Unmarshal(handoffWire, &handoff); err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(eventWire, &events); err != nil || len(events) != 3 || string(events[1].PK) != `["chat",2]` {
		t.Fatalf("unexpected synthetic event page %s: %v", eventWire, err)
	}
	parts := bytes.Split(eventWire, []byte("\n,"))
	if len(parts) != 3 {
		t.Fatalf("unexpected event encoding %s", eventWire)
	}
	want := bytes.Join([][]byte{parts[0], parts[2]}, []byte("\n,"))
	for _, mode := range modes {
		t.Run(mode.name, func(t *testing.T) {
			t.Setenv("AGENTPACK_IMPL_DB", mode.backend)
			receiver := originStore(t, "receiver")
			r := receiver.Replicator()
			executeSQL(t, receiver, `CREATE TRIGGER reject_deferred_position BEFORE INSERT ON peer_positions
				WHEN EXISTS(SELECT 1 FROM sync_deferred d JOIN sync_batches b ON b.origin=d.peer AND b.seq=d.version
				JOIN sync_log l ON l.batch=b.id WHERE d.peer=NEW.origin AND d.version=NEW.seq)
				BEGIN SELECT RAISE(ABORT,'deferred position fault'); END`)
			if _, err := r.ApplyLog(ctx, events, newSite, eventVersion); err == nil || !strings.Contains(err.Error(), "deferred position fault") {
				t.Fatalf("expected position failure after saving deferred relay: %v", err)
			}
			var dirty int
			if err := receiver.Reader.QueryRow(`SELECT applying + (SELECT count(*) FROM sync_deferred)
				+ (SELECT count(*) FROM sync_batches) + (SELECT count(*) FROM sync_log)
				+ (SELECT count(*) FROM peer_positions WHERE origin=?) FROM sync_meta`, newSite).Scan(&dirty); err != nil || dirty != 0 {
				t.Fatalf("deferred batch rollback left state: %d, %v", dirty, err)
			}
			executeSQL(t, receiver, "DROP TRIGGER reject_deferred_position")
			if rejected, err := r.ApplyLog(ctx, events, newSite, eventVersion); err != nil || len(rejected) != 0 {
				t.Fatalf("defer events: %v, %v", rejected, err)
			}
			var sessions, changes string
			wantChanges, err := json.Marshal(events)
			if err != nil {
				t.Fatal(err)
			}
			if err := receiver.Reader.QueryRow("SELECT sessions,changes FROM sync_deferred WHERE peer=? AND version=?", newSite, eventVersion).Scan(&sessions, &changes); err != nil || sessions != `["chat"]` || changes != string(wantChanges) {
				t.Fatalf("deferred payload changed: sessions=%s changes=%s: %v", sessions, changes, err)
			}
			executeSQL(t, receiver, "CREATE TRIGGER reject_event BEFORE INSERT ON conversation_events WHEN NEW.seq=2 BEGIN SELECT RAISE(ABORT,'invalid event'); END")
			type snapshot struct {
				deferred, events, clocks, quarantine, replayed int
				position                                       int64
				wire                                           string
			}
			state := func() snapshot {
				t.Helper()
				var s snapshot
				wire, _ := read(t, receiver, newSite)
				s.wire = string(wire)
				if err := receiver.Reader.QueryRow("SELECT (SELECT count(*) FROM sync_deferred), (SELECT count(*) FROM conversation_events), (SELECT count(*) FROM event_clock), (SELECT count(*) FROM sync_quarantine), (SELECT count(*) FROM sync_replayed), coalesce((SELECT seq FROM peer_positions WHERE origin=?),0)", oldSite).Scan(&s.deferred, &s.events, &s.clocks, &s.quarantine, &s.replayed, &s.position); err != nil {
					t.Fatal(err)
				}
				return s
			}
			before := snapshot{deferred: 1, wire: string(eventWire)}
			if got := state(); got != before {
				t.Fatalf("before replay = %+v, want %+v", got, before)
			}
			for _, table := range []string{"sync_quarantine", "sync_replayed"} {
				executeSQL(t, receiver, "CREATE TRIGGER replay_fault BEFORE INSERT ON "+table+" BEGIN SELECT RAISE(ABORT,'replay fault'); END")
				if _, err := r.ApplyLog(ctx, handoff, oldSite, handoffVersion); err == nil || !strings.Contains(err.Error(), "replay fault") {
					t.Fatalf("expected %s rollback: %v", table, err)
				}
				if got := state(); got != before {
					t.Fatalf("after %s failure = %+v, want %+v", table, got, before)
				}
				executeSQL(t, receiver, "DROP TRIGGER replay_fault")
			}
			if rejected, err := r.ApplyLog(ctx, handoff, oldSite, handoffVersion); err != nil || len(rejected) != 0 {
				t.Fatalf("retry handoff: %v, %v", rejected, err)
			}
			after := snapshot{events: 2, clocks: 2, quarantine: 1, replayed: 1, position: handoffVersion, wire: string(want)}
			if got := state(); got != after {
				t.Fatalf("after replay = %+v, want %+v", got, after)
			}
			var reason string
			if err := receiver.Reader.QueryRow("SELECT reason FROM sync_quarantine WHERE peer=? AND version=?", newSite, eventVersion).Scan(&reason); err != nil || reason != rejectedFieldValue {
				t.Fatalf("quarantine reason %q: %v", reason, err)
			}
		})
	}
}

func TestReplicatedFieldMutationRollsBack(t *testing.T) {
	ctx := t.Context()
	lib := stateDBLibrary()
	t.Setenv("AGENTPACK_IMPL_DB_APPLY", "rust")
	modes := []struct{ name, sender, receiver string }{{"go", "go", "go"}}
	if (lib == nil || !lib.fieldWrite) && os.Getenv("AGENTPACK_REQUIRE_DB_FIELD_WRITE") == "1" {
		t.Fatal("qualification library lacks native field writes")
	}
	if lib != nil {
		modes = []struct{ name, sender, receiver string }{{"go-to-native", "go", ""}, {"native-to-go", "", "go"}}
	}
	for _, mode := range modes {
		t.Run(mode.name, func(t *testing.T) {
			t.Setenv("AGENTPACK_IMPL_DB", mode.sender)
			sender := originStore(t, "a")
			t.Setenv("AGENTPACK_IMPL_DB", mode.receiver)
			receiver := originStore(t, "z")
			if driver, ok := receiver.DB.Driver().(dbConnector); ok && driver.lib.fieldWrite {
				_, err := receiver.DB.ExecContext(withDBOp(ctx, dbApplyField), "unused")
				if err == nil || !strings.Contains(err.Error(), "field mutation requires a transaction") {
					t.Fatalf("native deletion outside writer transaction: %v", err)
				}
			}

			site, err := sender.SiteID(ctx)
			if err != nil {
				t.Fatal(err)
			}
			executeSQL(t, sender, `UPDATE sync_meta SET hlc=200000000000000000;
				INSERT INTO project_packs VALUES ('keep','old location','old pack','old name'),('drop','location','pack','name')`)
			if rejected := pullLog(t, sender, receiver, site); len(rejected) != 0 {
				t.Fatalf("initial page rejected: %v", rejected)
			}
			syncer := receiver.Replicator()
			before, err := syncer.Position(ctx, site)
			if err != nil {
				t.Fatal(err)
			}
			executeSQL(t, sender, `DELETE FROM project_packs WHERE key='keep' OR key='drop'`)
			wire, after, err := sender.Replicator().LogPage(ctx, site, before, 1<<20)
			if err != nil {
				t.Fatal(err)
			}
			var deletes []Change
			if err := json.Unmarshal(wire, &deletes); err != nil || len(deletes) != 2 {
				t.Fatalf("expected two wire deletes, got %s: %v", wire, err)
			}
			keep := deletes[0]
			if string(keep.PK) != `["keep"]` {
				keep = deletes[1]
			}
			if string(keep.PK) != `["keep"]` || keep.Op != "delete" {
				t.Fatalf("missing wire tombstone for keep: %s", wire)
			}
			// The receiver's node sorts after the sender at the exact same HLC.
			executeSQL(t, receiver, "UPDATE sync_meta SET hlc=? WHERE id=1", keep.ColVersion-1)
			executeSQL(t, receiver, "UPDATE project_packs SET name='new name' WHERE key='keep'")
			var stamp int64
			if err := receiver.Reader.QueryRow(`SELECT hlc FROM field_clock WHERE "table"='project_packs' AND pk=? AND "column"='name'`, keep.PK).Scan(&stamp); err != nil || stamp != keep.ColVersion {
				t.Fatalf("expected equal HLC, got %d want %d: %v", stamp, keep.ColVersion, err)
			}

			check := func(location, pack string, rows, tombstones, clocks int, position int64) {
				t.Helper()
				var gotLocation, gotPack, name string
				if err := receiver.Reader.QueryRow("SELECT location,agentpack_id,name FROM project_packs WHERE key='keep'").Scan(&gotLocation, &gotPack, &name); err != nil || gotLocation != location || gotPack != pack || name != "new name" {
					t.Fatalf("keep row = %q, %q, %q: %v", gotLocation, gotPack, name, err)
				}
				var gotRows, gotTombstones, gotClocks int
				if err := receiver.Reader.QueryRow(`SELECT
					(SELECT count(*) FROM project_packs),
					count(*) FILTER (WHERE deleted=1 AND "column"='-1'),
					count(*) FILTER (WHERE "column"<>'-1') FROM field_clock WHERE "table"='project_packs'`).Scan(&gotRows, &gotTombstones, &gotClocks); err != nil || gotRows != rows || gotTombstones != tombstones || gotClocks != clocks {
					t.Fatalf("rows=%d tombstones=%d live clocks=%d: %v", gotRows, gotTombstones, gotClocks, err)
				}
				if got, err := syncer.Position(ctx, site); err != nil || got != position {
					t.Fatalf("position=%d want %d: %v", got, position, err)
				}
			}
			executeSQL(t, receiver, `CREATE TRIGGER reject_delete_clock BEFORE INSERT ON field_clock
				WHEN NEW."table"='project_packs' AND NEW."column"='-1' AND NEW.deleted=1
				AND NOT EXISTS(SELECT 1 FROM project_packs WHERE key='drop')
				AND (SELECT location FROM project_packs WHERE key='keep')=''
				BEGIN SELECT RAISE(ABORT,'tombstone write fault'); END`)
			if rejected, err := syncer.ApplyLog(ctx, deletes, site, after); err == nil || !strings.Contains(err.Error(), "tombstone write fault") {
				t.Fatalf("expected injected failure after row mutation: %v, rejected=%+v", err, rejected)
			}
			check("old location", "old pack", 2, 0, 8, before)
			executeSQL(t, receiver, "DROP TRIGGER reject_delete_clock")
			if rejected, err := syncer.ApplyLog(ctx, deletes, site, after); err != nil || len(rejected) != 0 {
				t.Fatalf("retry: rejected=%v err=%v", rejected, err)
			}
			check("", "", 1, 2, 1, after)
			if relayed, next, err := syncer.LogPage(ctx, site, before, 1<<20); err != nil || next != after || !bytes.Equal(relayed, wire) {
				t.Fatalf("delete retry changed relay bytes: next=%d want=%d err=%v\nrelayed %s\noriginal %s", next, after, err, relayed, wire)
			}
			if rejected, err := syncer.ApplyLog(ctx, deletes, site, after); err != nil || len(rejected) != 0 {
				t.Fatalf("replay: rejected=%v err=%v", rejected, err)
			}
			check("", "", 1, 2, 1, after)

			// Registry invalidation follows the same transaction as the row and its clock.
			executeSQL(t, sender, "INSERT INTO registry_drafts VALUES ('incoming','original')")
			if rejected := pullLog(t, sender, receiver, site); len(rejected) != 0 {
				t.Fatalf("initial registry page rejected: %v", rejected)
			}
			registryState := func() (body string, version, clock int64) {
				t.Helper()
				err := receiver.Reader.QueryRow(`SELECT body,
					(SELECT version FROM sync_table_versions WHERE "table"='registry_drafts'),
					(SELECT hlc FROM field_clock WHERE "table"='registry_drafts' AND pk=CAST('["incoming"]' AS BLOB) AND "column"='body')
					FROM registry_drafts WHERE id='incoming'`).Scan(&body, &version, &clock)
				if err != nil {
					t.Fatal(err)
				}
				return
			}
			body, version, clock := registryState()
			if body != "original" {
				t.Fatalf("initial registry body: %q", body)
			}
			executeSQL(t, sender, "UPDATE registry_drafts SET body='updated' WHERE id='incoming'")
			before, err = syncer.Position(ctx, site)
			if err != nil {
				t.Fatal(err)
			}
			wire, after, err = sender.Replicator().LogPage(ctx, site, before, 1<<20)
			if err != nil {
				t.Fatal(err)
			}
			var update []Change
			if err := json.Unmarshal(wire, &update); err != nil || len(update) != 1 {
				t.Fatalf("expected one registry field: %s: %v", wire, err)
			}
			executeSQL(t, receiver, `CREATE TRIGGER reject_registry_version BEFORE UPDATE ON sync_table_versions
				WHEN NEW."table"='registry_drafts' BEGIN SELECT RAISE(ABORT,'registry version fault'); END`)
			if rejected, err := syncer.ApplyLog(ctx, update, site, after); err == nil || !strings.Contains(err.Error(), "registry version fault") {
				t.Fatalf("expected registry failure: %v, rejected=%+v", err, rejected)
			}
			if got, err := syncer.Position(ctx, site); err != nil || got != before {
				t.Fatalf("position after registry rollback: %d want %d: %v", got, before, err)
			}
			if got, v, h := registryState(); got != body || v != version || h != clock {
				t.Fatalf("registry after rollback: %q, version=%d, clock=%d", got, v, h)
			}
			executeSQL(t, receiver, "DROP TRIGGER reject_registry_version")
			if rejected := pullLog(t, sender, receiver, site); len(rejected) != 0 {
				t.Fatalf("retry rejected: %v", rejected)
			}
			if got, v, h := registryState(); got != "updated" || v != version+1 || h != update[0].ColVersion {
				t.Fatalf("registry after retry: %q, version=%d, clock=%d", got, v, h)
			}
			executeSQL(t, receiver, `CREATE TRIGGER reject_registry_body BEFORE UPDATE OF body ON registry_drafts
				WHEN NEW.body='rejected' BEGIN SELECT RAISE(ABORT,'invalid registry body'); END`)
			executeSQL(t, sender, "UPDATE registry_drafts SET body='rejected' WHERE id='incoming'")
			if rejected := pullLog(t, sender, receiver, site); len(rejected) != 1 || rejected[0].Reason != rejectedFieldValue {
				t.Fatalf("expected quarantined row constraint: %v", rejected)
			}
			if got, v, h := registryState(); got != "updated" || v != version+1 || h != update[0].ColVersion {
				t.Fatalf("registry after rejection: %q, version=%d, clock=%d", got, v, h)
			}
		})
	}
}

func TestTypedReplicatedFieldSchema(t *testing.T) {
	if lib := stateDBLibrary(); lib == nil || !lib.typedFieldWrite {
		if os.Getenv("AGENTPACK_REQUIRE_DB_TYPED_FIELD_WRITE") == "1" && os.Getenv("AGENTPACK_IMPL_DB") != "go" {
			t.Fatal("qualification library lacks typed field mutations")
		}
		t.Skip("typed field mutations unavailable")
	}
	s := originStore(t, "receiver")
	ctx := t.Context()
	op := withDBOp(ctx, dbTypedFieldWrite)
	if _, err := s.DB.ExecContext(op, "put"); err == nil || !strings.Contains(err.Error(), "field mutation requires a transaction") {
		t.Fatalf("typed field mutation outside writer transaction: %v", err)
	}
	origin := bytes.Repeat([]byte{9}, 16)
	hourKey := []byte(`[7200,"origin","codex","","model"]`)
	args := func(table, column string, pk []byte, row ...any) []any {
		return append([]any{table, pk, column, 10, "origin", origin, 1, 0}, row...)
	}
	apply := func(run func(*sql.Tx) error) error {
		page := context.WithValue(ctx, dbPageTransactionKey{}, true)
		return Transaction(page, s.DB, func(tx *sql.Tx) error {
			if err := run(tx); err != nil {
				return err
			}
			_, err := tx.ExecContext(withDBOp(ctx, dbApplyFinishPage), "", false, nil, 0)
			return err
		})
	}
	err := apply(func(tx *sql.Tx) error {
		for _, tc := range []struct {
			want string
			args []any
		}{
			{"unknown replicated table", args("local_node", "node_id", []byte("[1]"), 1, "invalid")},
			{"unknown replicated field", args("usage_hourly", "hour", hourKey, 7200, "origin", "codex", "", "model", 11)},
			{"invalid replicated primary key value", args("archive_event_clocks", "clock", []byte(`["00FF"]`), "00FF", "{}")},
		} {
			if _, err := tx.ExecContext(op, "put", tc.args...); err == nil || !strings.Contains(err.Error(), tc.want) {
				t.Fatalf("expected %q: %v", tc.want, err)
			}
		}
		if _, err := tx.ExecContext(op, "put", args("usage_hourly", "turns", hourKey, 7200, "origin", "codex", "", "model", 11)...); err != nil {
			return err
		}
		_, err := tx.ExecContext(op, "put", args("archive_event_clocks", "clock", []byte(`["00FF"]`), []byte{0, 0xff}, "{}")...)
		return err
	})
	if err != nil {
		t.Fatal(err)
	}
	var turns, clocks int
	var proof string
	if err := s.Reader.QueryRow(`SELECT
		(SELECT turns FROM usage_hourly WHERE hour=7200 AND node_id='origin' AND harness='codex' AND folder_id='' AND model='model'),
		(SELECT clock FROM archive_event_clocks WHERE pk=X'00FF'), (SELECT count(*) FROM field_clock)`).Scan(&turns, &proof, &clocks); err != nil || turns != 11 || proof != "{}" || clocks != 2 {
		t.Fatalf("typed field state turns=%d proof=%q clocks=%d: %v", turns, proof, clocks, err)
	}
	executeSQL(t, s, "ALTER TABLE usage_hourly ADD COLUMN extra TEXT DEFAULT ''")
	if err := apply(func(tx *sql.Tx) error {
		_, err := tx.ExecContext(op, "put", args("usage_hourly", "extra", hourKey, 7200, "origin", "codex", "", "model", "fresh schema")...)
		return err
	}); err != nil {
		t.Fatalf("typed field schema after a completed apply page: %v", err)
	}
	var extra string
	if err := s.Reader.QueryRow("SELECT extra FROM usage_hourly").Scan(&extra); err != nil || extra != "fresh schema" {
		t.Fatalf("typed field in updated schema = %q: %v", extra, err)
	}
}
