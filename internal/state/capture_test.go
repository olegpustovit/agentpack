package state

import (
	"bytes"
	"database/sql"
	"os"
	"strings"
	"testing"
)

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

func TestCaptureConversationKeyChanges(t *testing.T) {
	store := originStores(t, "owner")[0]
	executeSQL(t, store, "INSERT INTO sessions(id,node_id) VALUES ('old','owner')")
	executeSQL(t, store, "UPDATE sessions SET id='chat' WHERE id='old'")
	executeSQL(t, store, "INSERT INTO conversation_events(session_id,seq,body) VALUES ('chat',1,'first')")
	executeSQL(t, store, "UPDATE conversation_events SET body='edited' WHERE session_id='chat' AND seq=1")
	executeSQL(t, store, "UPDATE conversation_events SET body=body WHERE session_id='chat' AND seq=1")
	executeSQL(t, store, "UPDATE conversation_events SET seq=2 WHERE session_id='chat' AND seq=1")

	var events string
	if err := store.Reader.QueryRow(`SELECT group_concat(op || ':' || CAST(pk AS TEXT) || ':' || coalesce(value,''), ' ' ORDER BY id)
	 FROM sync_log WHERE "table"='conversation_events' AND owner='owner'`).Scan(&events); err != nil {
		t.Fatal(err)
	}
	if want := `insert:["chat",1]:first update:["chat",1]:edited delete:["chat",1]: insert:["chat",2]:edited`; events != want {
		t.Fatalf("event capture = %q, want %q", events, want)
	}
	var rekeyed bool
	if err := store.Reader.QueryRow(`SELECT EXISTS(SELECT 1 FROM sync_log
	 WHERE "table"='sessions' AND pk=CAST('["old"]' AS BLOB) AND op='delete')
	 AND EXISTS(SELECT 1 FROM sync_log
	 WHERE "table"='sessions' AND pk=CAST('["chat"]' AS BLOB) AND op='insert' AND "column"='node_id' AND value='owner')`).Scan(&rekeyed); err != nil || !rekeyed {
		t.Fatalf("session rekey captured = %t, %v", rekeyed, err)
	}
}

func TestNativeCaptureInstallationMatchesGo(t *testing.T) {
	lib := stateDBLibrary()
	if lib == nil || !lib.captureInstall {
		if os.Getenv("AGENTPACK_IMPL_DB") != "go" && os.Getenv("AGENTPACK_IMPL_DB_CAPTURE") == "rust" && os.Getenv("AGENTPACK_LIB_DB") != "" {
			t.Fatal("requested native library lacks capture installation")
		}
		t.Skip("native capture installation unavailable")
	}
	t.Setenv("AGENTPACK_IMPL_DB_CAPTURE", "rust")
	ctx := t.Context()
	capture := func() (schema string, log []byte) {
		t.Helper()
		store, err := Open(t.TempDir())
		if err != nil {
			t.Fatal(err)
		}
		defer store.Close()
		if err := store.Reader.QueryRowContext(ctx, "SELECT group_concat(sql,char(10) ORDER BY name) FROM sqlite_schema WHERE name='sync_local_batch' OR name GLOB 'sync_capture_*'").Scan(&schema); err != nil {
			t.Fatal(err)
		}
		if err := store.BindNode(ctx, "capture-owner"); err != nil {
			t.Fatal(err)
		}
		site := bytes.Repeat([]byte{9}, 16)
		executeSQL(t, store, "UPDATE peer_positions SET origin=?", site)
		executeSQL(t, store, "UPDATE sync_meta SET site=?,hlc=200000000000000000 WHERE id=1", site)
		if err := Transaction(ctx, store.DB, func(tx *sql.Tx) error {
			_, err := tx.ExecContext(ctx, "INSERT INTO sessions(id,node_id) VALUES ('chat','capture-owner'); INSERT INTO conversation_events(session_id,seq,body) VALUES ('chat',1,'written'); UPDATE conversation_events SET body='edited' WHERE session_id='chat';")
			return err
		}); err != nil {
			t.Fatal(err)
		}
		executeSQL(t, store, "UPDATE conversation_events SET body=body WHERE session_id='chat'")
		executeSQL(t, store, "UPDATE conversation_events SET seq=2 WHERE session_id='chat'")
		log, next, err := store.Replicator().LogPage(ctx, site, 0, 1<<20)
		if err != nil || next != 2 {
			t.Fatalf("capture cursor=%d want 2 err=%v", next, err)
		}
		return schema, log
	}
	nativeSchema, nativeLog := capture()
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	goSchema, goLog := capture()
	if nativeSchema != goSchema || !strings.Contains(nativeSchema, "sync_capture_conversation_events_rekey") {
		t.Fatal("installed capture trigger SQL differs")
	}
	if !bytes.Equal(nativeLog, goLog) {
		t.Fatalf("capture logs differ:\nNative: %s\nGo: %s", nativeLog, goLog)
	}
}
