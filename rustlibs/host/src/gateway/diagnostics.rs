use super::*;
use crate::state::obs::{self, runtime::Runtime, Event};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    cell::RefCell,
    collections::BTreeMap,
    rc::Rc,
    time::{Duration, Instant},
};

#[derive(Default, Serialize)]
struct Profile {
    requests: u64,
    errors: u64,
    total_us: i64,
    max_us: i64,
}
use std::sync::Mutex;

pub(super) struct Hook {
    pub(super) logs: Arc<Runtime>,
    metrics: Arc<Mutex<BTreeMap<String, Profile>>>,
    pub(super) current: RefCell<Arc<Mutex<Event>>>,
}

pub(super) struct Logs {
    pub hook: Rc<Hook>,
    limits: BTreeMap<[u8; 33], (Instant, usize)>,
    timings: BTreeMap<String, f64>,
}
impl Logs {
    pub(super) fn open(home: &std::path::Path) -> Result<Self, String> {
        Ok(Self {
            hook: Rc::new(Hook {
                logs: Arc::new(Runtime::start(home)?),
                metrics: Default::default(),
                current: Default::default(),
            }),
            limits: Default::default(),
            timings: Default::default(),
        })
    }
}
impl Hook {
    fn fail(&self, message: &str) {
        self.current.borrow().lock().unwrap().fail(message)
    }

    pub(super) fn fail_msg(&self, message: &str) {
        self.fail(message);
    }

    pub(super) fn logs(&self) -> Arc<Runtime> {
        self.logs.clone()
    }
}
pub(super) struct Step {
    logs: Arc<Runtime>,
    name: &'static str,
    started: Instant,
}

impl Step {
    pub(super) fn new(hook: &Hook, name: &'static str) -> Self {
        Self { logs: hook.logs(), name, started: Instant::now() }
    }
}

fn slow_step(node: &str, name: &str, elapsed: Duration) -> Option<Event> {
    if elapsed <= Duration::from_millis(500) {
        return None;
    }
    let name = if name.is_empty() { "unmatched" } else { name };
    let mut event = Event::new(node, "gateway", "gateway.thread", name, "");
    event.duration_us = elapsed.as_micros() as i64;
    event.attrs["route"] = json!(name);
    event.fail(&format!("Gateway thread step exceeded 500 ms: {name}"));
    Some(event)
}

impl Drop for Step {
    fn drop(&mut self) {
        if let Some(event) = slow_step(&self.logs.node, self.name, self.started.elapsed()) {
            self.logs.record(event);
        }
    }
}

impl http::Diagnostics for Rc<Hook> {
    fn start(
        &self,
        request: &tiny_http::Request,
        method: &str,
        pattern: &'static str,
    ) -> http::Observation {
        let parent = request
            .headers()
            .iter()
            .find(|h| h.field.equiv("traceparent"))
            .map_or("", |h| h.value.as_str());
        let name = if pattern.is_empty() {
            "unmatched"
        } else {
            pattern
        };
        let mut event = Event::new(&self.logs.node, "gateway", "http", name, parent);
        let headers =
            vec![Header::from_bytes("X-Agentpack-Trace", event.trace_id.as_bytes()).unwrap()];
        if pattern == "GET /healthz" {
            return http::Observation {
                headers,
                finish: Box::new(|_, _, _| {}),
            };
        }
        event.attrs["method"] = json!(method);
        let (path, query) = request.url().split_once('?').unwrap_or((request.url(), ""));
        if let Some((_, node)) =
            url::form_urlencoded::parse(query.as_bytes()).find(|(k, _)| k == "node")
        {
            event.attrs["node"] = json!(node);
        }
        if pattern.contains("/sessions/{id}") {
            if let Some(id) = path
                .strip_prefix("/api/sessions/")
                .and_then(|s| s.split('/').next())
            {
                if id.len() <= 128
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                {
                    event.session_id = id.into()
                }
            }
        }
        // Synchronous handlers can annotate this request while workers keep their own event.
        let pending = Arc::new(Mutex::new(event));
        self.current.replace(pending.clone());
        let logs = self.logs.clone();
        let metrics = self.metrics.clone();
        let finish: http::Finish = Box::new(move |status, duration, bytes| {
            let mut e = std::mem::take(&mut *pending.lock().unwrap());
            e.ts = std::time::SystemTime::now().into();
            e.duration_us = duration.as_micros() as i64;
            e.status = status.into();
            e.attrs["response_bytes"] = json!(bytes);
            if status >= 500 && e.level != "error" {
                e.fail(&format!("HTTP {status}"))
            }
            {
                let mut metrics = metrics.lock().unwrap();
                let profile = metrics.entry(e.name.clone()).or_default();
                profile.requests += 1;
                profile.total_us += e.duration_us;
                profile.max_us = profile.max_us.max(e.duration_us);
                profile.errors += u64::from(e.level == "error");
            }
            logs.record(e);
        });
        http::Observation { headers, finish }
    }
}
fn reply(value: &impl Serialize) -> Result<Reply, Failure> {
    let mut body = serde_json::to_string(value).map_err(|_| UNAVAILABLE)?;
    body.push('\n');
    Ok(json_response(body))
}
fn empty() -> Reply {
    Response::from_data(Vec::new()).with_status_code(204)
}
fn read<T: serde::de::DeserializeOwned>(request: &mut Request, limit: u64) -> Result<T, Failure> {
    let mut bytes = Vec::new();
    request
        .as_reader()
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| (400, "invalid request"))?;
    if bytes.len() as u64 > limit {
        return Err((413, "invalid request"));
    }
    serde_json::from_slice(&bytes).map_err(|_| (400, "invalid request"))
}
fn result<T: Serialize>(hook: &Hook, value: Result<T, String>) -> Result<Reply, Failure> {
    issue_result(|message| hook.fail(message), value)
}

