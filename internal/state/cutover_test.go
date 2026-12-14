package state

import (
	"bytes"
	"compress/gzip"
	"database/sql"
	"encoding/json"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"testing/fstest"

	"github.com/olegpustovit/agentpack/internal/sqlite"
)

func legacyFixture(t *testing.T) string {
	t.Helper()
	fixture, err := os.Open("testdata/crr-v58.db.gz")
	if err != nil {
		t.Fatal(err)
	}
	defer fixture.Close()
	reader, err := gzip.NewReader(fixture)
	if err != nil {
		t.Fatal(err)
	}
	defer reader.Close()
	data, err := io.ReadAll(reader)
	if err != nil {
		t.Fatal(err)
	}
	home := t.TempDir()
	if err := os.WriteFile(filepath.Join(home, "state.db"), data, 0600); err != nil {
		t.Fatal(err)
	}
	return home
}

func TestCutoverFromCRRFixture(t *testing.T) {
	store, err := Open(legacyFixture(t))
	if err != nil {
		t.Fatal(err)
	}
	defer store.Close()
	var integrity, title, body, journal, journalID, journalBody string
	var shadows, deletes int
	err = store.Reader.QueryRow(`SELECT (SELECT quick_check FROM pragma_quick_check),
	 (SELECT title FROM sessions WHERE id='old'),(SELECT body FROM conversation_events WHERE session_id='old'),
	 (SELECT edit FROM archive_edits),(SELECT id FROM archive_edits), (SELECT body FROM archive_edits), (SELECT count(*) FROM sqlite_schema WHERE name GLOB '*crsql*'),
	 (SELECT count(*) FROM sync_log WHERE "table"='users' AND op='seed_delete')`).Scan(&integrity, &title, &body, &journal, &journalID, &journalBody, &shadows, &deletes)
	if err != nil || integrity != "ok" || title != "preserved" || body != `{"seq":1}` || shadows != 0 || deletes != 1 {
		t.Fatalf("migrated rows: %q, %q, %q, %d shadows, %d deletes, %v", integrity, title, body, shadows, deletes, err)
	}
	var edit archiveEdit
	const legacyID = "229e5d6ce049aacdecd407fc747a8300f4dfcafddbee0242fb3102eb7da437b0"
	if err := json.Unmarshal([]byte(journal), &edit); err != nil {
		t.Fatal(err)
	}
	id, seq, err := eventKey(edit.PK)
	if err != nil || id != "old" || seq != 1 || journalID != legacyID || archivedValueHash(journal+"\x00"+journalBody) != legacyID {
		t.Fatalf("legacy journal identity changed: %q, %q, %d, %v", journalID, id, seq, err)
	}
	var proof []byte
	if err := store.Reader.QueryRow("SELECT pk FROM archive_event_clocks").Scan(&proof); err != nil || !bytes.Equal(proof, []byte(`["old",1]`)) {
		t.Fatalf("archive proof key did not migrate: %v", err)
	}
	peer := originStores(t, "joined")[0]
	site, _ := store.SiteID(t.Context())
	if refused := pullLog(t, store, peer, site); len(refused) != 0 {
		t.Fatalf("fixture seed was quarantined: %v", refused)
	}
	if err := peer.Reader.QueryRow("SELECT title FROM sessions WHERE id='old'").Scan(&title); err != nil || title != "preserved" {
		t.Fatalf("seed did not supply the session: %q %v", title, err)
	}
	// Main must still be able to apply and acknowledge the journal by its
	// original ID after converting the archive proof's primary key.
	archive, err := OpenArchive(store.home)
	if err != nil {
		t.Fatal(err)
	}
	defer archive.Close()
	local, err := store.NodeID(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	executeSQL(t, store, "UPDATE sessions SET archived_at=1 WHERE id='old'")
	executeSQL(t, store, "INSERT INTO mesh_settings VALUES ('main_node',?),('archive_node',?)", local, local)
	if err := store.DrainArchiveEdits(t.Context()); err != nil {
		t.Fatal(err)
	}
	if err := archive.QueryRow("SELECT body FROM conversation_events WHERE session_id='old' AND seq=1").Scan(&body); err != nil || body != journalBody {
		t.Fatalf("migrated journal did not update the archive: %q %v", body, err)
	}
	// The acknowledgement must match the stable ID the other peer received.
	pullLog(t, store, peer, site)
	var retained int
	if err := peer.Reader.QueryRow("SELECT count(*) FROM archive_edits").Scan(&retained); err != nil || retained != 0 {
		t.Fatalf("peer retained %d acknowledged legacy journals: %v", retained, err)
	}
}

func TestCutoverRejectsDeferredLegacyChangesWithoutMigrating(t *testing.T) {
	home := legacyFixture(t)
	open := func() *sql.DB {
		t.Helper()
		db, err := sqlite.OpenPlain(filepath.Join(home, "state.db"), sqlite.PlainOptions{})
		if err != nil {
			t.Fatal(err)
		}
		return db
	}
	db := open()
	_, err := db.Exec(`INSERT INTO sync_deferred(peer,version,sessions,changes) VALUES (randomblob(16),1,'[]','[]')`)
	if err != nil {
		t.Fatal(err)
	}
	if err := db.Close(); err != nil {
		t.Fatal(err)
	}
	if store, err := Open(home); err == nil {
		store.Close()
		t.Fatal("migrated with deferred legacy changes")
	} else if !strings.Contains(err.Error(), "finish deferred archive changes") {
		t.Fatal(err)
	}
	db = open()
	defer db.Close()
	var version, oldTriggers, newTables int
	err = db.QueryRow(`SELECT (SELECT version FROM schema_meta),
	  (SELECT count(*) FROM sqlite_schema WHERE type='trigger' AND name GLOB '*__crsql_*'),
	  (SELECT count(*) FROM sqlite_schema WHERE name='sync_log')`).Scan(&version, &oldTriggers, &newTables)
	if err != nil || version != 58 || oldTriggers == 0 || newTables != 0 {
		t.Fatalf("migration did not roll back: version=%d legacy_triggers=%d log_tables=%d: %v", version, oldTriggers, newTables, err)
	}
}

func TestCutoverFixtureAcrossBackends(t *testing.T) {
	lib := stateDBLibrary()
	if lib == nil {
		t.Skip("native state DB unavailable")
	}
	if !lib.migrationPolicy {
		if os.Getenv("AGENTPACK_LIB_DB") != "" {
			t.Fatal("qualification library lacks native migration policy")
		}
		t.Skip("installed library lacks native migration policy")
	}
	snapshot := func(home, backend string) (string, int64) {
		t.Helper()
		t.Setenv("AGENTPACK_IMPL_DB", backend)
		s, err := Open(home)
		if err != nil {
			t.Fatal(err)
		}
		defer s.Close()
		site, err := s.SiteID(t.Context())
		if err != nil {
			t.Fatal(err)
		}
		wire, cursor, err := s.Replicator().LogPage(t.Context(), site, 0, 1<<20)
		if err != nil || cursor == 0 {
			t.Fatalf("read migrated origin log at %d: %v", cursor, err)
		}
		return string(wire), cursor
	}
	for _, pairing := range [][2]string{{"", "go"}, {"go", ""}} {
		home := legacyFixture(t)
		before, cursor := snapshot(home, pairing[0])
		after, reopenedCursor := snapshot(home, pairing[1])
		if before != after || cursor != reopenedCursor {
			t.Fatalf("origin wire changed on reopen with %q after %q", pairing[1], pairing[0])
		}
	}
}

func TestCutoverRollsBackAfterShadowDrop(t *testing.T) {
	path := filepath.Join(legacyFixture(t), "state.db")
	var db *sql.DB
	if lib := stateDBLibrary(); lib != nil {
		db = sql.OpenDB(dbConnector{lib: lib, path: path, pragmas: []string{"busy_timeout(5000)"}, immediate: true})
	} else {
		var err error
		db, err = openStateWriter("file:" + filepath.ToSlash(path))
		if err != nil {
			t.Fatal(err)
		}
	}
	defer db.Close()
	db.SetMaxOpenConns(1)
	files, err := fs.Glob(migrationFiles, "migrations/*.sql")
	if err != nil {
		t.Fatal(err)
	}
	source := make(fstest.MapFS, len(files))
	for _, name := range files {
		data, err := migrationFiles.ReadFile(name)
		if err != nil {
			t.Fatal(err)
		}
		if name == "migrations/0059_origin_log.sql" {
			data = append(data, []byte(`
CREATE TRIGGER reject_seed_delete BEFORE INSERT ON sync_log WHEN NEW.op='seed_delete'
BEGIN SELECT RAISE(ABORT,'legacy tombstone fault'); END;`)...)
		}
		source[name] = &fstest.MapFile{Data: data}
	}
	if err := migrate(t.Context(), db, source); err == nil || !strings.Contains(err.Error(), "legacy tombstone fault") {
		t.Fatalf("expected injected tombstone failure, got %v", err)
	}
	var version, shadows, triggers, leftovers int
	var proof []byte
	err = db.QueryRow(`SELECT (SELECT version FROM schema_meta),
   (SELECT count(*) FROM sqlite_schema WHERE type='table' AND name GLOB '*__crsql_*'),
   (SELECT count(*) FROM sqlite_schema WHERE type='trigger' AND name GLOB '*__crsql_*'),
   (SELECT count(*) FROM sqlite_schema WHERE name='sync_log') +
   (SELECT count(*) FROM sqlite_temp_schema WHERE name='legacy_deletes'),
   (SELECT pk FROM archive_event_clocks)`).Scan(&version, &shadows, &triggers, &leftovers, &proof)
	if err != nil || version != 58 || shadows == 0 || triggers == 0 || leftovers != 0 || len(proof) == 0 || proof[0] != 2 {
		t.Fatalf("legacy state after rollback: version=%d shadows=%d triggers=%d leftovers=%d proof=%x: %v", version, shadows, triggers, leftovers, proof, err)
	}
	if err := migrate(t.Context(), db, migrationFiles); err != nil {
		t.Fatalf("retry migrate: %v", err)
	}
	var deletes int
	if err := db.QueryRow("SELECT count(*) FROM sync_log WHERE op='seed_delete'").Scan(&deletes); err != nil || deletes == 0 {
		t.Fatalf("retry seeded %d deletions: %v", deletes, err)
	}
}
