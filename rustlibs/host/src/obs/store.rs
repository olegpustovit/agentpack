use super::*;

pub(super) fn select<T: serde::de::DeserializeOwned>(
    db: &mut Handle,
    sql: &str,
    params: &[&[u8]],
) -> Result<Vec<T>, String> {
    let mut values = vec![];
    scan_bound_rows(db, DB_PREPARE, sql.as_bytes(), params, 1, 1 << 20, |row| {
        values.push(serde_json::from_str(&db_string(row)?).map_err(err)?);
        Ok(true)
    })?;
    Ok(values)
}
pub(super) fn scalar(
    db: &mut Handle,
    sql: &str,
    params: &[&[u8]],
) -> Result<Option<String>, String> {
    let mut value = None;
    scan_bound_rows(db, DB_PREPARE, sql.as_bytes(), params, 1, 1 << 20, |row| {
        value = Some(db_string(row)?);
        Ok(false)
    })?;
    Ok(value)
}
pub(super) fn change(db: &mut Handle, sql: &str, params: &[&[u8]]) -> Result<(), String> {
    bound_rows(db, DB_PREPARE, sql.as_bytes(), params, 0, |_| {
        Err("unexpected row".into())
    })
}
pub(super) fn atomic<T>(
    db: &mut Handle,
    action: impl FnOnce(&mut Handle) -> Result<T, String>,
) -> Result<T, String> {
    execute(db, DB_EXEC, &[b"BEGIN IMMEDIATE"])?;
    let result = action(db).and_then(|v| {
        execute(db, DB_EXEC, &[b"COMMIT"])?;
        Ok(v)
    });
    if result.is_err() {
        let _ = execute(db, DB_EXEC, &[b"ROLLBACK"]);
    }
    result
}
pub(super) fn entries(dir: &Path) -> Result<Vec<fs::DirEntry>, String> {
    match fs::read_dir(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(vec![]),
        result => result.map_err(err)?.collect::<io::Result<_>>().map_err(err),
    }
}
pub(super) fn days(home: &Path) -> Result<Vec<String>, String> {
    let mut days = vec![];
    for entry in entries(&home.join("logs"))? {
        let name = entry.file_name();
        if let Some(day) = name.to_str().and_then(|s| s.strip_suffix(".db")) {
            if day.len() == 10 && day.parse::<chrono::NaiveDate>().is_ok() {
                days.push(day.to_owned())
            }
        }
    }
    days.sort_unstable_by(|a, b| b.cmp(a));
    Ok(days)
}
pub(crate) fn private_dir(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)
            .map_err(err)?;
        bootstrap::ensure_private_home(path)
    }
    #[cfg(windows)]
    {
        crate::platform::private_directory(path)
    }
}
pub(super) fn reader(path: &Path) -> Result<Option<Handle>, String> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Ok(info) if info.is_file() => {
            #[cfg(windows)]
            if path.to_str().is_none() {
                return Err("state inspection requires a Unicode Windows path".into());
            }
            // A query or bundle can open many days on the same thread. Verify the pin once.
            thread_local! {
                static PIN: std::cell::OnceCell<libraries::VerifiedLibrary> = const {std::cell::OnceCell::new()};
            }
            PIN.with(|pin| {
                if pin.get().is_none() {
                    let library = libraries::load_pinned("db")?;
                    if library.info.caps & CAP_OPEN_MODES == 0 {
                        return Err("installed libap_db lacks read-only open mode".into());
                    }
                    let _ = pin.set(library);
                }
                open_plain_read_only(pin.get().unwrap(), path).map(Some)
            })
        }
        Ok(_) => Err(format!(
            "expected a regular database file: {}",
            path.display()
        )),
        Err(e) => Err(err(e)),
    }
}
pub(super) fn day_path(home: &Path, day: &str) -> PathBuf {
    home.join("logs").join(format!("{day}.db"))
}
const HAS_POSITION: &str = "SELECT name FROM pragma_table_info('events') WHERE name='error_trace'";
fn open_day(library: &libraries::VerifiedLibrary, path: &Path) -> Result<Handle, String> {
    if path.symlink_metadata().is_ok_and(|m| !m.is_file()) {
        return Err("log database must be a regular file".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(path)
            .map_err(err)?;
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(err)?;
    }
    #[cfg(windows)]
    crate::platform::private_file(path, true)?;
    let mut db = library.allocate()?;
    execute(
        &mut db,
        DB_OPEN,
        &[path.as_os_str().as_encoded_bytes(), &[2]],
    )?;
    execute(&mut db, DB_EXEC, &[include_bytes!("day.sql")])?;
    if scalar(&mut db, HAS_POSITION, &[])?.is_none() {
        execute(&mut db,DB_EXEC,&[b"BEGIN IMMEDIATE; ALTER TABLE events ADD COLUMN error_trace INTEGER NOT NULL DEFAULT 0;
 UPDATE events SET error_trace=id WHERE trace_id IN (SELECT trace_id FROM events WHERE level='error'); COMMIT;"])?;
    }
    execute(&mut db,DB_EXEC,&[b"CREATE INDEX IF NOT EXISTS events_error_trace ON events(error_trace) WHERE error_trace>0"])?;
    Ok(db)
}
#[derive(Default)]
pub(super) struct Filter {
    pub since: Option<DateTime<Utc>>,
    pub kind: String,
    pub level: String,
    pub node: String,
    pub session: String,
    pub trace: String,
    pub fingerprint: String,
    pub grep: String,
    pub limit: usize,
    pub after: Option<Position>,
    pub forward: Option<i64>,
}
impl Filter {
    fn fields<'a>(&'a self, e: &'a Event) -> [(&'static str, &'a str, &'a str); 5] {
        [
            ("kind", &self.kind, &e.kind),
            ("level", &self.level, &e.level),
            ("node_id", &self.node, &e.node_id),
            ("session_id", &self.session, &e.session_id),
            ("fingerprint", &self.fingerprint, &e.fingerprint),
        ]
    }
    fn matches(&self, e: &Event) -> bool {
        if self.since.is_some_and(|s| e.ts < s)
            || self.after.as_ref().is_some_and(|p| !p.before(e))
            || (!self.trace.is_empty() && self.trace != e.trace_id)
            || self
                .fields(e)
                .iter()
                .any(|(_, v, field)| !v.is_empty() && v != field)
        {
            return false;
        }
        self.grep.is_empty()
            || format!(
                "{} {} {} {} {} {} {}",
                e.name, e.kind, e.node_id, e.proc, e.session_id, e.attrs, e.stack
            )
            .to_lowercase()
            .contains(&self.grep.to_lowercase())
    }
    fn day(&self, db: &mut Handle) -> Result<Vec<Event>, String> {
        let flag = if scalar(db, HAS_POSITION, &[])?.is_some() {
            "e.error_trace"
        } else {
            "CASE WHEN EXISTS(SELECT 1 FROM events f WHERE f.trace_id=e.trace_id AND f.level='error') THEN e.id ELSE 0 END"
        };
        let mut sql = format!(
            "SELECT json_array(e.ts,e.duration_us,lower(hex(e.trace_id)),lower(hex(e.span_id)),
            e.node_id,e.proc,e.kind,e.name,e.level,e.status,coalesce(e.session_id,''),e.user,
            coalesce(e.fingerprint,''),coalesce(s.text,''),json(e.attrs),{flag}) FROM events e LEFT
            JOIN stacks s ON s.hash=e.stack WHERE 1=1"
        );
        let mut params = vec![];
        for (key, value, _) in self.fields(&Event::default()) {
            if !value.is_empty() {
                sql += &format!(" AND e.{key}=?");
                params.push(text_param(value))
            }
        }
        if let Some(t) = self.since {
            sql += " AND e.ts>=?";
            params.push(integer(t.timestamp_micros()).to_vec());
        }
        if !self.trace.is_empty() {
            sql += " AND e.trace_id=unhex(?)";
            params.push(text_param(&self.trace));
        }
        if let Some(p) = &self.after {
            sql += " AND (e.ts,e.node_id,e.span_id)>(?,?,unhex(?))";
            params.extend([
                integer(p.at).to_vec(),
                text_param(&p.node),
                text_param(&p.span),
            ]);
        }
        if !self.grep.is_empty() {
            sql+=" AND instr(lower(e.name||' '||e.kind||' '||e.node_id||' '||e.proc||'
            '||COALESCE(e.session_id,'')||' '||json(e.attrs)||' '||COALESCE(s.text,'')),lower(?))>0";
            params.push(text_param(&self.grep))
        }
        if let Some(cursor) = self.forward {
            sql += &format!(" AND ({flag})>? ORDER BY {flag},e.id");
            params.push(integer(cursor).to_vec());
        } else if self.trace.is_empty() {
            sql += " ORDER BY e.ts DESC,e.id DESC"
        } else {
            sql += " ORDER BY e.ts,e.node_id,e.span_id"
        }
        if self.limit > 0 {
            sql += &format!(" LIMIT {}", self.limit);
        }
        let refs: Vec<_> = params.iter().map(Vec::as_slice).collect();
        let mut events = vec![];
        for (
            at,
            duration_us,
            trace_id,
            span_id,
            node_id,
            proc,
            kind,
            name,
            level,
            status,
            session_id,
            user,
            fingerprint,
            stack,
            attrs,
            position,
        ) in select(db, &sql, &refs)?
        {
            events.push(
                Event {
                    ts: DateTime::from_timestamp_micros(at).ok_or("invalid event time")?,
                    duration_us,
                    trace_id,
                    span_id,
                    node_id,
                    proc,
                    kind,
                    name,
                    level,
                    status,
                    session_id,
                    user,
                    fingerprint,
                    stack,
                    attrs,
                    error_trace: position > 0,
                    position,
                    source: None,
                }
                .sanitized(32768),
            );
        }
        Ok(events)
    }
    pub fn query(&self, home: &Path) -> Result<Vec<Event>, String> {
        if !matches!(self.level.as_str(), "" | "info" | "error") {
            return Err("level must be info or error".into());
        }
        if !self.trace.is_empty() && !valid_id(&self.trace, 32) {
            return Err("trace ID must contain 32 hexadecimal characters".into());
        }
        let mut events = vec![];
        let mut processed = BTreeMap::new();
        for day in days(home)? {
            if self.since.is_some_and(|s| day < s.date_naive().to_string()) {
                continue;
            }
            let Some(mut db) = reader(&day_path(home, &day))? else {
                continue;
            };
            let sql = "SELECT 'ready' FROM sqlite_schema WHERE type='table' AND name IN ('events','stacks',
                'meta') GROUP BY type HAVING count(*)=3";
            if scalar(&mut db, sql, &[])?.is_none() {
                continue;
            }
            let sql = "SELECT json_array(substr(key,7),CAST(value AS INTEGER)) FROM meta WHERE key LIKE 'spool:%'";
            for (name, line) in select::<(String, i64)>(&mut db, sql, &[])? {
                processed.insert((day.clone(), name), line);
            }
            events.extend(self.day(&mut db)?);
        }
        for file in spool::files(home)? {
            spool::read(&file, |event| {
                let (name, line) = event.source.as_ref().unwrap();
                if *line
                    > *processed
                        .get(&(event.ts.date_naive().to_string(), name.clone()))
                        .unwrap_or(&0)
                    && self.matches(&event)
                {
                    events.push(event)
                }
                Ok(())
            })?;
        }
        merge(&mut events);
        if self.trace.is_empty() {
            events.reverse()
        }
        if self.limit > 0 {
            events.truncate(self.limit)
        }
        Ok(events)
    }
}
pub(super) fn merge(events: &mut Vec<Event>) {
    let mut seen = BTreeSet::new();
    events.retain(|e| seen.insert((e.node_id.clone(), e.trace_id.clone(), e.span_id.clone())));
    events.sort_by(|a, b| a.order().cmp(&b.order()));
}

