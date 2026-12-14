package state

import (
	"context"
	"database/sql"
	"fmt"
	"maps"
	"os"
	"slices"
	"strings"
)

// Enable capture in the same migration that declares its tables. A batch is
// opened on the first write of a transaction, and subsequent rows reuse it.
func installCapture(ctx context.Context, conn *sql.Conn, fields map[string]tableFields) error {
	scripts := captureScripts(fields)
	if os.Getenv("AGENTPACK_IMPL_DB_CAPTURE") == "rust" {
		if native, err := runNativeSchemaScripts(ctx, conn, dbInstallCapture, nil, scripts); err != nil || native {
			return err
		}
	}
	for _, script := range scripts {
		if _, err := conn.ExecContext(ctx, string(script.sql)); err != nil {
			if script.name != "" {
				return fmt.Errorf("install capture on %s: %w", script.name, err)
			}
			return err
		}
	}
	return nil
}

// Field policy and SQLite's table metadata feed the same trigger definitions
// on both execution paths.
func captureScripts(fields map[string]tableFields) []schemaScript {
	scripts := []schemaScript{{sql: []byte(`CREATE TRIGGER IF NOT EXISTS sync_local_batch AFTER INSERT ON sync_batches
	WHEN NEW.token IS NOT NULL BEGIN
		UPDATE sync_meta SET token=NEW.token,batch=NEW.id,
		 hlc=max(hlc+1,CAST(unixepoch('subsec')*1000 AS INTEGER)*65536),
		 stamp=max(hlc+1,CAST(unixepoch('subsec')*1000 AS INTEGER)*65536) WHERE id=1;
		INSERT INTO peer_positions(origin,seq) VALUES (NEW.origin,NEW.seq)
		 ON CONFLICT(origin) DO UPDATE SET seq=excluded.seq;
	END;`)}}
	for _, table := range slices.Sorted(maps.Keys(fields)) {
		f := fields[table]
		for _, action := range []string{"insert", "update", "delete", "rekey"} {
			trigger := ident("sync_capture_" + table + "_" + action)
			scripts = append(scripts, schemaScript{sql: []byte("DROP TRIGGER IF EXISTS " + trigger)})
			when := "(SELECT applying=0 FROM sync_meta WHERE id=1)"
			event := action
			var statements string
			switch action {
			case "update":
				if len(f.columns) == 0 {
					continue
				}
				var different []string
				for _, col := range f.columns {
					different = append(different, "OLD."+ident(col)+" IS NOT NEW."+ident(col))
				}
				when += " AND " + f.sameKeySQL() + " AND (" + strings.Join(different, " OR ") + ")"
				statements = captureRows(table, f, "update")
			case "rekey":
				event = "UPDATE"
				if table == "conversation_events" {
					event += " OF session_id, seq"
				} else if table == "sessions" {
					event += " OF id"
				}
				when += " AND NOT (" + f.sameKeySQL() + ")"
				statements = captureRows(table, f, "delete") + captureRows(table, f, "insert")
			default:
				statements = captureRows(table, f, action)
			}
			if strings.HasPrefix(table, "registry_") {
				statements += `INSERT INTO sync_table_versions("table",version)
				SELECT ` + literal(table) + `,batch FROM sync_meta WHERE id=1
				ON CONFLICT("table") DO UPDATE SET version=version+1;`
			}
			query := fmt.Sprintf(`CREATE TRIGGER %s AFTER %s ON %s WHEN %s BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				%s
			END`, trigger, event, ident(table), when, statements)
			scripts = append(scripts, schemaScript{name: table, sql: []byte(query)})
		}
	}
	return scripts
}

func (f tableFields) sameKeySQL() string {
	comparisons := make([]string, len(f.keys))
	for i, key := range f.keys {
		col := ident(key)
		comparisons[i] = "OLD." + col + " IS NEW." + col + " COLLATE BINARY"
	}
	return strings.Join(comparisons, " AND ")
}

