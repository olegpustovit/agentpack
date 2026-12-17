use super::*;
#[derive(Serialize, Deserialize)]
pub(super) struct Position {
    pub at: i64,
    pub node: String,
    pub span: String,
    pub trace: String,
}
impl Position {
    pub fn before(&self, e: &Event) -> bool {
        (
            self.at,
            self.node.as_str(),
            self.trace.as_str(),
            self.span.as_str(),
        ) < e.order()
    }
}

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use std::net::SocketAddr;
use std::time::Duration;

pub(super) fn client(timeout: Duration) -> ureq::Agent {
    ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_global(Some(timeout))
            .build(),
    )
}
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Page {
    pub events: Vec<Event>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub next_cursor: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unavailable_nodes: Vec<String>,
}
impl Position {
    fn parse(trace: &str, cursor: &str) -> Result<Option<Self>, String> {
        if cursor.is_empty() {
            return Ok(None);
        }
        let invalid = "invalid trace cursor";
        if cursor.len() > 8192 {
            return Err(invalid.into());
        }
        let mut p: Self =
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(cursor).map_err(|_| invalid)?)
                .map_err(|_| invalid)?;
        if p.trace != trace || p.node.len() > 4096 || !hex(&p.span, 16) {
            return Err(invalid.into());
        }
        p.span.make_ascii_lowercase();
        Ok(Some(p))
    }
    fn encode(e: &Event) -> String {
        URL_SAFE_NO_PAD.encode(
            serde_json::to_vec(&Self {
                at: e.ts.timestamp_micros(),
                node: e.node_id.clone(),
                span: e.span_id.clone(),
                trace: e.trace_id.clone(),
            })
            .unwrap(),
        )
    }
}
pub(super) fn decode(bytes: &[u8], trace: &str, cursor: &str) -> Result<Page, String> {
    let mut page: Page = serde_json::from_slice(bytes).map_err(|_| "invalid peer trace page")?;
    let after = Position::parse(trace, cursor)?;
    if page.events.len() > 16 || !page.next_cursor.is_empty() && page.events.is_empty() {
        return Err("invalid peer trace page".into());
    }
    for e in &mut page.events {
        if !e.valid() || e.trace_id != trace || after.as_ref().is_some_and(|p| !p.before(e)) {
            return Err("invalid peer trace event".into());
        }
        *e = std::mem::take(e).sanitized(32768)
    }
    if !page.next_cursor.is_empty() {
        page.next_cursor = Position::encode(page.events.last().unwrap());
    }
    Ok(page)
}
fn fetch(address: SocketAddr, trace: &str, cursor: &str) -> Result<Page, String> {
    let mut response = client(Duration::from_secs(2))
        .get(format!(
            "http://{address}/api/logs/trace/{trace}?after={cursor}"
        ))
        .call()
        .map_err(|_| "trace peer unreachable")?;
    if response.status() != 200 {
        return Err(format!("trace peer returned HTTP {}", response.status()));
    }
    let body = response
        .body_mut()
        .with_config()
        .limit(1 << 20)
        .read_to_vec()
        .map_err(err)?;
    decode(&body, trace, cursor)
}
pub(crate) fn page(
    home: &Path,
    trace: &str,
    cursor: &str,
    peers: &BTreeMap<String, Option<SocketAddr>>,
) -> Result<Page, String> {
    if trace.is_empty() {
        return Err("trace ID is required".into());
    }
    let trace = trace.to_ascii_lowercase();
    let after = Position::parse(&trace, cursor)?;
    let events = Filter {
        trace: trace.clone(),
        limit: 17,
        after,
        ..Default::default()
    }
    .query(home)?;
    let mut out = Page {
        events,
        ..Default::default()
    };
    let mut more = false;
    std::thread::scope(|scope| {
        let mut jobs = vec![];
        for (peer, target) in peers {
            let Some(address) = target else {
                out.unavailable_nodes.push(peer.clone());
                continue;
            };
            let t = &trace;
            jobs.push((peer, scope.spawn(move || fetch(*address, t, cursor))));
        }
        for (peer, job) in jobs {
            match job.join() {
                Ok(Ok(page)) => {
                    out.events.extend(page.events);
                    more |= !page.next_cursor.is_empty()
                }
                _ => out.unavailable_nodes.push(peer.clone()),
            }
        }
    });
    merge(&mut out.events);
    out.unavailable_nodes.sort();
    if more || out.events.len() > 16 {
        out.events.truncate(16);
        if let Some(e) = out.events.last() {
            out.next_cursor = Position::encode(e)
        }
    }
    Ok(out)
}

// The Go gateway parity harness supplies the same verified socket the mesh resolver provides.
#[test]
#[ignore = "driven by TestRustLogsForwardGoParity"]
fn go_main() {
    let home = libraries::agentpack_home().unwrap();
    let address: SocketAddr = std::env::var("AGENTPACK_TEST_GO_MAIN")
        .unwrap()
        .parse()
        .unwrap();
    assert!(address.ip().is_loopback());
    let mut store = Store::open(&home).unwrap();
    let mut first = Event::new(&store.node, "gateway", "http", "parent", "");
    first.trace_id = "a".repeat(32);
    let healthy = Event::new(&store.node, "gateway", "http", "healthy", "");
    store.import(vec![first.clone(), healthy]).unwrap();
    store.forward("main", address).unwrap();
    let mut child = Event::new(&store.node, "gateway", "worker", "failure", "");
    child.trace_id = first.trace_id.clone();
    child.fail("test failure");
    store.import(vec![child]).unwrap();
    assert!(store.forward("main", address).is_err());
    store.forward("main", address).unwrap();
    store.forward("main", address).unwrap();
    let peers = BTreeMap::from([("main".into(), Some(address))]);
    let isolated = tempfile::tempdir().unwrap();
    let result = page(isolated.path(), &first.trace_id, "", &peers).unwrap();
    assert!(result.unavailable_nodes.is_empty());
    assert_eq!(result.events.len(), 2);
    assert_eq!(result.events[0].span_id, first.span_id);
}