pub(crate) struct Store {
    pub home: PathBuf,
    pub node: String,
    library: libraries::VerifiedLibrary,
    state: Handle,
    aliases: BTreeSet<String>,
}
impl Store {
    pub(crate) fn open(home: &Path) -> Result<Self, String> {
        private_dir(&home.join("logs"))?;
        let library = libraries::load_pinned("db")?;
        let mut state = bootstrap::open(home, &library)?;
        let node = scalar(&mut state, "SELECT node_id FROM local_node WHERE id=1", &[])?
            .ok_or("missing local node")?;
        let aliases = select(
            &mut state,
            "SELECT json_quote(node_id) FROM local_node_aliases",
            &[],
        )?
        .into_iter()
        .collect();
        Ok(Self {
            home: home.into(),
            library,
            state,
            node,
            aliases,
        })
    }
    pub(crate) fn recover(&mut self) -> Result<(), String> {
        let cutoff = (now() - chrono::Duration::days(5)).date_naive().to_string();
        for day in days(&self.home)? {
            let path = day_path(&self.home, &day);
            let mut db = open_day(&self.library, &path)?;
            issues::publish(&mut self.state, &mut db, &day)?;
            drop(db);
            if day < cutoff {
                for suffix in ["db", "db-wal", "db-shm"] {
                    if let Err(e) = fs::remove_file(path.with_extension(suffix)) {
                        if e.kind() != io::ErrorKind::NotFound {
                            return Err(err(e));
                        }
                    }
                }
            }
        }
        change(
            &mut self.state,
            "DELETE FROM issue_log_cursors WHERE day<?",
            &[&text_param(&cutoff)],
        )
    }
    pub(crate) fn import(&mut self, events: Vec<Event>) -> Result<(), String> {
        let cutoff = (now() - chrono::Duration::days(5)).date_naive();
        let mut groups = BTreeMap::<String, Vec<Event>>::new();
        for mut e in events {
            if e.ts.date_naive() < cutoff {
                continue;
            }
            if self.aliases.contains(&e.node_id) {
                e.node_id = self.node.clone()
            }
            groups
                .entry(e.ts.date_naive().to_string())
                .or_default()
                .push(e.sanitized(32768));
        }
        for (day, group) in groups {
            let path = day_path(&self.home, &day);
            let mut db = open_day(&self.library, &path)?;
            let mut used = fs::metadata(&path).map_err(err)?.len()
                + path
                    .with_extension("db-wal")
                    .metadata()
                    .map_or(0, |m| m.len());
            let mut dirty = false;
            atomic(&mut db, |db| {
                let mut dropped = 0;
                for e in &group {
                    if let Some((source, line)) = &e.source {
                        let key = text_param(&format!("spool:{source}"));
                        let sql = "INSERT INTO meta(key,value) VALUES (?,?) ON CONFLICT(key) DO UPDATE SET
                            value=excluded.value WHERE CAST(value AS INTEGER)<CAST(excluded.value AS INTEGER)
                            RETURNING key";
                        if scalar(db, sql, &[&key, &text_param(&line.to_string())])?.is_none() {
                            continue;
                        }
                    }
                    if e.level == "error" && e.node_id == self.node {
                        dirty = true;
                        if !issues::account(db, e)? {
                            continue;
                        }
                    }
                    let attrs = e.attrs.to_string();
                    let size = (16384 + 2 * attrs.len() + e.stack.len()) as u64;
                    if e.level != "error" && !e.error_trace && used + size > 256 << 20 {
                        dropped += 1;
                        continue;
                    }
                    used += size;
                    insert(db, e, &attrs)?;
                }
                if dropped != 0 {
                    let mut report =
                        Event::new(&self.node, "gateway", "obs.drop", "day size cap", "");
                    report.ts = group[0].ts;
                    report.attrs["dropped"] = json!(dropped);
                    report.attrs["reason"] = json!("day_size_cap");
                    insert(db, &report, &report.attrs.to_string())?;
                }
                let sql = "SELECT CAST(coalesce(max(error_trace),0) AS TEXT) FROM events WHERE error_trace>0";
                let pos = scalar(db, sql, &[])?.unwrap_or_default();
                for e in &group {
                    let sql = "UPDATE events SET error_trace=?1+id WHERE trace_id=unhex(?2) AND error_trace=0 AND (?3 OR
                        EXISTS(SELECT 1 FROM events WHERE trace_id=unhex(?2) AND error_trace>0))";
                    change(
                        db,
                        sql,
                        &[
                            &text_param(&pos),
                            &text_param(&e.trace_id),
                            &integer(i64::from(e.level == "error" || e.error_trace)),
                        ],
                    )?;
                }
                Ok(())
            })?;
            if dirty {
                issues::publish(&mut self.state, &mut db, &day)?
            }
        }
        Ok(())
    }
}
fn insert(db: &mut Handle, e: &Event, attrs: &str) -> Result<(), String> {
    let mut hash = String::new();
    if !e.stack.is_empty() {
        hash = digest(&e.stack);
        change(
            db,
            "INSERT OR IGNORE INTO stacks(hash,text) VALUES (unhex(?),?)",
            &[&text_param(&hash), &text_param(&e.stack)],
        )?;
    }
    let sql =
        "INSERT OR IGNORE INTO events(ts,duration_us,trace_id,span_id,node_id,proc,kind,name,level,
        status,session_id,user,fingerprint,stack,attrs) VALUES (?,?,unhex(?),unhex(?),?,?,?,?,?,?,
        nullif(?,''),?,nullif(?,''),unhex(nullif(?,'')),jsonb(?))";
    change(
        db,
        sql,
        &[
            &integer(e.ts.timestamp_micros()),
            &integer(e.duration_us),
            &text_param(&e.trace_id),
            &text_param(&e.span_id),
            &text_param(&e.node_id),
            &text_param(&e.proc),
            &text_param(&e.kind),
            &text_param(&e.name),
            &text_param(&e.level),
            &integer(e.status),
            &text_param(&e.session_id),
            &text_param(&e.user),
            &text_param(&e.fingerprint),
            &text_param(&hash),
            &text_param(attrs),
        ],
    )
}

