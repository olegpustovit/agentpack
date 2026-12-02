package state

import "testing"

func TestCaptureKeyChange(t *testing.T) {
	store, err := Open(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	defer store.Close()
	if err := store.Mesh().SetSetting(t.Context(), "old", "value"); err != nil {
		t.Fatal(err)
	}
	version, err := store.DBVersion(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	if _, err := store.DB.Exec("UPDATE mesh_settings SET key=key,value=value WHERE key='old'"); err != nil {
		t.Fatal(err)
	}
	if got, err := store.DBVersion(t.Context()); err != nil || got != version {
		t.Fatalf("no-op advanced version from %d to %d: %v", version, got, err)
	}
	if _, err := store.DB.Exec("UPDATE mesh_settings SET key='new' WHERE key='old'"); err != nil {
		t.Fatal(err)
	}
	var deletes, inserts int
	if err := store.Reader.QueryRow(`SELECT count(*) FILTER (WHERE op='delete' AND CAST(pk AS TEXT)='["old"]'),
  count(*) FILTER (WHERE op='insert' AND CAST(pk AS TEXT)='["new"]' AND value='value')
  FROM sync_log WHERE "table"='mesh_settings' AND batch>?`, version).Scan(&deletes, &inserts); err != nil {
		t.Fatal(err)
	}
	if deletes != 1 || inserts != 1 {
		t.Fatalf("rekey captured %d deletes and %d inserts", deletes, inserts)
	}
}