func captureRows(table string, f tableFields, action string) string {
	ref := "NEW."
	if action == "delete" {
		ref = "OLD."
	}
	pk := f.keySQL(ref)
	owner, ownerClock := "''", "0"
	switch f.owner {
	case "sessions.node_id":
		owner = "coalesce((SELECT node_id FROM sessions WHERE id=" + ref + "session_id),'')"
		ownerClock = "coalesce((SELECT hlc FROM field_clock WHERE \"table\"='sessions' AND pk=CAST(json_array(" + ref + "session_id) AS BLOB) AND \"column\"='node_id'),0)"
	case "node_id":
		owner = ref + "node_id"
		if action == "update" && table != "crew_threads" {
			owner = "OLD.node_id"
		}
		if table == "crew_threads" && action == "update" {
			ownerClock = "coalesce((SELECT hlc FROM field_clock WHERE \"table\"='crew_threads' AND pk=" + pk + " AND \"column\"='node_id'),0)"
		}
		if table == "sessions" && action != "insert" {
			ownerClock = "coalesce((SELECT hlc FROM field_clock WHERE \"table\"='sessions' AND pk=" + pk + " AND \"column\"='node_id'),0)"
		}
	}
	// A conversation event captures only its body. The trigger checks for
	// changed values before entering this path, so it can write one row directly.
	if table == "conversation_events" {
		column, value, op := "'body'", "NEW.body", literal(action)
		if action == "delete" {
			column, value, op = "'-1'", "NULL", "CASE prune WHEN 1 THEN 'prune' ELSE 'delete' END"
		}
		return fmt.Sprintf(`INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		 SELECT batch,'conversation_events',%s,%s,%s,stamp,%s,%s,%s,%s FROM sync_meta WHERE id=1;
		 INSERT INTO event_clock(pk,hlc,node,origin,version,deleted)
		 SELECT l.pk,l.hlc,l.node,m.site,l.batch,l.op IN ('delete','prune')
		 FROM sync_log l CROSS JOIN sync_meta m WHERE l.id=last_insert_rowid() AND m.id=1
		 ON CONFLICT(pk) DO UPDATE SET hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,
		 version=excluded.version,visibility=0,deleted=excluded.deleted;`,
			pk, column, value, LocalNodeSQL, owner, ownerClock, op)
	}
	op := literal(action)
	var columns []string
	var revisionCases []string
	if action == "delete" {
		columns = append(columns, "('-1',NULL,1)")
	} else {
		if action == "insert" && !strings.HasPrefix(table, "registry_") {
			columns = append(columns, "('-row',NULL,1)")
		}
		names := slices.Clone(f.columns)
		if table == "sessions" {
			names = append(slices.DeleteFunc(names, func(c string) bool { return c == "node_id" }), "node_id")
		}
		for _, name := range names {
			col := ident(name)
			changed := "1"
			value := "NEW." + col
			if action == "update" {
				changed = value + " IS NOT OLD." + col
			} else if !strings.HasPrefix(table, "registry_") && (name != f.owner || table == "crew_threads") {
				changed = value + " IS NOT (" + f.defaults[name] + ")"
			}
			if key := f.renew[name]; key != "" {
				revisionCases = append(revisionCases, "WHEN l.\"column\"="+literal(name)+" AND json_valid(l.value) THEN coalesce(json_extract(l.value,"+literal("$."+key)+"),0)")
			}
			columns = append(columns, "("+literal(name)+","+value+","+changed+")")
		}
	}
	revision := "0"
	if len(revisionCases) > 0 {
		revision = "CASE " + strings.Join(revisionCases, " ") + " ELSE 0 END"
	}

	author := LocalNodeSQL
	if (action == "insert" && f.owner == "node_id" && table != "sessions") || table == "crew_threads" && action == "update" {
		author = "CASE WHEN binding=" + owner + " AND binding<>'' THEN binding ELSE " + author + " END"
	}
	query := fmt.Sprintf(`INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,%s,%s,col,val,stamp,%s,%s,%s,%s
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES %s) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	`, literal(table), pk, author, owner, ownerClock, op, strings.Join(columns, ","))
	// The range uses the number of fields as an upper bound on this row's
	// log entries. Never scan the other rows in a large transaction.
	query += fmt.Sprintf(`INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,%s,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-%d AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"=%s AND l.pk=%s
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	`, revision, len(columns), literal(table), pk)
	if action == "delete" {
		query += `DELETE FROM field_clock WHERE "table"=` + literal(table) + " AND pk=" + pk + ` AND "column"<>'-1';`
	}
	return query
}