impl Store {
    fn forward(&mut self, main: &str, address: std::net::SocketAddr) -> Result<(), String> {
        let client = trace::client(std::time::Duration::from_secs(30));
        let start = std::time::Instant::now();
        let key = text_param(&format!("forward:{main}"));
        for day in days(&self.home)? {
            let mut db = open_day(&self.library, &day_path(&self.home, &day))?;
            let mut cursor = scalar(&mut db, "SELECT value FROM meta WHERE key=?", &[&key])?
                .unwrap_or_else(|| "0".into())
                .parse()
                .map_err(err)?;
            loop {
                let events = Filter {
                    limit: 16,
                    forward: Some(cursor),
                    ..Default::default()
                }
                .day(&mut db)?;
                let Some(last) = events.last() else { break };
                if start.elapsed().as_secs() >= 30 {
                    return Err("main diagnostics deadline exceeded".into());
                }
                let body = serde_json::to_vec(&json!({"events":events})).map_err(err)?;
                let response = client
                    .post(format!("http://{address}/api/logs/ingest"))
                    .header("Content-Type", "application/json")
                    .header(
                        "traceparent",
                        format!("00-{}-{}-01", random_id::<16>(), random_id::<8>()),
                    )
                    .send(body.as_slice())
                    .map_err(|_| "main diagnostics unreachable")?;
                if response.status() != 204 {
                    return Err(format!(
                        "main diagnostics returned HTTP {}",
                        response.status()
                    ));
                }
                cursor = last.position;
                change(
                    &mut db,
                    "INSERT INTO meta(key,value) VALUES (?,?) ON CONFLICT(key) DO UPDATE SET
            value=excluded.value WHERE CAST(value AS INTEGER)<CAST(excluded.value AS INTEGER)",
                    &[&key, &text_param(&cursor.to_string())],
                )?;
            }
        }
        Ok(())
    }
    fn forward_main(&mut self) -> Result<(), String> {
        let main = runtime::main_node(&mut self.state)?;
        if main.is_empty() || main == self.node {
            return Ok(());
        }
        let target = runtime::targets(&mut self.state, false)?
            .remove(&main)
            .ok_or("main gateway is not an approved mesh peer")?
            .ok_or("main diagnostics unreachable")?;
        self.forward(&main, target)
    }
    pub(super) fn maintain(&mut self, hourly: bool) {
        let mut failures = vec![];
        if hourly {
            if let Err(e) = self.recover() {
                failures.push(("gateway.log_spool", e))
            }
            let cutoff = (now() - chrono::Duration::days(180))
                .date_naive()
                .to_string();
            if let Err(e) = change(
                &mut self.state,
                "DELETE FROM ui_usage WHERE day<?",
                &[&text_param(&cutoff)],
            ) {
                failures.push(("gateway.ui_usage", e))
            }
        }
        if let Err(e) = spool::ingest(self) {
            failures.push(("gateway.log_spool", e))
        }
        if let Err(e) = self.forward_main() {
            failures.push(("gateway.log_forwarding", e))
        }
        for (kind, message) in failures {
            let mut e = Event::new(&self.node, "gateway", kind, "maintenance", "");
            e.fail(&message);
            if let Err(error) = self.import(vec![e]) {
                eprintln!("diagnostic maintenance failed: {}", clean(&error, 256));
            }
        }
    }
}

