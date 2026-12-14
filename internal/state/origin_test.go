package state

import (
	"bytes"
	"database/sql"
	"encoding/json"
	"testing"
)

func originStores(t *testing.T, names ...string) []*Store {
	t.Helper()
	stores := make([]*Store, 0, len(names))
	for _, name := range names {
		stores = append(stores, originStore(t, name))
	}
	return stores
}

func originStore(t *testing.T, name string) *Store {
	t.Helper()
	s, err := Open(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = s.Close() })
	if err := s.BindNode(t.Context(), name); err != nil {
		t.Fatal(err)
	}
	return s
}

func executeSQL(t *testing.T, store *Store, query string, args ...any) {
	t.Helper()
	if _, err := store.DB.ExecContext(t.Context(), query, args...); err != nil {
		t.Fatal(err)
	}
}

func pullLog(t *testing.T, from, to *Store, origin []byte) []RejectedChange {
	t.Helper()
	ctx := t.Context()
	after, err := to.Replicator().Position(ctx, origin)
	if err != nil {
		t.Fatal(err)
	}
	var rejected []RejectedChange
	for {
		data, next, err := from.Replicator().LogPage(ctx, origin, after, 1<<20)
		if err != nil {
			t.Fatal(err)
		}
		var changes []Change
		if err := json.Unmarshal(data, &changes); err != nil {
			t.Fatal(err)
		}
		refused, err := to.Replicator().ApplyLog(ctx, changes, origin, next)
		if err != nil {
			t.Fatal(err)
		}
		rejected = append(rejected, refused...)
		if next == after {
			return rejected
		}
		after = next
	}
}

func TestOriginLogOwnershipFieldsAndHandoff(t *testing.T) {
	stores := originStores(t, "a", "b", "c")
	checkOriginOwnership(t, stores[0], stores[1], stores[2])
}

func checkOriginOwnership(t *testing.T, a, b, c *Store) {
	t.Helper()
	as, _ := a.SiteID(t.Context())
	bs, _ := b.SiteID(t.Context())
	executeSQL(t, a, "INSERT INTO sessions(id,node_id,title,state) VALUES ('chat','a','first','live')")
	pullLog(t, a, b, as)
	executeSQL(t, a, "UPDATE sessions SET title='renamed' WHERE id='chat'")
	executeSQL(t, b, "UPDATE sessions SET closed_at=7,state='stolen',node_id='b' WHERE id='chat'")
	if rejected := pullLog(t, b, a, bs); len(rejected) != 2 {
		t.Fatalf("owned-field rejections %v", rejected)
	}
	// Undo the fixture's unauthorized local edit without logging a competing handoff.
	executeSQL(t, b, `UPDATE sync_meta SET applying=1 WHERE id=1;
	  UPDATE sessions SET node_id='a',state='live' WHERE id='chat';
	  UPDATE sync_meta SET applying=0 WHERE id=1`)
	executeSQL(t, a, "UPDATE sessions SET node_id='b',state='moved' WHERE id='chat'")
	if rejected := pullLog(t, a, b, as); len(rejected) != 0 {
		t.Fatalf("handoff rejections %v", rejected)
	}
	executeSQL(t, b, "UPDATE sessions SET state='started' WHERE id='chat'")
	executeSQL(t, b, `INSERT INTO conversation_events(session_id,seq,body) VALUES ('chat',1,'{"seq":1,"step":"append"}')`)
	executeSQL(t, b, `UPDATE conversation_events SET body='{"seq":1,"step":"edit"}' WHERE session_id='chat'`)
	executeSQL(t, b, `INSERT INTO conversation_events(session_id,seq,body) VALUES ('chat',2,'{"seq":2}');
	  DELETE FROM conversation_events WHERE session_id='chat' AND seq=2`)

	// A relay advertises B independently of its copy of A's handoff.
	if rejected := pullLog(t, b, c, bs); len(rejected) != 2 {
		t.Fatalf("non-owner's attempted move was not quarantined: %v", rejected)
	}
	var pending int
	if err := c.Reader.QueryRow("SELECT count(*) FROM sync_deferred").Scan(&pending); err != nil || pending == 0 {
		t.Fatalf("handoff dependency pending = %d, %v", pending, err)
	}
	if rejected := pullLog(t, b, c, as); len(rejected) != 0 {
		t.Fatalf("handoff relay rejections %v", rejected)
	}
	var title, owner, state, body string
	var closed, count int
	if err := c.Reader.QueryRow(`SELECT title,node_id,state,closed_at,
	 (SELECT count(*) FROM conversation_events WHERE session_id='chat'),
	 (SELECT body FROM conversation_events WHERE session_id='chat' AND seq=1)
	 FROM sessions WHERE id='chat'`).Scan(&title, &owner, &state, &closed, &count, &body); err != nil {
		t.Fatal(err)
	}
	if title != "renamed" || owner != "b" || state != "started" || closed != 7 || count != 1 || body != `{"seq":1,"step":"edit"}` {
		t.Fatalf("relay got %#v", []any{title, owner, state, closed, count, body})
	}
}

func TestOriginLogHLCAndRenewedFields(t *testing.T) {
	stores := originStores(t, "a", "b")
	checkOriginRenewal(t, stores[0], stores[1])
}

