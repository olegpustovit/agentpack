package state

import (
	"bytes"
	"compress/gzip"
	"encoding/json"
	"io"
	"os"
	"path/filepath"
	"testing"
)

func TestCutoverFromCRRFixture(t *testing.T) {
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
	store, err := Open(home)
	if err != nil {
		t.Fatal(err)
	}
	defer store.Close()
	var integrity, title, body, journal string
	var shadows, deletes int
	err = store.Reader.QueryRow(`SELECT (SELECT quick_check FROM pragma_quick_check),
	 (SELECT title FROM sessions WHERE id='old'),(SELECT body FROM conversation_events WHERE session_id='old'),
	 (SELECT edit FROM archive_edits), (SELECT count(*) FROM sqlite_schema WHERE name GLOB '*crsql*'),
	 (SELECT count(*) FROM sync_log WHERE "table"='users' AND op='seed_delete')`).Scan(&integrity, &title, &body, &journal, &shadows, &deletes)
	if err != nil || integrity != "ok" || title != "preserved" || body != `{"seq":1}` || shadows != 0 || deletes != 1 {
		t.Fatalf("migrated rows: %q, %q, %q, %d shadows, %d deletes, %v", integrity, title, body, shadows, deletes, err)
	}
	var edit archiveEdit
	if json.Unmarshal([]byte(journal), &edit) != nil || !bytes.Equal(edit.PK, []byte(`["old",1]`)) {
		t.Fatal("late archive journal's event key did not migrate")
	}
	var proof []byte
	if err := store.Reader.QueryRow("SELECT pk FROM archive_event_clocks").Scan(&proof); err != nil || !bytes.Equal(proof, edit.PK) {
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
}