// The Go harness serves LocalAPI status and a Main gateway on a test tailnet.
#[test]
#[ignore = "driven by TestRustLogsForwardGoParity"]
fn go_main() {
    let home = libraries::agentpack_home().unwrap();
    let mut store = Store::open(&home).unwrap();
    change(
        &mut store.state,
        "INSERT INTO mesh_settings(key,value) VALUES ('main_node','main')",
        &[],
    )
    .unwrap();
    assert!(store.forward_main().is_err());
    change(
        &mut store.state,
        "INSERT INTO registry_peers(node_id,mesh) VALUES ('main',1)",
        &[],
    )
    .unwrap();
    let mut first = Event::new(&store.node, "gateway", "http", "parent", "");
    first.trace_id = "a".repeat(32);
    let healthy = Event::new(&store.node, "gateway", "http", "healthy", "");
    store.import(vec![first.clone(), healthy]).unwrap();
    store.forward_main().unwrap();
    let mut child = Event::new(&store.node, "gateway", "worker", "failure", "");
    child.trace_id = first.trace_id.clone();
    child.fail("test failure");
    store.import(vec![child]).unwrap();
    assert!(store.forward_main().is_err());
    store.forward_main().unwrap();
    store.forward_main().unwrap();
    let peers = runtime::targets(&mut store.state, false).unwrap();
    let isolated = tempfile::tempdir().unwrap();
    let result = trace::page(isolated.path(), &first.trace_id, "", &peers).unwrap();
    assert!(result.unavailable_nodes.is_empty());
    assert_eq!(result.events.len(), 2);
    assert_eq!(result.events[0].span_id, first.span_id);
    change(
        &mut store.state,
        r#"INSERT INTO node_settings(node_id,key,value) SELECT node_id,'sharing','{"enabled":false}' FROM local_node"#,
        &[],
    ).unwrap();
    assert_eq!(
        runtime::targets(&mut store.state, true).unwrap()["main"],
        None
    );
}

#[cfg(all(test, unix))]
#[path = "../../tests/parity_replay/gateway_logs.rs"]
mod gateway_logs;
