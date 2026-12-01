package state

import (
	"context"
	"database/sql"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"maps"
	"slices"
	"strings"
)

func legacyObjects(ctx context.Context, conn *sql.Conn, kind, condition string) ([]string, error) {
	rows, err := conn.QueryContext(ctx, "SELECT name FROM sqlite_schema WHERE type=? AND ("+condition+") ORDER BY name", kind)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var result []string
	for rows.Next() {
		var name string
		if err := rows.Scan(&name); err != nil {
			return nil, err
		}
		result = append(result, name)
	}
	return result, rows.Err()
}

func dropLegacyTriggers(ctx context.Context, conn *sql.Conn) error {
	names, err := legacyObjects(ctx, conn, "trigger", "name GLOB '*__crsql_*' OR name GLOB 'crsql_site_id_*_trig'")
	if err != nil {
		return err
	}
	for _, name := range names {
		if _, err := conn.ExecContext(ctx, "DROP TRIGGER "+ident(name)); err != nil {
			return err
		}
	}
	return nil
}

func cutover(ctx context.Context, conn *sql.Conn, fields map[string]tableFields) error {
	obsolete, err := legacyObjects(ctx, conn, "table", "name GLOB '*__crsql_clock' OR name GLOB '*__crsql_pks' OR name IN ('crsql_site_id','crsql_master','crsql_db_versions','crsql_tracked_peers')")
	if err != nil {
		return err
	}
	var site []byte
	if slices.Contains(obsolete, "crsql_site_id") {
		if err := conn.QueryRowContext(ctx, "SELECT site_id FROM crsql_site_id WHERE ordinal=0").Scan(&site); err != nil {
			return err
		}
		var pending int
		if err := conn.QueryRowContext(ctx, "SELECT count(*) FROM sync_deferred").Scan(&pending); err != nil {
			return err
		}
		if pending != 0 {
			return errors.New("finish deferred archive changes on the previous release before upgrading")
		}
		if err := migrateArchiveKeys(ctx, conn); err != nil {
			return err
		}
	} else {
		var node string
		if err := conn.QueryRowContext(ctx, "SELECT "+LocalNodeSQL).Scan(&node); err != nil {
			return err
		}
		site, err = hex.DecodeString(strings.TrimPrefix(node, "site:"))
		if err != nil {
			return err
		}
	}
	if len(site) != 16 {
		return errors.New("invalid replication site")
	}
	if _, err := conn.ExecContext(ctx, "INSERT INTO sync_meta(id,site) VALUES (1,?)", site); err != nil {
		return err
	}
	if err := stageLegacyDeletes(ctx, conn, fields, obsolete); err != nil {
		return err
	}
	// The CRR's ordinary tables already hold its materialized state. Keep those
	// pages in place and reclaim the shadow tables inside this transaction.
	for _, name := range obsolete {
		if _, err := conn.ExecContext(ctx, "DROP TABLE "+ident(name)); err != nil {
			return err
		}
	}
	for _, table := range slices.Sorted(maps.Keys(fields)) {
		if err := seedLog(ctx, conn, table, fields[table]); err != nil {
			return fmt.Errorf("seed %s: %w", table, err)
		}
	}
	if err := seedLegacyDeletes(ctx, conn); err != nil {
		return err
	}
	_, err = conn.ExecContext(ctx, `UPDATE sync_batches SET token=NULL;
		INSERT INTO peer_positions SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches) FROM sync_meta;
		INSERT INTO sync_table_versions SELECT "table",max(batch) FROM sync_log WHERE "table" GLOB 'registry_*' GROUP BY "table";`)
	return err
}

func seedLog(ctx context.Context, db *sql.Conn, table string, f tableFields) error {
	// Seed in groups of 64 rows so even the largest history can resume in pages.
	from := " FROM " + ident(table) + " t"
	token := literal("seed/"+table+"/") + "||(t.rowid/64)"
	if _, err := db.ExecContext(ctx, `INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),`+literal("seed/"+table+"/")+`||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM `+ident(table)+`) CROSS JOIN sync_meta`); err != nil {
		return err
	}
	columns := append([]string{"-row"}, f.columns...)
	if table == "conversation_events" || len(f.columns) == 1 {
		columns = f.columns
	}
	for _, col := range columns {
		value := "NULL"
		if col != "-row" {
			value = "t." + ident(col)
		}
		query := `INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,` + literal(table) + "," + f.keySQL("t.") + "," + literal(col) + "," + value + ",1," + LocalNodeSQL + ",'seed'" +
			from + " JOIN sync_batches b ON b.token=" + token + " ORDER BY t.rowid"
		if _, err := db.ExecContext(ctx, query); err != nil {
			return err
		}
		if table == "conversation_events" {
			_, err := db.ExecContext(ctx, `INSERT INTO event_clock(pk,hlc,node,origin,version,deleted)
			SELECT l.pk,l.hlc,l.node,b.origin,b.id,0 FROM sync_batches b JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/conversation_events/*'`)
			return err
		}
		revision := "0"
		if key := f.renew[col]; key != "" {
			revision = "CASE WHEN json_valid(l.value) THEN coalesce(json_extract(l.value," + literal("$."+key) + "),0) ELSE 0 END"
		}
		if _, err := db.ExecContext(ctx, `INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,`+revision+`
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB ? AND l."column"=?`, "seed/"+table+"/*", col); err != nil {
			return err
		}
	}
	return nil
}

