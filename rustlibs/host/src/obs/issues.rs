use super::*;

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Occurrence {
    count: i64,
    first_seen: i64,
    last_seen: i64,
    trace: String,
}
#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct Counter {
    fingerprint: String,
    node: String,
    kind: String,
    title: String,
    first_seen: i64,
    hours: BTreeMap<i64, i64>,
    versions: BTreeMap<String, Occurrence>,
}
fn key(node: &str, fp: &str) -> String {
    format!("issue:{}", digest(&format!("{node}\0{fp}")))
}
fn regressed(version: &str, fix: &str) -> bool {
    fn parse(s: &str) -> Option<semver::Version> {
        let s = s.trim_start_matches('v');
        let (core, suffix) = s.split_at(s.find(['-', '+']).unwrap_or(s.len()));
        let pad = match core.matches('.').count() {
            0 => ".0.0",
            1 => ".0",
            _ => "",
        };
        semver::Version::parse(&format!("{core}{pad}{suffix}")).ok()
    }
    match (parse(version), parse(fix)) {
        (Some(v), Some(f)) => !v.cmp_precedence(&f).is_lt(),
        _ => true,
    }
}
pub(super) fn account(db: &mut Handle, e: &Event) -> Result<bool, String> {
    if scalar(
        db,
        "SELECT 'duplicate' FROM events WHERE trace_id=unhex(?) AND span_id=unhex(?) AND node_id=?",
        &[
            &text_param(&e.trace_id),
            &text_param(&e.span_id),
            &text_param(&e.node_id),
        ],
    )?
    .is_some()
    {
        return Ok(false);
    }
    let k = key(&e.node_id, &e.fingerprint);
    let p = text_param(&k);
    let at = e.ts.timestamp_millis();
    let mut counter = match scalar(db, "SELECT value FROM meta WHERE key=?", &[&p])? {
        Some(data) => serde_json::from_str::<Counter>(&data).map_err(err)?,
        None => {
            let sample = serde_json::to_string(&e.clone().sanitized(16384)).map_err(err)?;
            change(
                db,
                "INSERT OR IGNORE INTO meta(key,value) VALUES ('sample:'||?,?)",
                &[&p, &text_param(&sample)],
            )?;
            Counter {
                fingerprint: e.fingerprint.clone(),
                node: e.node_id.clone(),
                kind: e.kind.clone(),
                title: e.title(),
                first_seen: at,
                ..Default::default()
            }
        }
    };
    if counter.node != e.node_id || counter.fingerprint != e.fingerprint {
        return Err("invalid diagnostic issue counter".into());
    }
    counter.first_seen = counter.first_seen.min(at);
    let n = counter.hours.entry(e.ts.timestamp() / 3600).or_default();
    *n += 1;
    let keep = *n <= 20 || (*n - 20) % 50 == 0;
    let version = clean(e.attrs["version"].as_str().unwrap_or_default(), 256);
    let hit = counter.versions.entry(version).or_default();
    if hit.count == 0 || at < hit.first_seen {
        hit.first_seen = at
    }
    hit.count += 1;
    if at >= hit.last_seen {
        hit.last_seen = at;
        hit.trace = e.trace_id.clone()
    }
    change(
        db,
        "INSERT OR REPLACE INTO meta(key,value) VALUES (?,?)",
        &[
            &p,
            &text_param(&serde_json::to_string(&counter).map_err(err)?),
        ],
    )?;
    Ok(keep)
}
fn counters(db: &mut Handle, fp: &str) -> Result<Vec<(Counter, String)>, String> {
    if scalar(db, "SELECT name FROM sqlite_schema WHERE name='meta'", &[])?.is_none() {
        return Ok(vec![]);
    }
    let mut out = vec![];
    for (k, c, sample) in select::<(String, Counter, Option<String>)>(
        db,
        "SELECT json_array(m.key,json(m.value),s.value) FROM meta m LEFT JOIN meta s ON
            s.key='sample:'||m.key WHERE m.key LIKE 'issue:%' AND (?1='' OR json_extract(m.value,
            '$.Fingerprint')=?1)",
        &[&text_param(fp)],
    )? {
        if k != key(&c.node, &c.fingerprint) {
            return Err("invalid diagnostic issue counter".into());
        }
        out.push((c, sample.ok_or("missing diagnostic sample")?));
    }
    Ok(out)
}
pub(super) fn publish(state: &mut Handle, db: &mut Handle, day: &str) -> Result<(), String> {
    for (c, sample) in counters(db, "")? {
        atomic(state, |state| {
            let fp = text_param(&c.fingerprint);
            let node = text_param(&c.node);
            let d = text_param(day);
            let sql =
                "INSERT INTO issues(fingerprint,kind,title,first_seen,sample) VALUES (?,?,?,?,?) ON
                CONFLICT(fingerprint) DO UPDATE SET first_seen=excluded.first_seen WHERE
                excluded.first_seen<issues.first_seen";
            change(
                state,
                sql,
                &[
                    &fp,
                    &text_param(&c.kind),
                    &text_param(&c.title),
                    &integer(c.first_seen),
                    &text_param(&sample),
                ],
            )?;
            let sql = "SELECT json_array(resolved_version,resolved_at) FROM issues WHERE fingerprint=? AND status='resolved'";
            let resolved = select::<(String, i64)>(state, sql, &[&fp])?.pop();
            for (version, hit) in c.versions {
                let v = text_param(&version);
                let sql = "SELECT CAST(count AS TEXT) FROM issue_log_cursors WHERE day=? AND fingerprint=? AND
                    node_id=? AND version=?";
                let done = scalar(state, sql, &[&d, &fp, &node, &v])?
                    .unwrap_or_else(|| "0".into())
                    .parse::<i64>()
                    .map_err(err)?;
                if done >= hit.count {
                    continue;
                }
                let sql = "INSERT INTO issue_counts(fingerprint,node_id,count,first_seen,last_seen,last_version,
                    last_trace) VALUES (?1,CASE WHEN EXISTS(SELECT 1 FROM local_node_aliases WHERE node_id=?2)
                    THEN (SELECT node_id FROM local_node WHERE id=1) ELSE ?2 END,?3,?4,?5,?6,unhex(?7)) ON
                    CONFLICT(fingerprint,node_id) DO UPDATE SET count=count+excluded.count,
                    first_seen=min(first_seen,excluded.first_seen),last_seen=max(last_seen,excluded.last_seen),
                    last_version=CASE WHEN excluded.last_seen>=last_seen THEN excluded.last_version ELSE
                    last_version END,last_trace=CASE WHEN excluded.last_seen>=last_seen THEN
                    excluded.last_trace ELSE last_trace END";
                change(
                    state,
                    sql,
                    &[
                        &fp,
                        &node,
                        &integer(hit.count - done),
                        &integer(hit.first_seen),
                        &integer(hit.last_seen),
                        &v,
                        &text_param(&hit.trace),
                    ],
                )?;
                let sql = "INSERT OR REPLACE INTO issue_log_cursors(day,fingerprint,node_id,version,count) VALUES (?,?,?,?,?)";
                change(state, sql, &[&d, &fp, &node, &v, &integer(hit.count)])?;
                if resolved
                    .as_ref()
                    .is_some_and(|(fix, at)| hit.last_seen > *at && regressed(&version, fix))
                {
                    change(
                        state,
                        "UPDATE issues SET status='open',regressed=1 WHERE fingerprint=?",
                        &[&fp],
                    )?;
                }
            }
            Ok(())
        })?;
    }
    Ok(())
}

