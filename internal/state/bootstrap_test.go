package state

import (
	"bytes"
	"compress/gzip"
	"database/sql"
	"encoding/hex"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// The standalone Rust build embeds this policy without requiring a Go toolchain.
func TestFreshBootstrapPolicyMatchesGo(t *testing.T) {
	s, err := Open(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	defer s.Close()
	seed := legacySeedScripts("INSERT INTO sync_meta(id,site) SELECT 1,unhex(substr(node_id,6)) FROM local_node WHERE id=1", s.fields, nil)
	var sql bytes.Buffer
	for _, script := range append(seed, captureScripts(s.fields)...) {
		sql.Write(script.sql)
		sql.WriteString(";\n")
	}
	sql.WriteString(backfillAccountIncarnationsSQL + "\n" + crewMemoryIndexDDL + ";\n" + crewItemsIndexDDL + ";\n")
	const path = "../../rustlibs/db/src/bootstrap.sql.gz"
	if os.Getenv("AGENTPACK_UPDATE_DB_BOOTSTRAP") == "1" {
		var packed bytes.Buffer
		writer := gzip.NewWriter(&packed)
		if _, err := writer.Write(sql.Bytes()); err != nil {
			t.Fatal(err)
		}
		if err := writer.Close(); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, packed.Bytes(), 0644); err != nil {
			t.Fatal(err)
		}
		return
	}
	packed, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	reader, err := gzip.NewReader(bytes.NewReader(packed))
	if err != nil {
		t.Fatal(err)
	}
	defer reader.Close()
	got, err := io.ReadAll(reader)
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(got, sql.Bytes()) {
		t.Fatal("bootstrap policy differs from Go. Run AGENTPACK_UPDATE_DB_BOOTSTRAP=1 go test -count=1 ./internal/state -run '^TestFreshBootstrapPolicyMatchesGo$'")
	}
}

func TestNativeBootstrapMatchesGo(t *testing.T) {
	lib := stateDBLibrary()
	if lib == nil || !lib.freshBootstrap {
		if os.Getenv("AGENTPACK_REQUIRE_DB_BOOTSTRAP") == "1" && os.Getenv("AGENTPACK_IMPL_DB") != "go" {
			t.Fatal("qualification library lacks native fresh bootstrap")
		}
		t.Skip("native fresh bootstrap unavailable")
	}
	ctx := t.Context()
	home := t.TempDir()
	path := filepath.Join(home, "state.db")
	if err := prepareStateFile(path); err != nil {
		t.Fatal(err)
	}
	open := func() *sql.DB {
		return sql.OpenDB(dbConnector{lib: lib, path: path, pragmas: []string{"foreign_keys(1)", "synchronous(FULL)"}})
	}
	bootstrap := func() (string, error) {
		db := open()
		defer db.Close()
		conn, err := db.Conn(ctx)
		if err != nil {
			return "", err
		}
		defer conn.Close()
		if err := conn.Raw(func(driver any) error {
			_, err := driver.(*dbConn).call(ctx, dbBootstrap, [][]byte{nil}, false)
			return err
		}); err != nil {
			return "", err
		}
		var site string
		err = conn.QueryRowContext(ctx, "SELECT hex(site) FROM sync_meta WHERE id=1").Scan(&site)
		return site, err
	}
	result := make(chan error, 1)
	var concurrentSite string
	go func() {
		var err error
		concurrentSite, err = bootstrap()
		result <- err
	}()
	siteHex, err := bootstrap()
	if otherErr := <-result; err != nil || otherErr != nil || siteHex != concurrentSite || len(siteHex) != 32 {
		t.Fatalf("concurrent bootstrap: sites %q / %q, errors %v / %v", siteHex, concurrentSite, err, otherErr)
	}

	native := open()
	defer native.Close()
	var local string
	var version, position, changes, aliases int
	err = native.QueryRow("SELECT node_id, (SELECT version FROM schema_meta), (SELECT seq FROM peer_positions), (SELECT count(*) FROM sync_log), (SELECT count(*) FROM local_node_aliases WHERE node_id='local') FROM local_node").Scan(&local, &version, &position, &changes, &aliases)
	if err != nil || local != "site:"+strings.ToLower(siteHex) || version != SchemaVersion() || position != 0 || changes != 0 || aliases != 1 {
		t.Fatalf("initial state local=%q version=%d position=%d changes=%d aliases=%d: %v", local, version, position, changes, aliases, err)
	}
	schema := func(db *sql.DB) string {
		t.Helper()
		var result string
		if err := db.QueryRow("SELECT group_concat(sql,char(10) ORDER BY name) FROM sqlite_schema").Scan(&result); err != nil {
			t.Fatal(err)
		}
		return result
	}
	nativeSchema := schema(native)
	if _, err := native.Exec("INSERT INTO crew_memories(id,text,state) VALUES ('memory','bootstrapmemory','{\"status\":\"active\"}'); INSERT INTO crew_items(thread_id,seq,kind,body) VALUES ('thread',1,'message','{\"text\":\"bootstrapitem\"}')"); err != nil {
		t.Fatal(err)
	}
	for _, fixture := range []struct{ table, term string }{{"crew_memory_fts", "bootstrapmemory"}, {"crew_items_fts", "bootstrapitem"}} {
		var count int
		if err := native.QueryRow(fmt.Sprintf("SELECT count(*) FROM %s WHERE %s MATCH ?", fixture.table, fixture.table), fixture.term).Scan(&count); err != nil || count != 1 {
			t.Fatalf("%s did not index a fresh row: %d %v", fixture.table, count, err)
		}
	}
	if err := native.Close(); err != nil {
		t.Fatal(err)
	}
	if reopened, err := bootstrap(); err != nil || reopened != siteHex {
		t.Fatalf("reopen changed site to %q: %v", reopened, err)
	}

	from, err := Open(home)
	if err != nil {
		t.Fatal(err)
	}
	defer from.Close()
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	peer, err := Open(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	defer peer.Close()
	if nativeSchema != schema(peer.Reader) {
		t.Fatal("native fresh schema differs from Go")
	}
	for _, pair := range [][2]*Store{{from, peer}, {peer, from}} {
		source, receiver := pair[0], pair[1]
		site, err := source.SiteID(ctx)
		if err != nil {
			t.Fatal(err)
		}
		key := hex.EncodeToString(site)
		if err := source.Mesh().SetSetting(ctx, key, "bootstrap parity"); err != nil {
			t.Fatal(err)
		}
		if rejected := pullLog(t, source, receiver, site); len(rejected) != 0 {
			t.Fatalf("replication rejected: %v", rejected)
		}
		if got, err := receiver.Mesh().Setting(ctx, key); err != nil || got != "bootstrap parity" {
			t.Fatalf("replicated value = %q: %v", got, err)
		}
	}
	if err := from.Close(); err != nil {
		t.Fatal(err)
	}
	rollback, err := Open(home)
	if err != nil {
		t.Fatal(err)
	}
	defer rollback.Close()
	if site, err := rollback.SiteID(ctx); err != nil || !strings.EqualFold(hex.EncodeToString(site), siteHex) {
		t.Fatalf("Go reopen changed site to %x: %v", site, err)
	}
}