fn issue_result<T: Serialize>(fail: impl FnOnce(&str), value: Result<T, String>) -> Result<Reply, Failure> {
    match value {
        Ok(v) => reply(&v),
        Err(msg) => {
            fail(&msg);
            let status = if msg == "diagnostic issue not found" {
                404
            } else {
                400
            };
            Ok(error(status, &msg))
        }
    }
}
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Resolution {
    version: String,
    note: String,
}
pub(super) fn read_issues(g: &mut Gateway, request: Request, call: &Call) {
    let fp = match call.params.get("fingerprint").map(|_| call.param("fingerprint")).transpose() {
        Ok(fp) => fp,
        Err(failure) => return call.finish(request, Err(failure)),
    };
    let status = call.arg("status").unwrap_or("open").to_owned();
    call.background(g, request, move |home, event| {
        let fail = |message: &str| event.lock().unwrap().fail(message);
        match fp {
            Some(fp) => issue_result(fail, obs::issues::get(home, &fp)),
            None => issue_result(fail, obs::issues::list(home, &status, "")),
        }
    });
}

pub(super) fn issues(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let home = g.archive.home;
    let fp = call.param("fingerprint")?;
    let action = call.route.pattern.rsplit('/').next().unwrap();
    let input = if action == "resolve" {
        read(request, BODY_LIMIT)?
    } else {
        Resolution::default()
    };
    let actor = account(g.db, call)?;
    result(
        &g.logs.hook,
        obs::issues::update(
            home,
            g.db,
            &fp,
            action,
            &input.version,
            &input.note,
            &actor.email,
        ),
    )
}
pub(super) fn traces(g: &mut Gateway, _: &mut Request, call: &Call) -> Result<Reply, Failure> {
    let peers =
        obs::runtime::targets(g.db, call.arg("all_nodes") == Some("1")).map_err(|_| UNAVAILABLE)?;
    let id = call.param("trace")?;
    let page = |cursor: &str| {
        let page = obs::trace::page(g.archive.home, &id, cursor, &peers)?;
        if !page.unavailable_nodes.is_empty() {
            g.logs.hook.fail("trace peer unreachable")
        }
        Ok::<_, String>(page)
    };
    if call.arg("page") == Some("1") {
        return result(&g.logs.hook, page(call.arg("after").unwrap_or_default()));
    }
    let mut cursor = String::new();
    let mut events = vec![];
    loop {
        match page(&cursor) {
            Err(e) => return result::<Value>(&g.logs.hook, Err(e)),
            Ok(p) => {
                events.extend(p.events);
                cursor = p.next_cursor;
                if cursor.is_empty() {
                    return reply(&events);
                }
            }
        }
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Upload {
    events: Vec<Event>,
}
pub(super) fn peer(g: &mut Gateway, request: &mut Request, call: &Call) -> Result<Reply, Failure> {
    let denied = (403, "diagnostics require explicit mesh enrollment");
    if !matches!(
        call.caller,
        Caller::Peer {
            forwarded: false,
            ..
        }
    ) {
        return Err((403, "replication requires enrollment on both machines"));
    }
    let peer = call.peer.as_ref().ok_or(denied)?;
    if !mesh::enrolled(g.db, &peer.node)? {
        return Err(denied);
    }
    if request.method() == &Method::Get {
        return result(
            &g.logs.hook,
            obs::trace::page(
                g.archive.home,
                &call.param("trace")?,
                call.arg("after").unwrap_or_default(),
                &BTreeMap::new(),
            ),
        );
    }
    if obs::runtime::main_node(g.db).map_err(|_| UNAVAILABLE)? != mesh::node_id(g.db)? {
        return Err((503, "main diagnostics unavailable"));
    }
    let upload: Upload = read(request, BODY_LIMIT)?;
    if !(1..=16).contains(&upload.events.len()) {
        return Err((400, "invalid diagnostic batch size"));
    }
    if upload
        .events
        .iter()
        .any(|e| !e.error_trace || e.node_id.is_empty() || !e.valid())
    {
        return Err((400, "invalid diagnostic event"));
    }
    g.logs.hook.logs.import(upload.events).map_err(|e| {
        g.logs.hook.fail(&e);
        UNAVAILABLE
    })?;
    Ok(empty())
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct BrowserError {
    name: String,
    ui_build_id: String,
    message: String,
    stack: String,
    traceparent: String,
    route: String,
    search: Option<BTreeMap<String, Value>>,
    viewport: Option<Vec<i64>>,
    breadcrumbs: Option<Vec<serde_json::Map<String, Value>>>,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct BrowserUse {
    id: String,
    route: String,
    device: String,
    n: i64,
}
#[derive(Deserialize)]
struct Batch {
    events: Option<Vec<BrowserError>>,
    uses: Option<Vec<BrowserUse>>,
}
impl BrowserUse {
    fn validate(&self) -> Result<(), Failure> {
        if self.id.len() > 64
            || !self
                .id
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
            || !self
                .id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-'))
        {
            return Err((400, "invalid use id"));
        }
        if self.route.len() > 128
            || !self.route.starts_with('/')
            || !self
                .route
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._$/-".contains(&b))
        {
            return Err((400, "invalid use route"));
        }
        if !matches!(self.device.as_str(), "desktop" | "phone") {
            return Err((400, "invalid use device"));
        }
        if !(1..=10000).contains(&self.n) {
            return Err((400, "invalid use count"));
        }
        Ok(())
    }
}
fn today() -> chrono::NaiveDate {
    chrono::DateTime::<chrono::Utc>::from(std::time::SystemTime::now()).date_naive()
}
pub(super) fn telemetry(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let hash = call.hash.ok_or(LOGIN)?;
    let actor = account(g.db, call)?;
    let batch: Batch =
        read(request, 64 << 10).map_err(|(code, _)| (code, "invalid telemetry batch"))?;
    let uses = batch.uses.unwrap_or_default();
    let events = batch.events.unwrap_or_default();
    if events.len() > 60 || uses.len() > 200 || (uses.is_empty() && events.is_empty()) {
        return Err((400, "invalid telemetry event count"));
    }
    for row in &uses {
        row.validate()?
    }
    let d = &mut g.logs;
    d.limits
        .retain(|_, (start, _)| start.elapsed() < Duration::from_secs(60));
    let (_, count) = d.limits.entry(hash).or_insert((Instant::now(), 0));
    let cost = events.len().max(1);
    if *count + cost > 60 {
        return Err((429, "telemetry limit reached"));
    }
    *count += cost;
    let browser = unique_header(request, "User-Agent")
        .ok()
        .flatten()
        .unwrap_or_default();
    for input in events {
        let mut e = Event::new(
            &d.hook.logs.node,
            "ui",
            "ui.error",
            &input.name,
            &input.traceparent,
        );
        e.user = actor.email.clone();
        e.stack = input.stack;
        e.attrs["error_name"] = json!(input.name);
        e.attrs["ui_build_id"] = json!(input.ui_build_id);
        e.attrs["message"] = json!(input.message);
        e.attrs["route"] = json!(input.route);
        e.attrs["search"] = json!(input.search.unwrap_or_default());
        e.attrs["browser"] = json!(browser);
        if let Some([width, height]) = input.viewport.as_deref() {
            e.attrs["viewport"] = json!({"width":width,"height":height})
        }
        let crumbs = input.breadcrumbs.unwrap_or_default();
        let mut safe = vec![];
        for crumb in crumbs.iter().skip(crumbs.len().saturating_sub(30)) {
            safe.push(json!({"kind":crumb.get("kind"),"name":crumb.get("name"),"trace_id":crumb.get("trace_id"),"status":crumb.get("status")}));
        }
        e.attrs["breadcrumbs"] = Value::Array(safe);
        e.fail(&input.message);
        d.hook.logs.record(e);
    }
    if !uses.is_empty() {
        let day = text_param(&today().to_string());
        transaction(g.db, true, |db| {
            for row in uses {
                let sql = b"INSERT INTO ui_usage(day,id,route,device,n) VALUES (?,?,?,?,?) ON CONFLICT(day,id,route,
                    device) DO UPDATE SET n=n+excluded.n";
                bound_rows(
                    db,
                    DB_PREPARE,
                    sql,
                    &[
                        &day,
                        &text_param(&row.id),
                        &text_param(&row.route),
                        &text_param(&row.device),
                        &integer(row.n),
                    ],
                    0,
                    |_| Ok(()),
                )
                .map_err(|e| {
                    g.logs.hook.fail(&e);
                    (503, "could not store interface use")
                })?;
            }
            Ok(())
        })?;
    }
    Ok(empty())
}
pub(super) fn usage(g: &mut Gateway, _: &mut Request, call: &Call) -> Result<Reply, Failure> {
    call.hash.ok_or(LOGIN)?;
    let days = call
        .arg("days")
        .filter(|s| !s.is_empty())
        .unwrap_or("30")
        .parse::<i64>()
        .ok()
        .filter(|n| (1..=180).contains(n))
        .ok_or((400, "days must be between 1 and 180"))?;
    let since = text_param(&(today() - chrono::Duration::days(days - 1)).to_string());
    let mut rows = vec![];
    let mut viewed = vec![];
    let failure = |s: String| {
        g.logs.hook.fail(&s);
        (503, "could not read interface use")
    };
    bound_rows(
        g.db,
        DB_PREPARE,
        b"SELECT id,sum(n),count(distinct day) FROM ui_usage WHERE day>=? AND id NOT LIKE 'view.%'
            AND id NOT LIKE 'untagged.%' GROUP BY id ORDER BY sum(n) DESC,id",
        &[&since],
        3,
        |row| {
            let id = db_string(row)?;
            let uses = take_integer(row)?;
            let days = take_integer(row)?;
            rows.push(json!({"id":id,"uses":uses,"days":days}));
            Ok(())
        },
    )
    .map_err(failure)?;
    bound_rows(
        g.db,
        DB_PREPARE,
        b"SELECT DISTINCT id FROM ui_usage WHERE day>=? AND id LIKE 'view.%' ORDER BY id",
        &[&since],
        1,
        |row| {
            viewed.push(db_string(row)?);
            Ok(())
        },
    )
    .map_err(failure)?;
    reply(&json!({"days":days,"rows":rows,"viewed":viewed}))
}
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Timing {
    name: String,
    duration_ms: f64,
}
pub(super) fn timings(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let local = request
        .remote_addr()
        .is_some_and(|addr| addr.ip().is_loopback())
        && !lifecycle::forwarded(request);
    if request.method() != &Method::Post {
        if !local || call.caller != Caller::Cli {
            return Err((403, "local access only"));
        }
        return reply(&g.logs.timings);
    }
    if !local || call.hash.is_none() {
        return Err((403, "local browser session required"));
    }
    let timing: Timing = read(request, 256).map_err(|_| (400, "invalid request"))?;
    if !matches!(
        timing.name.as_str(),
        "chat-first-frame" | "prompt-confirmed"
    ) || !(0.0..=120000.0).contains(&timing.duration_ms)
    {
        return Err((400, "invalid chat timing"));
    }
    g.logs.timings.insert(timing.name, timing.duration_ms);
    Ok(empty())
}
pub(super) fn profile(g: &mut Gateway, _: &mut Request, _: &Call) -> Result<Reply, Failure> {
    reply(&json!({"runtime":"rust","routes":*g.logs.hook.metrics.lock().unwrap()}))
}

#[cfg(test)]
mod slow_step_tests {
    use super::*;

    #[test]
    fn slow_step_records_only_the_route_and_elapsed_time() {
        let route = "GET /api/library/packages";
        assert!(slow_step("node", route, Duration::from_millis(500)).is_none());
        let event = slow_step("node", route, Duration::from_millis(501)).unwrap();
        assert_eq!((event.name.as_str(), event.level.as_str(), event.duration_us), (route, "error", 501_000));
        assert_eq!(event.attrs["route"], route);
        assert!(event.session_id.is_empty() && event.user.is_empty());
    }
}
