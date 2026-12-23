pub(crate) mod cli;
pub(super) mod local;
pub(super) mod machine;
mod nodes;
mod proxy;
mod public;
mod state;

use super::*;
use crate::state::obs;
pub(super) use local::{Peer, Status};

/// This machine's name and short Tailscale DNS name (Go's selfIdentity): the host name while
/// Tailscale is down.
pub(super) fn self_names() -> (String, String) {
    match local::snapshot() {
        Ok(status) => {
            let dns = status
                .me
                .dns_name
                .split('.')
                .next()
                .unwrap_or_default()
                .to_owned();
            let name = status.me.host_name;
            (
                if name.is_empty() {
                    local_hostname()
                } else {
                    name
                },
                dns,
            )
        }
        Err(_) => (local_hostname(), String::new()),
    }
}

/// This machine's name as its peers show it, asked of Tailscale until it answers once: a Mac's
/// host name can be one the network made up.
pub(super) fn display_name() -> String {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    if let Some(name) = NAME.get() {
        return name.clone();
    }
    match local::snapshot() {
        Ok(status) if !status.me.host_name.is_empty() => {
            NAME.get_or_init(|| status.me.host_name).clone()
        }
        _ => local_hostname(),
    }
}

fn local_hostname() -> String {
    hostname::get()
        .map(|h| h.to_string_lossy().into_owned())
        .unwrap_or_default()
}
pub(super) use machine::machine;
pub(super) use nodes::{event_peers, nodes, routed, topology, EventPeers};
pub(super) use proxy::{forward, route, target};
pub(super) use public::{set_public, Public};
use serde::{Deserialize, Serialize};
use serde_json::json;
use state::*;
pub(super) use state::{enrolled, node_id, save, setting};
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{atomic::AtomicUsize, mpsc, Weak};
use std::time::{Duration, Instant};

