use super::*;

// The corresponding reads are typed statements in ap_db (replication.rs).
fn decision(db: &mut Handle, op: u32, args: &[&[u8]]) -> Result<u8, String> {
    let (status, [result, _]) = db.invoke(op, args, 65536)?;
    if status != ap_abi::ERR_OK {
        return Err(format!("replication operation {op} failed ({status})"));
    }
    Ok(result.first().copied().unwrap_or(0))
}
#[derive(Default)]
struct Table {
    keys: Vec<(String, bool)>,
    fields: HashSet<String>,
}
fn schema(db: &mut Handle) -> Result<HashMap<String, Table>, String> {
    let mut tables = HashMap::<String, Table>::new();
    bound_rows(
        db,
        DB_PREPARE,
        b"SELECT t.tbl_name,p.name,p.type,p.pk FROM sqlite_schema t
        JOIN pragma_table_info(t.tbl_name) p WHERE t.type='trigger'
        AND t.name='sync_capture_'||t.tbl_name||'_insert'
        ORDER BY p.pk",
        &[],
        4,
        |row| {
            let t = tables.entry(db_string(row)?).or_default();
            let name = db_string(row)?;
            let kind = db_string(row)?;
            if take_integer(row)? == 0 {
                t.fields.insert(name);
            } else {
                t.keys.push((name, kind.eq_ignore_ascii_case("blob")));
            }
            Ok(())
        },
    )?;
    Ok(tables)
}
fn owned(table: &str, col: &str) -> bool {
    match table {
        "sessions" => !matches!(
            col,
            "name" | "title" | "closed_at" | "archived_at" | "archived_seq"
        ),
        "crew_threads" => !matches!(col, "-row" | "-1" | "account" | "created_at" | "spec"),
        "acp_session_owners"
        | "agent_snapshots"
        | "blob_locations"
        | "cache_locations"
        | "conversation_events"
        | "issue_counts"
        | "limit_samples"
        | "limits"
        | "mesh_nodes"
        | "node_settings"
        | "usage_hourly"
        | "app_instances" => true,
        _ => false,
    }
}
fn revision(c: &Change) -> Option<i64> {
    let key = match (c.table.as_str(), c.column.as_str()) {
        ("agent_credentials", "value")
        | ("crew_members" | "crew_threads", "spec")
        | ("crew_turns", "execution") => "rev",
        ("git_identities", "secret") | ("mcp_credentials", "state") => "generation",
        _ => return Some(0),
    };
    let v = c
        .value
        .data
        .as_str()
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .unwrap_or_default();
    if v[key].is_null() {
        Some(0)
    } else {
        v[key].as_i64().filter(|x| *x >= 0)
    }
}
struct Field<'a> {
    change: &'a Change,
    keys: Vec<Vec<u8>>,
    params: [Vec<u8>; 9],
    revision: i64,
}
impl Change {
    fn prepare<'a>(
        &'a self,
        tables: &HashMap<String, Table>,
        origin: &[u8],
    ) -> Result<Field<'a>, &'static str> {
        let invalid = "invalid replicated change";
        let table = tables
            .get(&self.table)
            .ok_or("unknown replicated table or column")?;
        let marker = matches!(self.column.as_str(), "-1" | "-row");
        if !marker && !table.fields.contains(&self.column) {
            return Err("unknown replicated table or column");
        }
        if !(1..=i64::MAX - 65536).contains(&self.hlc)
            || self.origin_seq < 1
            || self.node.is_empty()
            || self.node.len() > 256
            || !(0..=self.hlc).contains(&self.owner_hlc)
        {
            return Err(invalid);
        }
        if self.node.starts_with("site:") && self.node[5..] != hex(origin) {
            return Err("offline author does not match origin");
        }
        match self.op.as_str() {
            "seed" if self.hlc == 1 => (),
            "seed_delete" if self.hlc == 2 && self.column == "-1" => (),
            "insert" if self.column != "-1" => (),
            "update" if !marker => (),
            "delete" if self.column == "-1" => (),
            "prune" if self.column == "-1" && self.table == "conversation_events" => (),
            _ => return Err("invalid replicated operation"),
        }
        let pk = decode(&self.pk).map_err(|_| invalid)?;
        let raw: Vec<Value> = serde_json::from_slice(&pk).map_err(|_| invalid)?;
        if raw.is_empty() || raw.len() != table.keys.len() {
            return Err(invalid);
        }
        let mut keys = Vec::new();
        for ((name, binary), value) in table.keys.iter().zip(raw) {
            let key = if *binary {
                blob(&unhex(value.as_str().ok_or(invalid)?).map_err(|_| invalid)?)
            } else if let Some(s) = value.as_str() {
                text_param(s)
            } else {
                integer(value.as_i64().ok_or(invalid)?).to_vec()
            };
            if owned(&self.table, &self.column)
                && !matches!(self.op.as_str(), "seed" | "seed_delete" | "prune")
            {
                if self.owner != self.node {
                    return Err("owned field was written by a non-owner");
                }
                if name == "node_id" && key != text_param(&self.node) {
                    return Err("owned field primary key names another node");
                }
            }
            keys.push(key);
        }
        let value = self.value.param().ok_or("invalid replicated value")?;
        if marker && value != NULL {
            return Err("invalid replicated value");
        }
        let revision = revision(self).ok_or("invalid credential revision")?;
        Ok(Field {
            change: self,
            keys,
            params: [
                text_param(&self.table),
                blob(&pk),
                text_param(&self.column),
                value,
                integer(self.hlc).to_vec(),
                text_param(&self.node),
                text_param(&self.owner),
                integer(self.owner_hlc).to_vec(),
                text_param(&self.op),
            ],
            revision,
        })
    }
}
#[derive(PartialEq)]
enum Outcome {
    Changed,
    Lost,
    Hold,
    Reject(&'static str),
}
use Outcome::*;
impl Field<'_> {
    fn apply(
        &self,
        db: &mut Handle,
        id: i64,
        origin: &[u8],
        proof: bool,
    ) -> Result<Outcome, String> {
        let c = self.change;
        let [table, pk, column, value, hlc, node, owner, seen, op] = &self.params;
        let key = &self.keys[0];
        let version = integer(id);
        let rev = integer(self.revision);
        if owned(&c.table, &c.column) && !matches!(c.op.as_str(), "seed" | "seed_delete" | "prune")
        {
            match c.table.as_str() {
                "sessions" | "conversation_events" => {
                    let insert = c.table == "sessions" && c.op == "insert";
                    if insert && c.column == "node_id" && value != owner {
                        return Ok(Reject("session creator is not its owner"));
                    }
                    match decision(
                        db,
                        50,
                        &[b"", key, owner, seen, hlc, &integer(insert.into())],
                    )? {
                        1 => (),
                        2 => return Ok(Hold),
                        _ => return Ok(Reject("owned field conflicts with the session owner")),
                    }
                }
                "crew_threads" => {
                    if value != node
                        || decision(db, 51, &[b"", key, pk, node, origin, op, seen])? != 1
                    {
                        return Ok(Reject("thread owner conflicts with its recorded owner"));
                    }
                }
                _ => (),
            }
        }
        if c.table == "sessions"
            && c.column == "archived_at"
            && c.value.data.as_i64().is_some_and(|x| x > 0)
        {
            let mut active = false;
            bound_rows(db, 55, b"", &[key], 1, |row| {
                active = take_integer(row)? != 0;
                Ok(())
            })?;
            if active {
                return Ok(Hold);
            }
        }
        if c.table == "conversation_events" {
            return self.event(db, &version, origin, proof);
        }
        let mut effective_hlc = hlc.clone();
        let mut effective_node = node.clone();
        if c.table == "users"
            && c.column == "incarnation"
            && c.value
                .data
                .as_str()
                .is_some_and(|s| s.starts_with("legacy:"))
        {
            let mut found = false;
            bound_rows(db, 52, b"", &[pk, key, value], 2, |row| {
                effective_hlc = integer(take_integer(row)?).to_vec();
                effective_node = text_param(&db_string(row)?);
                found = true;
                Ok(())
            })?;
            if !found {
                return Ok(Lost);
            }
        }
        let conflict = decision(
            db,
            49,
            &[
                b"",
                table,
                pk,
                column,
                hlc,
                node,
                &version,
                &rev,
                &effective_hlc,
                &effective_node,
            ],
        )?;
        let mut wins = conflict == 2;
        if conflict != 0 && c.table == "crew_memories" && c.column == "state" {
            let forgotten = c
                .value
                .data
                .as_str()
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .is_some_and(|v| v["status"] == "forgotten");
            bound_rows(
                db,
                56,
                b"",
                &[key, &integer(forgotten.into()), &integer(wins.into())],
                1,
                |row| {
                    wins = take_integer(row)? != 0;
                    Ok(())
                },
            )?;
        }
        if !wins {
            return Ok(Lost);
        }
        let mode: &[u8] = if c.column == "-1" { b"delete" } else { b"put" };
        let mut args = vec![
            mode,
            table,
            pk,
            column,
            &effective_hlc,
            &effective_node,
            origin,
            &version,
            &rev,
        ];
        args.extend(self.keys.iter().map(Vec::as_slice));
        if !matches!(c.column.as_str(), "-row" | "-1") {
            args.push(value)
        }
        Ok(if decision(db, 48, &args)? == 0 {
            Changed
        } else {
            Reject("replicated value violates a table constraint")
        })
    }
    fn event(
        &self,
        db: &mut Handle,
        version: &[u8],
        origin: &[u8],
        proof: bool,
    ) -> Result<Outcome, String> {
        let c = self.change;
        let [_, pk, _, value, hlc, node, ..] = &self.params;
        let Ok((session, seq)) = serde_json::from_slice::<(String, i64)>(&pk[1..]) else {
            return Ok(Reject("invalid archive event key"));
        };
        if session.is_empty() || session.len() > 256 || seq < 1 {
            return Ok(Reject("invalid archive event key"));
        }
        let mut clock = None;
        bound_rows(db, 53, b"", &[pk], 1, |row| {
            clock = Some(serde_json::from_str::<Value>(&db_string(row)?).unwrap_or_default());
            Ok(())
        })?;
        let prune = c.op == "prune";
        if prune && !proof && !clock.as_ref().is_some_and(|v| v["pruned_by"] == c.origin) {
            return Ok(Reject("archive prune is missing its proof"));
        }
        if let Some(clock) = clock.filter(|_| c.op != "seed_delete") {
            if c.op == "seed" {
                return Ok(Lost);
            }
            let Some(stamp) = clock["version"].as_i64().filter(|v| *v >= 0) else {
                return Ok(Reject("invalid archived event clock"));
            };
            if !clock["site"]
                .as_str()
                .and_then(|s| decode(s).ok())
                .is_some_and(|b| b.len() == 16)
            {
                return Ok(Reject("invalid archived event clock"));
            }
            let mut edit = Some((
                c.value.data.as_str().unwrap_or_default().to_owned(),
                c.hlc,
                c.node.clone(),
                c.origin.clone(),
            ));
            if prune {
                edit = None;
                scan_bound_rows(
                    db,
                    54,
                    b"",
                    &[pk, &self.keys[0], &self.keys[1]],
                    4,
                    FRAME,
                    |row| {
                        edit = Some((
                            db_string(row)?,
                            take_integer(row)?,
                            db_string(row)?,
                            B64.encode(take_cell::<16>(row, 4)?),
                        ));
                        Ok(true)
                    },
                )?;
            }
            if let Some((body, ver, author, site)) = edit {
                let cmp = (ver, author.as_str())
                    .cmp(&(stamp, clock["node"].as_str().unwrap_or_default()));
                if cmp.is_gt()
                    || cmp.is_eq() && clock["hash"] != hex(&Sha256::digest(body.as_bytes()))
                {
                    let deleted = c.op == "delete";
                    if !deleted
                        && !serde_json::from_str::<Value>(&body).is_ok_and(|v| v["seq"] == seq)
                    {
                        return Ok(Reject("invalid archived event body"));
                    }
                    let meta=json!({"pk":c.pk,"session":session,"cl":if deleted{2}else{1},"version":ver,"site":site,"node":author,"deleted":deleted}).to_string();
                    let hash = hex(&Sha256::digest(format!("{meta}\0{body}")));
                    decision(
                        db,
                        47,
                        &[
                            b"",
                            &text_param(&hash),
                            &text_param(&meta),
                            &text_param(&body),
                        ],
                    )?;
                    if !prune {
                        return Ok(Changed);
                    }
                } else if !prune {
                    return Ok(Lost);
                }
            }
        }
        let mode: &[u8] = if prune {
            b"prune"
        } else if c.column == "-1" {
            b"delete"
        } else {
            b"put"
        };
        let mut args = vec![
            mode,
            pk,
            hlc,
            node,
            origin,
            version,
            &self.keys[0],
            &self.keys[1],
        ];
        if mode == b"put" {
            args.push(value)
        }
        Ok(if decision(db, 40, &args)? == 1 {
            Changed
        } else {
            Lost
        })
    }
}

