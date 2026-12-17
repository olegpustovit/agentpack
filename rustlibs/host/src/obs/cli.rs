use super::*;
use std::{ffi::OsString, io::Write, time::Duration};

fn since(s: &str) -> Result<DateTime<Utc>, String> {
    if let Ok(t) = s.parse() {
        return Ok(t);
    }
    let invalid = "since must be a duration or RFC3339 timestamp";
    if s == "0" {
        return Err("since duration must be positive".into());
    }
    let mut rest = s.trim_start_matches(['+', '-']);
    let mut nanos = 0.;
    let part = regex_lite::Regex::new(r"^(\d+\.?\d*|\.\d+)(ns|us|µs|μs|ms|s|m|h)").unwrap();
    while !rest.is_empty() {
        let m = part.captures(rest).ok_or(invalid)?;
        nanos += m[1].parse::<f64>().map_err(|_| invalid)?
            * match &m[2] {
                "ns" => 1.,
                "ms" => 1e6,
                "s" => 1e9,
                "m" => 60e9,
                "h" => 3600e9,
                _ => 1e3,
            };
        rest = &rest[m[0].len()..];
    }
    if nanos >= i64::MAX as f64 {
        return Err(invalid.into());
    }
    if nanos < 1. || s.starts_with('-') {
        return Err("since duration must be positive".into());
    }
    Ok(now() - chrono::Duration::nanoseconds(nanos as i64))
}
fn local(home: &Path, path: &str) -> Result<Vec<u8>, String> {
    let dir = home.join("network");
    let stopped = "gateway is stopped";
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(dir.join("gateway.lock"))
        .map_err(|_| stopped)?;
    if !matches!(lock.try_lock(), Err(fs::TryLockError::WouldBlock)) {
        return Err(stopped.into());
    }
    let record = dir.join("node.json");
    if !record
        .symlink_metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= 4096)
    {
        return Err(stopped.into());
    }
    let node: Value = serde_json::from_slice(&fs::read(record).map_err(err)?).map_err(err)?;
    let address = node["address"]
        .as_str()
        .and_then(|a| a.parse::<std::net::SocketAddr>().ok())
        .filter(|a| a.ip().is_loopback() && a.port() != 0)
        .ok_or(stopped)?;
    let secret = node["secret"]
        .as_str()
        .filter(|s| hex(s, 64))
        .ok_or(stopped)?;
    let mut response = trace::client(Duration::from_secs(5))
        .get(format!("http://{address}{path}"))
        .header("Authorization", format!("Bearer {secret}"))
        .call()
        .map_err(|_| stopped)?;
    let body = response
        .body_mut()
        .with_config()
        .limit(1 << 20)
        .read_to_vec()
        .map_err(err)?;
    if response.status() != 200 {
        return Err(format!("node: {}", String::from_utf8_lossy(&body).trim()));
    }
    Ok(body)
}
fn trace_events(home: &Path, id: &str, all: bool) -> Result<Vec<Event>, String> {
    let id = id.to_ascii_lowercase();
    if id.is_empty() {
        return Err("trace ID is required".into());
    }
    let mut events = Filter {
        trace: id.clone(),
        ..Default::default()
    }
    .query(home)?;
    let mut after = String::new();
    let mut remote = vec![];
    loop {
        let Ok(data) = local(
            home,
            &format!(
                "/api/logs/traces/{id}?page=1&all_nodes={}&after={after}",
                u8::from(all)
            ),
        ) else {
            return Ok(events);
        };
        let page = trace::decode(&data, &id, &after)?;
        remote.extend(page.events);
        if page.next_cursor.is_empty() {
            break;
        }
        after = page.next_cursor;
    }
    events.extend(remote);
    merge(&mut events);
    Ok(events)
}
#[derive(Deserialize, Serialize)]
struct Usage {
    days: u32,
    rows: Vec<UsageRow>,
    viewed: BTreeSet<String>,
}
#[derive(Deserialize, Serialize)]
struct UsageRow {
    id: String,
    uses: u64,
    days: u32,
}
fn usage(home: &Path, days: u32, all: bool) -> Result<Usage, String> {
    let fetch = |node: &str| -> Result<Usage, String> {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query.append_pair("days", &days.to_string());
        if !node.is_empty() {
            query.append_pair("node", node);
        }
        serde_json::from_slice(&local(home, &format!("/api/ui-usage?{}", query.finish()))?)
            .map_err(|_| "invalid ui-usage response".into())
    };
    let mut report = fetch("")?;
    if all {
        if let Ok(bytes) = local(home, "/api/nodes") {
            for node in serde_json::from_slice::<Vec<Value>>(&bytes).unwrap_or_default() {
                if node["online"] != true {
                    continue;
                }
                let Some(id) = node["id"].as_str().filter(|s| !s.is_empty()) else {
                    continue;
                };
                let Ok(peer) = fetch(id) else { continue };
                report.viewed.extend(peer.viewed);
                for row in peer.rows {
                    if let Some(current) = report.rows.iter_mut().find(|r| r.id == row.id) {
                        current.days = current.days.max(row.days);
                        current.uses += row.uses
                    } else {
                        report.rows.push(row)
                    }
                }
            }
            report
                .rows
                .sort_by(|a, b| b.uses.cmp(&a.uses).then(a.id.cmp(&b.id)));
        }
    }
    Ok(report)
}
fn seconds(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}
fn pretty(out: &mut impl Write, value: &impl Serialize) -> Result<(), String> {
    serde_json::to_writer_pretty(&mut *out, value).map_err(err)?;
    writeln!(out).map_err(err)
}
fn print_issue(out: &mut impl Write, i: &issues::Issue) -> Result<(), String> {
    writeln!(
        out,
        "{}  {}  {:?}\nCount: {}  First: {}  Last: {}",
        i.fingerprint,
        i.status,
        i.title,
        i.count,
        seconds(i.first_seen),
        seconds(i.last_seen)
    )
    .map_err(err)?;
    for c in &i.counts {
        writeln!(
            out,
            "  Node {:?}: {}, version {:?}, last {}",
            c.node_id,
            c.count,
            c.last_version,
            seconds(c.last_seen)
        )
        .map_err(err)?;
    }
    if !i.resolved_version.is_empty() {
        writeln!(
            out,
            "Fix version: {:?}  By: {:?}  Note: {:?}",
            i.resolved_version, i.resolved_by, i.note
        )
        .map_err(err)?;
    }
    if let Some(e) = &i.sample {
        if let Some(build) = e.attrs["ui_build_id"].as_str().filter(|s| !s.is_empty()) {
            writeln!(
                out,
                "UI build: {build:?}\nAsset: {:?}",
                format!("assets/index-{build}.js")
            )
            .map_err(err)?;
            for asset in bundle::ASSET.find_iter(&e.stack) {
                writeln!(out, "Asset: {:?}", asset.as_str()).map_err(err)?;
            }
        }
        pretty(out, e)?;
    }
    if !i.recent_traces.is_empty() {
        writeln!(out, "Recent traces: {}", i.recent_traces.join(", ")).map_err(err)?;
    }
    Ok(())
}
pub(crate) fn run(args: &[OsString]) -> Result<(), String> {
    let mut out = io::stdout().lock();
    let mut args = args
        .iter()
        .map(|s| s.to_str().ok_or("invalid logs argument"));
    let mut json = false;
    let mut all = false;
    let mut action = "";
    let mut id = None;
    let mut flags = BTreeMap::new();
    let mut literal = false;
    while let Some(arg) = args.next() {
        let arg = arg?;
        if !literal && arg == "--" {
            literal = true;
            continue;
        }
        if literal || !arg.starts_with('-') {
            if action.is_empty() {
                action = arg
            } else if id.replace(arg).is_some() {
                return Err("unexpected logs argument".into());
            }
            continue;
        }
        let (flag, value) = arg
            .split_once('=')
            .map_or((arg, None), |(k, v)| (k, Some(v)));
        match flag {
            "--json" => json = value.unwrap_or("true").parse().map_err(err)?,
            "--all-nodes" if matches!(action, "trace" | "ui-usage") => {
                all = value.unwrap_or("true").parse().map_err(err)?
            }
            "--help" | "-h" => {
                action = "";
                break;
            }
            _ => {
                let key = if flag == "-o" {
                    "output"
                } else {
                    flag.strip_prefix("--").ok_or("unknown logs flag")?
                };
                if !matches!(
                    (action, key),
                    (
                        "query",
                        "since"
                            | "kind"
                            | "level"
                            | "session"
                            | "node"
                            | "trace"
                            | "grep"
                            | "limit"
                    ) | ("issues", "status")
                        | ("resolve", "version" | "note")
                        | ("bundle", "output")
                        | ("ui-usage", "days")
                ) {
                    return Err("unknown logs flag".into());
                }
                let val = match value {
                    Some(v) => v,
                    None => args.next().ok_or("missing logs flag value")??,
                };
                flags.insert(key, val);
            }
        }
    }
    if action.is_empty() {
        return writeln!(out,"Inspect diagnostics and manage issues without a running gateway\n\nUsage: ap logs [issues|show|query|trace|resolve|reopen|ignore|bundle|ui-usage] [ID] [--json]").map_err(err);
    }
    if matches!(action, "issues" | "query" | "ui-usage") == id.is_some() {
        return Err("invalid logs argument count".into());
    }
    let id = id.unwrap_or_default();
    let home = libraries::agentpack_home().ok_or("cannot resolve Agentpack home")?;
    let home = home.as_path();
    let flag = |key: &str| flags.get(key).copied().unwrap_or_default();
    match action {
        "issues" => {
            let list = issues::list(home, flags.get("status").unwrap_or(&"open"), "")?;
            if json {
                return pretty(&mut out, &list);
            }
            for i in list {
                writeln!(
                    out,
                    "{}  {}  {}  {}  {:?}",
                    i.fingerprint,
                    i.status,
                    i.count,
                    seconds(i.last_seen),
                    i.title
                )
                .map_err(err)?;
            }
        }
        "query" | "trace" => {
            let events = if action == "trace" {
                trace_events(home, id, all)?
            } else {
                let limit = flags
                    .get("limit")
                    .unwrap_or(&"100")
                    .parse()
                    .ok()
                    .filter(|n| (1..=10000).contains(n))
                    .ok_or("limit must be between 1 and 10000")?;
                Filter {
                    level: flag("level").into(),
                    node: flag("node").into(),
                    kind: flag("kind").into(),
                    trace: flag("trace").to_ascii_lowercase(),
                    session: flag("session").into(),
                    grep: flag("grep").into(),
                    limit,
                    since: flags
                        .get("since")
                        .filter(|s| !s.is_empty())
                        .map(|s| since(s))
                        .transpose()?,
                    ..Default::default()
                }
                .query(home)?
            };
            if json {
                return pretty(&mut out, &events);
            }
            for e in events {
                writeln!(
                    out,
                    "{}  {}  {}  node={:?}  {:?}  trace={}",
                    stamp(e.ts),
                    e.level,
                    e.kind,
                    e.node_id,
                    e.name,
                    e.trace_id
                )
                .map_err(err)?;
            }
        }
        "show" => {
            let i = issues::get(home, id)?;
            if json {
                return pretty(&mut out, &i);
            }
            return print_issue(&mut out, &i);
        }
        "resolve" | "ignore" | "reopen" => {
            let mut db = bootstrap::open(home, &libraries::load_pinned("db")?)?;
            let user =
                std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" }).unwrap_or_default();
            let i = issues::update(
                home,
                &mut db,
                id,
                action,
                flag("version"),
                flag("note"),
                &user,
            )?;
            if json {
                return pretty(&mut out, &i);
            }
            writeln!(out, "{} {}", i.fingerprint, i.status).map_err(err)?;
        }
        "bundle" => {
            let dest = flag("output");
            if dest.is_empty() {
                return Err("bundle requires --output".into());
            }
            bundle::write(home, id, Path::new(dest))?;
            if json {
                return pretty(&mut out, &json!({"output":dest}));
            }
            writeln!(out, "Wrote {dest}").map_err(err)?;
        }
        "ui-usage" => {
            let days = flags
                .get("days")
                .unwrap_or(&"30")
                .parse()
                .ok()
                .filter(|d| (1..=180).contains(d))
                .ok_or("days must be between 1 and 180")?;
            let report = usage(home, days, all)?;
            if json {
                return pretty(&mut out, &report);
            }
            for row in report.rows {
                writeln!(out, "{}\t{}\t{}/{} days", row.id, row.uses, row.days, days)
                    .map_err(err)?;
            }
        }
        _ => return Err("unknown logs command".into()),
    }
    Ok(())
}