type Work = Box<dyn FnOnce(&mut Gateway, &routes::Router) + Send>;
pub(super) type Event = (Option<&'static str>, Work);
#[derive(Clone)]
pub(super) struct Sender {
    tx: mpsc::SyncSender<Event>,
    server: Weak<Server>,
    logs: Weak<obs::runtime::Runtime>,
}
impl Sender {
    fn failure(&self, task: &str, message: &str) {
        if let Some(logs) = self.logs.upgrade() {
            let mut event = obs::Event::new(&logs.node, "gateway", "background", task, "");
            event.fail(message);
            logs.record(event);
        }
    }
    pub(super) fn alive(&self) -> bool {
        self.server.strong_count() > 0
    }
    #[track_caller]
    pub(super) fn post(&self, work: Work) {
        self.post_step(std::panic::Location::caller().file(), work);
    }

    fn post_step(&self, name: &'static str, work: Work) {
        self.enqueue((Some(name), work));
    }

    fn enqueue(&self, event: Event) {
        if self.tx.send(event).is_ok() {
            if let Some(server) = self.server.upgrade() {
                server.unblock()
            }
        }
    }
}

type Snapshot = Arc<std::sync::Mutex<Option<(Instant, Arc<Status>)>>>;

pub(super) struct Mesh {
    pub(super) sender: Sender,
    pub public: Public,
    active: Arc<AtomicUsize>,
    status: Snapshot,
    node_probe: Option<nodes::Probe>,
}
impl Mesh {
    pub fn new(
        db: &mut Handle,
        server: &Arc<Server>,
        managed: bool,
        logs: &diagnostics::Logs,
    ) -> Result<(Self, mpsc::Receiver<Event>), String> {
        let public = Public::load(db)?;
        let (tx, rx) = mpsc::sync_channel(64);
        let sender = Sender {
            tx,
            server: Arc::downgrade(server),
            logs: Arc::downgrade(&logs.hook.logs),
        };
        let status: Snapshot = Arc::default();
        if managed {
            let listener = sender.clone();
            let snapshot = status.clone();
            std::thread::Builder::new()
                .name("gateway.tailnet_sharing".into())
                .spawn(move || {
                    if listen(&listener, &snapshot).is_err() {
                        listener.failure("gateway.tailnet_sharing", "open gateway state")
                    }
                })
                .map_err(|e| e.to_string())?;
        }
        Ok((
            Self {
                sender,
                public,
                active: Arc::default(),
                status,
                node_probe: None,
            },
            rx,
        ))
    }
    pub(super) fn snapshot(&self) -> Option<Arc<Status>> {
        let snapshot = self.status.lock().unwrap();
        let (at, status) = snapshot.as_ref()?;
        (at.elapsed() < Duration::from_secs(8)).then(|| status.clone())
    }
    fn slot(&self) -> Result<worker_conversation::DispatchSlot, Failure> {
        worker_conversation::DispatchSlot::take(&self.active, 64).ok_or((503, "gateway busy"))
    }
}

// Only the test daemon may translate the two virtual tailnet IPs to loopback.
fn endpoint(address: SocketAddr) -> SocketAddr {
    #[cfg(all(any(debug_assertions, test), unix))]
    if std::env::var_os("TS_SOCKET").is_some() {
        if let Ok(ports) = std::env::var("AGENTPACK_TEST_MESH_PORTS") {
            if let Some((a, b)) = ports.split_once(',') {
                let port = match address.ip().to_string().as_str() {
                    "100.64.0.1" => a,
                    "100.64.0.2" => b,
                    _ => return address,
                };
                if let Ok(port) = port.parse::<u16>() {
                    return ([127, 0, 0, 1], port).into();
                }
            }
        }
    }
    address
}

fn listen(sender: &Sender, snapshot: &Snapshot) -> Result<(), String> {
    let library = libraries::load_pinned("db")?;
    let mut db = crate::state::bootstrap::open(&lifecycle::home()?, &library)?;
    let mut listener: Option<(SocketAddr, Server)> = None;
    let mut last_error = None;
    let mut discovery = Instant::now();
    let identities = Arc::new(std::sync::Mutex::new(HashMap::new()));
    let lookups = Arc::new(AtomicUsize::new(0));
    while sender.server.strong_count() > 0 {
        let next = Instant::now() + Duration::from_secs(5);
        let mut local_error = None;
        let mut refresh = || -> Result<Option<Peer>, Failure> {
            let sharing = Sharing::read(&mut db)?;
            if !sharing.enabled {
                return Ok(None);
            }
            let status = Arc::new(local::snapshot_reporting(|error| local_error = Some(error.to_string()))?);
            bind(&mut db, &status.me.id)?;
            let address = endpoint(
                status
                    .me
                    .address()
                    .ok_or((500, "this machine has no Tailscale address"))?,
            );
            if listener.as_ref().is_none_or(|(bound, _)| address != *bound) {
                listener = None;
                listener = Some((
                    address,
                    Server::http_with_streams(address, routes::stream_socket)
                        .map_err(|_| (500, "cannot bind Tailscale listener"))?,
                ));
            }
            let me = status.me.clone();
            *snapshot.lock().unwrap() = Some((Instant::now(), status.clone()));
            if discovery <= Instant::now() {
                discovery = Instant::now() + Duration::from_secs(30);
                let sender = sender.clone();
                std::thread::spawn(move || {
                    let hits = nodes::probe(&status, &sharing);
                    if !hits.is_empty() {
                        let result = sessions::connection()
                            .map_err(|_| UNAVAILABLE)
                            .and_then(|mut db| nodes::pair(&mut db, &sharing, &hits));
                        if let Err((_, message)) = result {
                            sender.failure("mesh.auto_enroll", message);
                        }
                    }
                });
            }
            Ok(Some(me))
        };
        let result = refresh();
        let error = result.as_ref().err().map(|(_, message)| match local_error {
            Some(detail) => format!("{message}: {detail}"),
            None => message.to_string(),
        });
        if let Some(message) = error.as_ref().filter(|_| error != last_error) {
            sender.failure("gateway.tailnet_sharing", message);
        }
        last_error = error;
        let Ok(Some(me)) = result else {
            *snapshot.lock().unwrap() = None;
            listener = None;
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
            continue;
        };
        let (address, server) = listener.as_ref().unwrap();
        let address = *address;
        while Instant::now() < next {
            match server.recv_timeout(next.saturating_duration_since(Instant::now())) {
                Ok(Some(request)) => {
                    dispatch_peer(sender, request, me.clone(), address, &identities, &lookups);
                }
                Ok(None) => break,
                Err(_) => {
                    sender.failure("gateway.peer_listener", "receive peer request");
                    break;
                }
            }
        }
    }
    Ok(())
}

type Identities = Arc<std::sync::Mutex<HashMap<IpAddr, (Instant, Peer)>>>;

fn dispatch_peer(
    sender: &Sender,
    request: tiny_http::Request,
    me: Peer,
    address: SocketAddr,
    identities: &Identities,
    lookups: &Arc<AtomicUsize>,
) {
    let ip = request.remote_addr().map(SocketAddr::ip);
    let cached = ip.and_then(|ip| {
        let cache = identities.lock().unwrap();
        let (at, peer) = cache.get(&ip)?;
        (at.elapsed() < Duration::from_secs(5)).then(|| peer.clone())
    });
    let sender = sender.clone();
    let dispatch = move |peer| {
        sender.enqueue((None, Box::new(move |g, router| {
            g.dispatch(router, request, Some((&me, address, peer)))
        })));
    };
    if let Some(peer) = cached {
        return dispatch(Ok(peer));
    }
    let Some(ip) = ip else {
        return dispatch(Err((403, "peer identity required")));
    };
    let Some(slot) = worker_conversation::DispatchSlot::take(lookups, 16) else {
        return dispatch(Err((503, "gateway busy")));
    };
    let identities = identities.clone();
    std::thread::spawn(move || {
        let _slot = slot;
        let peer = local::whois(ip);
        if let Ok(peer) = &peer {
            let mut cache = identities.lock().unwrap();
            // Evict old entries outside the receiver, even during peer discovery bursts.
            if cache.len() >= 256 {
                cache.retain(|_, (at, _)| at.elapsed() < Duration::from_secs(5));
                if cache.len() >= 256 {
                    cache.clear();
                }
            }
            cache.insert(ip, (Instant::now(), peer.clone()));
        }
        dispatch(peer);
    });
}

pub(super) fn bind_initial(db: &mut Handle) -> Result<(), String> {
    if node_id(db).map_err(|e| e.1)?.starts_with("site:") {
        if let Ok(status) = local::snapshot() {
            bind(db, &status.me.id).map_err(|e| e.1)?;
        }
    }
    Ok(())
}

// Diagnostic relays resolve only the already enrolled nodes selected by obs.
pub(crate) fn resolve(db: &mut Handle) -> impl Fn(&str) -> Option<SocketAddr> {
    let config = Sharing::read(db).ok().filter(|s| s.enabled);
    let status = config.as_ref().and_then(|_| local::snapshot().ok());
    move |id| status.as_ref()?.target(config.as_ref()?, id)
}

#[derive(Clone)]
pub(super) struct Identity {
    pub node: String,
    pub name: String,
    pub email: String,
    pub incarnation: String,
    pub browser: bool,
    pub agent: String,
}
impl Identity {
    pub fn still_allowed(&self, db: &mut Handle) -> bool {
        resolve(db)(&self.node).is_some()
    }
    pub fn account(&self, db: &mut Handle) -> Result<lifecycle::LocalAccount, Failure> {
        let refused = (403, "forwarded account refused");
        if !enrolled(db, &self.node)? {
            return Err((403, "peer is not enrolled"));
        }
        let owner = if self.email.is_empty() {
            false
        } else {
            let sql = b"SELECT role='owner' FROM users WHERE email=? AND disabled=0
                AND (?2='' OR incarnation=?2)";
            integer_query(
                db,
                sql,
                &[&text_param(&self.email), &text_param(&self.incarnation)],
            )
            .map_err(|_| UNAVAILABLE)?
            .ok_or(refused)?
                == 1
        };
        Ok(lifecycle::LocalAccount {
            owner,
            email: self.email.clone(),
            incarnation: self.incarnation.clone(),
        })
    }
}

pub(super) fn admit(
    g: &mut Gateway,
    request: &Request,
    route: &routes::Route,
    path: &str,
    me: &Peer,
    address: SocketAddr,
    peer: Result<Peer, Failure>,
) -> Result<Identity, Failure> {
    let invalid = (403, "invalid peer request");
    let header = |name| {
        unique_header(request, name)
            .map(|h| h.unwrap_or_default())
            .map_err(|_| invalid)
    };
    if header("Host")? != address.to_string()
        || !header("Origin")?.is_empty()
        || request.url().split_once('?').is_some_and(|(_, q)| {
            url::form_urlencoded::parse(q.as_bytes()).any(|(k, v)| k == "node" && !v.is_empty())
        })
    {
        return Err(invalid);
    }
    if path != "/peer" && !proxy::allowed(route, request.method(), path) {
        return Err((404, "404 page not found"));
    }
    let config = Sharing::read(g.db)?;
    if !config.enabled {
        return Err((403, "sharing disabled"));
    }
    let peer = peer?;
    if !me.allows(&peer, &config) {
        return Err((403, "peer is not allowed"));
    }
    let mut actor = Identity {
        node: peer.id,
        name: peer.host_name,
        email: String::new(),
        incarnation: String::new(),
        browser: false,
        agent: String::new(),
    };
    if path == "/peer" {
        return Ok(actor);
    }
    enroll(g.db, &actor.node, Mode::Contact)?;
    let user = header("X-Agentpack-User")?;
    if !user.is_empty() {
        actor.email =
            accounts::normalize_email(user).map_err(|_| (403, "forwarded account refused"))?;
        actor.incarnation = header("X-Agentpack-Incarnation")?.to_owned();
        actor.browser = header("X-Agentpack-Browser")? == "1";
        actor.agent = header("X-Agentpack-Agent")?.to_owned();
    } else if route.peer == routes::PeerAccess::Write {
        return Err((403, "forwarded account required"));
    }
    if !has_accounts(g.db)?
        && !matches!(
            route.pattern,
            "GET /api/events" | "GET /api/sync/log" | "GET /api/sync/events"
        )
    {
        return Err((403, "waiting for mesh accounts"));
    }
    Ok(actor)
}

pub(super) fn hello(db: &mut Handle, me: &Peer, method: &Method) -> Result<Reply, Failure> {
    if method != &Method::Get {
        return Err((405, "method not allowed"));
    }
    let mut result = json!({"id":me.id,"main":false,"name":me.host_name,"online":true,"version":crate::VERSION,"schema_version":lifecycle::REPLICATION_VERSION});
    if has_accounts(db)? {
        result["claimed"] = true.into()
    }
    Ok(json_reply(result))
}
fn json_reply(value: Value) -> Reply {
    json_response(format!("{value}\n"))
}
pub(super) fn settings(g: &mut Gateway, _: &mut Request, call: &Call) -> Result<Reply, Failure> {
    let sharing = Sharing::read(g.db)?;
    let owner = account(g.db, call)?.owner;
    let public = g.mesh.public.status(g.host);
    Ok(json_reply(
        json!({"running":true,"platform":machine::OS,"sharing_enabled":sharing.enabled,"allowed_peers":(!sharing.allow.is_empty()).then_some(sharing.allow),"public":public,"can_manage":owner}),
    ))
}
pub(super) fn sharing(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    #[derive(Deserialize, Default)]
    #[serde(deny_unknown_fields, default)]
    struct Input {
        enabled: bool,
    }
    let body: Input = read_input(request)?;
    if !account(g.db, call)?.owner {
        return Err(OWNER);
    }
    Sharing::read(g.db)?
        .toggle(g.db, body.enabled)
        .map_err(|_| UNAVAILABLE)?;
    Ok(json_reply(json!({"sharing_enabled":body.enabled})))
}