struct Page<'a> {
    tables: HashMap<String, Table>,
    db: &'a mut Handle,
    blocked: HashMap<String, HashSet<String>>,
    rejected: Vec<Vec<u8>>,
    changed: HashSet<String>,
    /// Chats whose events or row changed, for `DERIVE_COUNTERS`.
    chats: HashSet<String>,
}

// An owner does not log `last_seq` and `last_event_at` for every event, so a copy reads them off its events.
// An archived chat's events never reach a new copy; Main archives only a complete tail, so `archived_seq` counts them.
const DERIVE_COUNTERS: &[u8] = b"UPDATE sessions SET
    last_seq=max(last_seq,archived_seq,coalesce((SELECT max(seq) FROM conversation_events WHERE session_id=?1),0)),
    last_event_at=max(last_event_at,coalesce((SELECT CASE WHEN json_valid(body) THEN
        min(CAST(json_extract(body,'$.ts') AS INTEGER),9000000000000)*1000000 END
        FROM conversation_events WHERE session_id=?1 ORDER BY seq DESC LIMIT 1),0))
    WHERE id=?1 AND node_id<>(SELECT node_id FROM local_node WHERE id=1)";
impl Page<'_> {
    fn batch(
        &mut self,
        source: &str,
        seq: i64,
        changes: &[Change],
        replay: Option<(i64, i64)>,
    ) -> Result<(), String> {
        let raw = decode(source)?;
        let origin = blob(&raw);
        let mut fields = Vec::new();
        let mut rejects = Vec::new();
        for c in changes {
            if c.origin != source || c.origin_seq != seq || c.batch != seq {
                return Err("unexpected origin in log batch".into());
            }
            match c.prepare(&self.tables, &raw) {
                Ok(f) => fields.push(f),
                Err(reason) => rejects.push(text_param(reason)),
            }
        }
        let mut id = 0;
        if let Some((_, batch)) = replay {
            id = batch
        } else if !fields.is_empty() {
            bound_rows(self.db, 20, b"", &[&origin, &integer(seq)], 1, |row| {
                id = take_integer(row)?;
                Ok(())
            })?;
            if id == 0 {
                return Ok(());
            }
        }
        let blocked = self.blocked.entry(source.into()).or_default();
        let mut sessions = HashSet::new();
        let mut proofs = HashSet::new();
        for f in &fields {
            let c = f.change;
            match c.table.as_str() {
                "sessions" | "archive_blobs" | "conversation_events" => {
                    sessions.insert(String::from_utf8_lossy(&f.keys[0][1..]).into_owned());
                }
                "archive_event_clocks" => {
                    let key = &f.keys[0][1..];
                    if let Ok((session, _)) = serde_json::from_slice::<(String, i64)>(key) {
                        sessions.insert(session);
                    }
                    if c.column == "clock"
                        && c.value
                            .data
                            .as_str()
                            .and_then(|s| serde_json::from_str::<Value>(s).ok())
                            .is_some_and(|v| v["pruned_by"] == source)
                    {
                        proofs.insert(key);
                    }
                }
                _ => (),
            }
        }
        let mut hold = !sessions.is_disjoint(blocked);
        let mut outcomes = Vec::new();
        if !hold && !fields.is_empty() {
            execute(self.db, 57, &[b"BEGIN"])?;
            let mut high = 0;
            let mut order: Vec<_> = (0..fields.len()).collect();
            order.sort_by_key(|&i| {
                let c = fields[i].change;
                !(c.table == "archive_event_clocks"
                    || c.table == "sessions" && c.column == "archived_seq")
            });
            for i in order {
                let f = &fields[i];
                let outcome = f.apply(self.db, id, &origin, proofs.contains(&f.params[1][1..]))?;
                match outcome {
                    Hold => {
                        hold = true;
                        break;
                    }
                    Reject(_) => (),
                    _ => high = high.max(f.change.hlc),
                }
                outcomes.push((i, outcome));
            }
            if hold {
                execute(self.db, 57, &[b"ROLLBACK"])?;
                outcomes.clear()
            } else {
                execute(self.db, 57, &[b"RELEASE", &integer(high)])?;
            }
        }
        if hold {
            if sessions.is_empty() {
                return Err("cannot defer without session".into());
            }
            blocked.extend(sessions.iter().cloned());
            if replay.is_some() {
                return Ok(());
            }
        }
        let mut visible = Vec::new();
        let mut invalid = HashSet::new();
        for (i, result) in outcomes {
            let f = &fields[i];
            match result {
                Changed => {
                    self.changed.insert(f.change.table.clone());
                    if matches!(f.change.table.as_str(), "sessions" | "conversation_events") {
                        self.chats.insert(String::from_utf8_lossy(&f.keys[0][1..]).into_owned());
                    }
                    visible.extend([
                        f.params[0].as_slice(),
                        &f.params[2],
                        if f.change.table == "conversation_events" {
                            &f.params[1]
                        } else {
                            NULL
                        },
                    ]);
                }
                Reject(reason) => {
                    invalid.insert(i);
                    rejects.push(text_param(reason));
                }
                _ => (),
            }
        }
        let relay = fields
            .iter()
            .enumerate()
            .filter(|(i, _)| !invalid.contains(i))
            .flat_map(|(_, f)| f.params.iter().map(Vec::as_slice));
        let batch = integer(id);
        let version = integer(seq);
        if let Some((row, _)) = replay {
            if !rejects.is_empty() {
                let count = integer(rejects.len() as i64);
                let mut args: Vec<&[u8]> = vec![b"", &batch, &origin, &version, &count];
                args.extend(rejects.iter().map(Vec::as_slice));
                args.extend(relay);
                execute(self.db, 42, &args)?;
            }
            let row = integer(row);
            let mut args: Vec<&[u8]> = vec![b"", &row];
            args.extend(visible);
            execute(self.db, 36, &args)?;
        } else {
            for reason in rejects {
                self.rejected.extend([version.to_vec(), reason]);
            }
            if id != 0 {
                let mut args: Vec<&[u8]> = vec![b"", &batch, &origin, &version];
                let (ids, body);
                if hold {
                    ids = text_param(&json!(sessions).to_string());
                    body = text_param(
                        &serde_json::to_string(
                            &fields.iter().map(|f| f.change).collect::<Vec<_>>(),
                        )
                        .map_err(|e| e.to_string())?,
                    );
                    args.extend([ids.as_slice(), body.as_slice()]);
                } else {
                    args.extend([NULL, NULL]);
                }
                args.extend(relay);
                execute(self.db, 43, &args)?;
            }
        }
        Ok(())
    }
    fn replay(&mut self) -> Result<(), String> {
        self.blocked.clear();
        let mut pending = Vec::new();
        scan_bound_rows(self.db, 41, b"", &[], 6, FRAME, |row| {
            let id = take_integer(row)?;
            let origin = B64.encode(take_cell::<16>(row, 4)?);
            let seq = take_integer(row)?;
            db_string(row)?;
            let changes = db_string(row)?;
            pending.push((id, origin, seq, changes, take_integer(row)?));
            Ok(true)
        })?;
        for (id, origin, seq, body, batch) in pending {
            let rows: Vec<Change> =
                serde_json::from_str(&body).map_err(|_| "invalid deferred changes")?;
            self.batch(&origin, seq, &rows, Some((id, batch)))?;
        }
        Ok(())
    }
}
pub(super) fn page(
    db: &mut Handle,
    source: &str,
    next: i64,
    changes: &[Change],
) -> Result<(HashSet<String>, usize), String> {
    let raw = decode(source)?;
    if raw.len() != 16 || source == site(db)? || next < 0 {
        return Err("invalid peer cursor".into());
    }
    let origin = blob(&raw);
    if changes.is_empty() {
        let mut missing = false;
        bound_rows(db, 58, b"", &[&origin, &integer(next)], 1, |row| {
            missing = take_integer(row)? != 0;
            Ok(())
        })?;
        if !missing {
            return Ok(Default::default());
        }
    }
    let tables = schema(db)?;
    let result = (|| {
        execute(db, 45, &[b"BEGIN"])?;
        let mut page = Page {
            tables,
            db,
            blocked: HashMap::new(),
            rejected: Vec::new(),
            changed: HashSet::new(),
            chats: HashSet::new(),
        };
        page.replay()?;
        let mut prior = 0;
        for rows in changes.chunk_by(|a, b| a.batch == b.batch) {
            let seq = rows[0].batch;
            if seq <= prior || seq > next {
                return Err("unordered log batches".into());
            }
            prior = seq;
            page.batch(source, seq, rows, None)?;
        }
        if page.blocked.values().any(|ids| !ids.is_empty()) {
            page.replay()?
        }
        for id in &page.chats {
            execute(page.db, DB_EXEC, &[DERIVE_COUNTERS, &text_param(id)])?;
        }
        let cursor = integer(next);
        let log = integer(1);
        let mut args: Vec<&[u8]> = vec![b"", &log, &origin, &cursor];
        args.extend(page.rejected.iter().map(Vec::as_slice));
        execute(page.db, 44, &args)?;
        execute(page.db, 45, &[b"COMMIT"])?;
        Ok((page.changed, page.rejected.len() / 2))
    })();
    if result.is_err() {
        execute(db, 45, &[b"ROLLBACK"])?;
    }
    result
}