#[derive(Serialize)]
pub(crate) struct Count {
    pub node_id: String,
    pub count: i64,
    #[serde(serialize_with = "timestamp")]
    pub first_seen: DateTime<Utc>,
    #[serde(serialize_with = "timestamp")]
    pub last_seen: DateTime<Utc>,
    pub last_version: String,
    pub last_trace: String,
}
#[derive(Serialize)]
pub(crate) struct Issue {
    pub fingerprint: String,
    pub kind: String,
    pub title: String,
    pub status: String,
    pub regressed: bool,
    #[serde(serialize_with = "timestamp")]
    pub first_seen: DateTime<Utc>,
    #[serde(serialize_with = "timestamp")]
    pub last_seen: DateTime<Utc>,
    pub count: i64,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "optional_time"
    )]
    pub resolved_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub resolved_by: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub resolved_version: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub note: String,
    pub counts: Vec<Count>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample: Option<Event>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub recent_traces: Vec<String>,
}
fn optional_time<S: serde::Serializer>(t: &Option<DateTime<Utc>>, s: S) -> Result<S::Ok, S::Error> {
    match t {
        Some(time) => timestamp(time, s),
        None => s.serialize_none(),
    }
}
fn millis(at: i64) -> Result<DateTime<Utc>, String> {
    DateTime::from_timestamp_millis(at).ok_or_else(|| "invalid issue time".into())
}
impl Issue {
    fn new(fp: &str, kind: &str, title: &str, at: DateTime<Utc>) -> Self {
        Self {
            fingerprint: fp.into(),
            kind: kind.into(),
            title: title.into(),
            status: "open".into(),
            regressed: false,
            first_seen: at,
            last_seen: DateTime::default(),
            count: 0,
            resolved_at: None,
            resolved_by: String::new(),
            resolved_version: String::new(),
            note: String::new(),
            counts: vec![],
            sample: None,
            recent_traces: vec![],
        }
    }
    fn add(&mut self, hit: Count, pending: bool) {
        self.count += hit.count;
        self.last_seen = self.last_seen.max(hit.last_seen);
        self.first_seen = self.first_seen.min(hit.first_seen);
        if pending
            && self.status == "resolved"
            && Some(hit.last_seen) > self.resolved_at
            && regressed(&hit.last_version, &self.resolved_version)
        {
            self.status = "open".into();
            self.regressed = true;
        }
        if let Some(c) = self.counts.iter_mut().find(|c| c.node_id == hit.node_id) {
            c.count += hit.count;
            c.first_seen = c.first_seen.min(hit.first_seen);
            if c.last_seen <= hit.last_seen {
                c.last_seen = hit.last_seen;
                c.last_trace = hit.last_trace;
                c.last_version = hit.last_version
            }
        } else {
            self.counts.push(hit)
        }
    }
}
pub(crate) fn list(home: &Path, status: &str, fp: &str) -> Result<Vec<Issue>, String> {
    if !matches!(status, "" | "open" | "ignored" | "resolved") {
        return Err("status must be open, resolved or ignored".into());
    }
    let mut issues = BTreeMap::new();
    let mut published = BTreeMap::new();
    let mut covered = BTreeSet::new();
    let mut canonical = BTreeSet::new();
    if let Some(mut db) = reader(&home.join("state.db"))? {
        execute(&mut db, DB_EXEC, &[b"BEGIN"])?;
        let p = text_param(fp);
        for (id, kind, title, first, state, reg, resolved, who, fix, note, sample) in select::<(
            String,
            String,
            String,
            i64,
            String,
            i64,
            i64,
            String,
            String,
            String,
            String,
        )>(
            &mut db,
            "SELECT json_array(fingerprint,kind,title,first_seen,status,regressed,resolved_at,
            resolved_by,resolved_version,note,CASE WHEN ?1='' THEN '' ELSE sample END) FROM issues
            WHERE ?1='' OR fingerprint=?1",
            &[&p],
        )? {
            let mut issue = Issue::new(&id, &kind, &title, millis(first)?);
            issue.status = state;
            issue.regressed = reg != 0;
            issue.resolved_by = who;
            issue.resolved_version = fix;
            issue.note = note;
            if resolved != 0 {
                issue.resolved_at = Some(millis(resolved)?)
            }
            if !sample.is_empty() {
                issue.sample = Some(
                    serde_json::from_str::<Event>(&sample)
                        .map_err(err)?
                        .sanitized(32768),
                )
            }
            issues.insert(id, issue);
        }
        for (id, node_id, count, first, last, last_version, last_trace) in
            select::<(String, String, i64, i64, i64, String, String)>(
                &mut db,
                "SELECT json_array(fingerprint,node_id,count,first_seen,last_seen,last_version,
            lower(hex(last_trace))) FROM issue_counts WHERE ?1='' OR fingerprint=?1",
                &[&p],
            )?
        {
            if let Some(issue) = issues.get_mut(&id) {
                canonical.insert(key(&node_id, &id));
                issue.add(
                    Count {
                        node_id,
                        count,
                        first_seen: millis(first)?,
                        last_seen: millis(last)?,
                        last_version,
                        last_trace,
                    },
                    false,
                )
            }
        }
        for (day, id, node, v, n) in select::<(String, String, String, String, i64)>(
            &mut db,
            "SELECT json_array(day,fingerprint,node_id,version,count) FROM issue_log_cursors WHERE
            ?1='' OR fingerprint=?1",
            &[&p],
        )? {
            published.insert((day, key(&node, &id), v), n);
        }
    }
    for day in days(home)? {
        let Some(mut db) = reader(&day_path(home, &day))? else {
            continue;
        };
        for (c, sample) in counters(&mut db, fp)? {
            let k = key(&c.node, &c.fingerprint);
            covered.insert((day.clone(), k.clone()));
            let at = millis(c.first_seen)?;
            let issue = issues
                .entry(c.fingerprint.clone())
                .or_insert_with(|| Issue::new(&c.fingerprint, &c.kind, &c.title, at));
            issue.first_seen = issue.first_seen.min(at);
            for (v, hit) in c.versions {
                let count = hit.count
                    - published
                        .get(&(day.clone(), k.clone(), v.clone()))
                        .unwrap_or(&0);
                if count > 0 {
                    issue.add(
                        Count {
                            node_id: c.node.clone(),
                            count,
                            first_seen: millis(hit.first_seen)?,
                            last_seen: millis(hit.last_seen)?,
                            last_version: v,
                            last_trace: hit.trace,
                        },
                        true,
                    )
                }
            }
            if !fp.is_empty() && issue.sample.is_none() {
                issue.sample = Some(
                    serde_json::from_str::<Event>(&sample)
                        .map_err(err)?
                        .sanitized(32768),
                )
            }
        }
    }
    let filter = Filter {
        level: "error".into(),
        fingerprint: fp.into(),
        ..Default::default()
    };
    for (i, e) in filter.query(home)?.into_iter().enumerate() {
        let k = key(&e.node_id, &e.fingerprint);
        let issue = issues
            .entry(e.fingerprint.clone())
            .or_insert_with(|| Issue::new(&e.fingerprint, &e.kind, &e.title(), e.ts));
        if !fp.is_empty()
            && i < 100
            && issue.recent_traces.len() < 10
            && !issue.recent_traces.contains(&e.trace_id)
        {
            issue.recent_traces.push(e.trace_id.clone())
        }
        if e.source.is_none()
            && (canonical.contains(&k) || covered.contains(&(e.ts.date_naive().to_string(), k)))
        {
            continue;
        }
        issue.add(
            Count {
                node_id: e.node_id.clone(),
                count: 1,
                first_seen: e.ts,
                last_seen: e.ts,
                last_version: e.attrs["version"].as_str().unwrap_or_default().into(),
                last_trace: e.trace_id.clone(),
            },
            true,
        );
        if !fp.is_empty() && issue.sample.is_none() {
            issue.sample = Some(e)
        }
    }
    let mut out: Vec<_> = issues
        .into_values()
        .filter(|v| status.is_empty() || v.status == status)
        .collect();
    for issue in &mut out {
        issue.counts.sort_by(|a, b| a.node_id.cmp(&b.node_id));
        if !fp.is_empty() {
            for c in &issue.counts {
                if !c.last_trace.is_empty() && !issue.recent_traces.contains(&c.last_trace) {
                    issue.recent_traces.push(c.last_trace.clone())
                }
            }
        }
    }
    out.sort_by(|a, b| b.last_seen.cmp(&a.last_seen));
    Ok(out)
}
pub(crate) fn get(home: &Path, fp: &str) -> Result<Issue, String> {
    if !hex(fp, 64) {
        return Err("fingerprint must contain 64 hexadecimal characters".into());
    }
    list(home, "", &fp.to_ascii_lowercase())?
        .pop()
        .ok_or_else(|| "diagnostic issue not found".into())
}
pub(crate) fn update(
    home: &Path,
    db: &mut Handle,
    fp: &str,
    action: &str,
    version: &str,
    note: &str,
    user: &str,
) -> Result<Issue, String> {
    let status = match action {
        "resolve" if version.trim().is_empty() => {
            return Err("resolving an issue requires the fix version".into())
        }
        "resolve" => "resolved",
        "reopen" => "open",
        "ignore" => "ignored",
        _ => return Err("invalid issue status".into()),
    };
    let issue = get(home, fp)?;
    let id = text_param(&issue.fingerprint);
    atomic(db, |db| {
        let sample = issue
            .sample
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(err)?
            .unwrap_or_default();
        let sql = "INSERT OR IGNORE INTO issues(fingerprint,kind,title,first_seen,sample) VALUES (?,?,?,?,?)";
        change(
            db,
            sql,
            &[
                &id,
                &text_param(&issue.kind),
                &text_param(&issue.title),
                &integer(issue.first_seen.timestamp_millis()),
                &text_param(&sample),
            ],
        )?;
        if status == "resolved" {
            change(
                db,
                "UPDATE issues SET status='resolved',regressed=0,resolved_at=?,resolved_by=?,
            resolved_version=?,note=? WHERE fingerprint=?",
                &[
                    &integer(now_ms()?),
                    &text_param(&clean(user, 4096)),
                    &text_param(&clean(version, 4096)),
                    &text_param(&clean(note, 4096)),
                    &id,
                ],
            )
        } else {
            change(
                db,
                "UPDATE issues SET status=?,regressed=0 WHERE fingerprint=?",
                &[&text_param(status), &id],
            )
        }
    })?;
    get(home, fp)
}
