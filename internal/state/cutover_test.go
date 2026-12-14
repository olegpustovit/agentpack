package state

import (
	"bytes"
	"compress/gzip"
	"database/sql"
	"encoding/json"
	"io"
	"os"
	"path/filepath"
	"strings"
	"testing"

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