func checkOriginRenewal(t *testing.T, a, b *Store) {
	t.Helper()
	as, _ := a.SiteID(t.Context())
	bs, _ := b.SiteID(t.Context())
	// Both nodes start at the same future HLC. Node ID breaks the tie, and
	// an observed edit on B then wins without waiting for wall time.
	executeSQL(t, a, "UPDATE sync_meta SET hlc=200000000000000000 WHERE id=1")
	executeSQL(t, b, "UPDATE sync_meta SET hlc=200000000000000000 WHERE id=1")
	executeSQL(t, a, "INSERT INTO mesh_settings VALUES ('shared','a')")
	executeSQL(t, b, "INSERT INTO mesh_settings VALUES ('shared','b')")
	executeSQL(t, a, `INSERT INTO agent_credentials VALUES ('agent/token','{"rev":4}')`)
	executeSQL(t, b, `INSERT INTO agent_credentials VALUES ('agent/token','{"rev":1}')`)
	pullLog(t, a, b, as)
	pullLog(t, b, a, bs)
	var setting, credential string
	if err := a.Reader.QueryRow("SELECT value FROM mesh_settings").Scan(&setting); err != nil || setting != "b" {
		t.Fatalf("HLC tie resolved to %q: %v", setting, err)
	}
	executeSQL(t, b, "UPDATE mesh_settings SET value='b after observing a' WHERE key='shared'")
	executeSQL(t, b, `UPDATE agent_credentials SET value='{"rev":2}' WHERE key='agent/token'`)
	pullLog(t, b, a, bs)
	if err := a.Reader.QueryRow(`SELECT value,(SELECT value FROM agent_credentials) FROM mesh_settings`).Scan(&setting, &credential); err != nil || setting != "b after observing a" || credential != `{"rev":4}` {
		t.Fatalf("state=%q credential=%q err=%v", setting, credential, err)
	}
	// A losing field is still relayed through other peers with its original bytes.
	want, wantNext, err := b.Replicator().LogPage(t.Context(), bs, 0, 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	got, gotNext, err := a.Replicator().LogPage(t.Context(), bs, 0, 1<<20)
	if err != nil || gotNext != wantNext || !bytes.Equal(got, want) {
		t.Fatalf("relay from peer B: cursor=%d want %d same bytes=%t err=%v", gotNext, wantNext, bytes.Equal(got, want), err)
	}

}

func TestOriginTombstonesWaitForEveryPeer(t *testing.T) {
	s := originStores(t, "author")[0]
	ctx := t.Context()
	site, _ := s.SiteID(ctx)
	executeSQL(t, s, "INSERT INTO registry_peers(node_id,mesh) VALUES ('first',1),('second',1)")
	executeSQL(t, s, "INSERT INTO mesh_settings VALUES ('removed','initial')")
	executeSQL(t, s, "DELETE FROM mesh_settings WHERE key='removed'")
	high, err := s.Replicator().Position(ctx, site)
	if err != nil {
		t.Fatal(err)
	}
	for i, peer := range []string{"first", "second"} {
		if err := s.Replicator().Acknowledge(ctx, peer, site, high); err != nil {
			t.Fatal(err)
		}
		var count int
		if err := s.Reader.QueryRow("SELECT count(*) FROM field_clock WHERE deleted").Scan(&count); err != nil || count != 1-i {
			t.Fatalf("after %s: %d tombstones (%v)", peer, count, err)
		}
	}
	// A new peer receives the historical delete even after the clock is collected.
	other := originStores(t, "late")[0]
	pullLog(t, s, other, site)
	if err := other.Reader.QueryRow("SELECT value FROM mesh_settings WHERE key='removed'").Scan(new(string)); err != sql.ErrNoRows {
		t.Fatalf("deleted row returned: %v", err)
	}
	log, _, err := s.Replicator().LogPage(ctx, site, 0, 1<<20)
	if err != nil || !bytes.Contains(log, []byte(`"op":"delete"`)) {
		t.Fatalf("delete unavailable for fresh peers: %v", err)
	}
}

func TestArchivePruneCompactsAcknowledgedEventBodies(t *testing.T) {
	s := originStores(t, "archive")[0]
	ctx := t.Context()
	executeSQL(t, s, "INSERT INTO registry_peers(node_id,mesh) VALUES ('first',1),('second',1)")
	executeSQL(t, s, "INSERT INTO sessions(id,node_id) VALUES ('chat','archive')")
	executeSQL(t, s, `INSERT INTO conversation_events(session_id,seq,body) VALUES ('chat',1,'{"seq":1,"retention":"archive"}')`)
	if err := Transaction(ctx, s.DB, func(tx *sql.Tx) error {
		if err := RememberArchiveClocks(ctx, tx, "chat"); err != nil {
			return err
		}
		return PruneArchivedEvents(ctx, tx, "chat")
	}); err != nil {
		t.Fatal(err)
	}
	site, err := s.SiteID(ctx)
	if err != nil {
		t.Fatal(err)
	}
	high, err := s.Replicator().Position(ctx, site)
	if err != nil {
		t.Fatal(err)
	}
	for i, peer := range []string{"first", "second"} {
		if err := s.Replicator().Acknowledge(ctx, peer, site, high); err != nil {
			t.Fatal(err)
		}
		var bodies, prunes, proofs int
		err = s.Reader.QueryRow(`SELECT count(*) FILTER(WHERE "column"='body'), count(*) FILTER(WHERE op='prune'),
		 (SELECT count(*) FROM archive_event_clocks) FROM sync_log WHERE "table"='conversation_events'`).Scan(&bodies, &prunes, &proofs)
		if err != nil || bodies != 1-i || prunes != 1 || proofs != 1 {
			t.Fatalf("after %s: %d bodies, %d prunes, %d proofs: %v", peer, bodies, prunes, proofs, err)
		}
	}
}