// The only packed legacy keys that outlive cutover are archived event keys
// (text session ID followed by an integer event number).
func legacyEventKey(raw []byte) (string, int64, error) {
	bad := errors.New("invalid legacy archive event key")
	if len(raw) < 3 || raw[0] != 2 || raw[1]&7 != 3 {
		return "", 0, bad
	}
	read := func(body []byte, width int) (uint64, bool) {
		if width > 8 || len(body) < width {
			return 0, false
		}
		var value uint64
		for _, next := range body[:width] {
			value = value<<8 | uint64(next)
		}
		return value, true
	}
	width := int(raw[1] >> 3)
	length, ok := read(raw[2:], width)
	if !ok || length > uint64(len(raw)-2-width) {
		return "", 0, bad
	}
	raw = raw[2+width:]
	session := string(raw[:length])
	raw = raw[length:]
	if session == "" || len(raw) == 0 || raw[0]&7 != 1 || len(raw) != 1+int(raw[0]>>3) {
		return "", 0, bad
	}
	seq, ok := read(raw[1:], len(raw)-1)
	if !ok || int64(seq) <= 0 {
		return "", 0, bad
	}
	return session, int64(seq), nil
}

func migrateArchiveKeys(ctx context.Context, db *sql.Conn) error {
	convert := func(old []byte) ([]byte, error) {
		session, seq, err := legacyEventKey(old)
		if err != nil {
			return nil, err
		}
		var key []byte
		err = db.QueryRowContext(ctx, "SELECT CAST(json_array(?,?) AS BLOB)", session, seq).Scan(&key)
		return key, err
	}
	rows, err := db.QueryContext(ctx, "SELECT pk FROM archive_event_clocks")
	if err != nil {
		return err
	}
	var keys [][]byte
	for rows.Next() {
		var pk []byte
		if err := rows.Scan(&pk); err != nil {
			rows.Close()
			return err
		}
		keys = append(keys, pk)
	}
	if err := errors.Join(rows.Err(), rows.Close()); err != nil {
		return err
	}
	for _, old := range keys {
		key, err := convert(old)
		if err != nil {
			return err
		}
		if _, err := db.ExecContext(ctx, "UPDATE archive_event_clocks SET pk=? WHERE pk=?", key, old); err != nil {
			return err
		}
	}
	rows, err = db.QueryContext(ctx, "SELECT id,edit,body FROM archive_edits")
	if err != nil {
		return err
	}
	type pending struct{ id, metadata, body string }
	var edits []pending
	for rows.Next() {
		var edit pending
		if err := rows.Scan(&edit.id, &edit.metadata, &edit.body); err != nil {
			rows.Close()
			return err
		}
		edits = append(edits, edit)
	}
	if err := errors.Join(rows.Err(), rows.Close()); err != nil {
		return err
	}
	for _, row := range edits {
		var edit archiveEdit
		if err := json.Unmarshal([]byte(row.metadata), &edit); err != nil {
			return err
		}
		edit.PK, err = convert(edit.PK)
		if err != nil {
			return err
		}
		metadata, err := json.Marshal(edit)
		if err != nil {
			return err
		}
		id := archivedValueHash(string(metadata) + "\x00" + row.body)
		if _, err := db.ExecContext(ctx, "UPDATE archive_edits SET id=?,edit=? WHERE id=?", id, string(metadata), row.id); err != nil {
			return err
		}
	}
	return nil
}

// Retain legacy row deletions, including deleted accounts, so an offline
// cutover snapshot cannot revive a row that was deleted on the active mesh.
func stageLegacyDeletes(ctx context.Context, conn *sql.Conn, fields map[string]tableFields, obsolete []string) error {
	if _, err := conn.ExecContext(ctx, `CREATE TEMP TABLE legacy_deletes("table" TEXT NOT NULL,pk BLOB NOT NULL)`); err != nil {
		return err
	}
	for _, table := range slices.Sorted(maps.Keys(fields)) {
		clock, pks := table+"__crsql_clock", table+"__crsql_pks"
		if !slices.Contains(obsolete, clock) || !slices.Contains(obsolete, pks) {
			continue
		}
		if _, err := conn.ExecContext(ctx, `INSERT INTO legacy_deletes
		 SELECT ?,`+fields[table].keySQL("p.")+" FROM "+ident(clock)+" c JOIN "+ident(pks)+` p
		 ON c.key=p.__crsql_key WHERE c.col_name='-1' AND c.col_version%2=0`, table); err != nil {
			return err
		}
	}
	return nil
}

func seedLegacyDeletes(ctx context.Context, conn *sql.Conn) error {
	_, err := conn.ExecContext(ctx, `INSERT INTO sync_batches(origin,seq,token)
	 SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'legacy-delete/'||bucket
	 FROM (SELECT DISTINCT rowid/64 AS bucket FROM legacy_deletes) CROSS JOIN sync_meta;
	 INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
	 SELECT b.id,l."table",l.pk,'-1',NULL,2,(SELECT node_id FROM local_node WHERE id=1),'seed_delete'
	 FROM legacy_deletes l JOIN sync_batches b ON b.token='legacy-delete/'||(l.rowid/64);
	 INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,deleted)
	 SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,1
	 FROM sync_batches b JOIN sync_log l ON l.batch=b.id WHERE b.token GLOB 'legacy-delete/*' AND l."table"<>'conversation_events';
	 INSERT INTO event_clock(pk,hlc,node,origin,version,deleted)
	 SELECT l.pk,l.hlc,l.node,b.origin,b.id,1
	 FROM sync_batches b JOIN sync_log l ON l.batch=b.id WHERE b.token GLOB 'legacy-delete/*' AND l."table"='conversation_events';
	 DROP TABLE legacy_deletes;`)
	return err
}
