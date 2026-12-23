use super::*;
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read};
use std::net::SocketAddr;

const INTERVAL: Duration = Duration::from_secs(15);
const MAX_DELAY: Duration = Duration::from_secs(30);
const MAX_EVENT: u64 = 64 << 10;
const NODES: &str = "gateway.events.nodes";
const PEER: &str = "gateway.events.peer";

pub(super) fn start(hub: Hub, sender: mesh::Sender, stop: Arc<AtomicBool>) {
    let run = hub.clone();
    if std::thread::Builder::new()
        .name(NODES.into())
        .spawn(move || poll(run, sender, stop))
        .is_err()
    {
        hub.fail(NODES, "start event node poller");
    }
}

fn poll(hub: Hub, sender: mesh::Sender, stop: Arc<AtomicBool>) {
    let mut db = match sessions::connection() {
        Ok(db) => db,
        Err(_) => return hub.fail(NODES, "open state for event node poller"),
    };
    let mut relays = HashMap::<String, Relay>::new();
    let mut last = String::new();
    let mut failed = false;
    let mut answered = HashSet::new();
    while sender.alive() && !stop.load(Ordering::Acquire) {
        let routed = mesh::routed();
        match mesh::event_peers(&mut db, &mut answered) {
            Ok(mesh::EventPeers { nodes, mut peers, offline }) => {
                failed = false;
                let was_offline = hub.offline.swap(offline, Ordering::AcqRel);
                if last != nodes || was_offline != offline {
                    last = nodes;
                    hub.emit(Message::topic("nodes"));
                }
                // Back online: the relays and the state pulls start afresh instead of sitting out their delays.
                if offline {
                    peers.clear();
                } else if was_offline {
                    sender.post(Box::new(|g, _| g.replication.wake_peer(String::new())));
                }
                relays.retain(|node, relay| {
                    peers.iter().any(|(id, addr, enrolled)| {
                        node == id && relay.target == (*addr, *enrolled)
                    })
                });
                for (id, addr, enrolled) in peers {
                    relays
                        .entry(id.clone())
                        .or_insert_with(|| Relay::start(&hub, &sender, id, addr, enrolled));
                }
            }
            Err((_, reason)) => {
                if !failed {
                    hub.fail(NODES, reason);
                }
                failed = true;
                relays.clear();
            }
        }
        let deadline = Instant::now() + INTERVAL;
        let mut looked = Instant::now();
        while sender.alive() && !stop.load(Ordering::Acquire) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
            if looked.elapsed() >= Duration::from_secs(1) {
                looked = Instant::now();
                if mesh::routed() != routed { break; }
            }
        }
    }
}

struct Relay {
    target: (SocketAddr, bool),
    link: link::Link,
    stop: mpsc::Sender<()>,
}

impl Relay {
    fn start(
        hub: &Hub,
        sender: &mesh::Sender,
        node: String,
        address: SocketAddr,
        enrolled: bool,
    ) -> Self {
        let link = link::Link::default();
        let (stop, closed) = mpsc::channel();
        let run = (hub.clone(), sender.clone(), link.clone());
        let path = if enrolled {
            "/api/sync/events"
        } else {
            "/api/events"
        };
        let url = format!("http://{address}{path}");
        if std::thread::Builder::new()
            .name(PEER.into())
            .spawn(move || {
                relay(run.0, run.1, run.2, &node, &url, closed);
            })
            .is_err()
        {
            hub.fail(PEER, "start peer event relay");
        }
        Self {
            target: (address, enrolled),
            link,
            stop,
        }
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        self.link.close();
    }
}

fn relay(
    hub: Hub,
    sender: mesh::Sender,
    link: link::Link,
    node: &str,
    url: &str,
    closed: Receiver<()>,
) {
    let mut delay = Duration::from_secs(1);
    let mut failed = false;
    while matches!(closed.try_recv(), Err(mpsc::TryRecvError::Empty)) && sender.alive() {
        let Some(agent) = link.agent() else { return };
        let result = agent.get(url).header("Accept", "text/event-stream").call();
        if let Ok(mut response) = result {
            if response.status() == 404 {
                return;
            }
            if response.status() == 200 {
                failed = false;
                delay = Duration::from_secs(1);
                read(
                    link::watched(
                        agent.clone(),
                        response.body_mut().with_config().limit(u64::MAX).reader(),
                    ),
                    |mut message| {
                        if message.topic == "state" {
                            let id = node.to_owned();
                            sender.post(Box::new(move |g, _| g.replication.wake_peer(id)));
                        }
                        message.node = node.to_owned();
                        hub.emit(message);
                    },
                );
            }
        }
        match closed.recv_timeout(delay) {
            Err(RecvTimeoutError::Timeout) => {}
            _ => return,
        }
        if !failed {
            hub.fail(PEER, "peer event stream ended");
            failed = true;
        }
        delay = (delay * 2).min(MAX_DELAY);
    }
}

fn read(stream: impl Read, mut event: impl FnMut(Message)) {
    let mut stream = BufReader::new(stream);
    let mut line = Vec::new();
    let mut data = Vec::new();
    loop {
        line.clear();
        match stream
            .by_ref()
            .take(MAX_EVENT + 1)
            .read_until(b'\n', &mut line)
        {
            Ok(0) | Err(_) => return,
            Ok(n) if n as u64 > MAX_EVENT => return,
            Ok(_) => {}
        }
        let line = line.strip_suffix(b"\n").unwrap_or(&line);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            if let Ok(message) = serde_json::from_slice::<Message>(&data) {
                if message.node.is_empty() {
                    event(message);
                }
            }
            data.clear();
        } else if let Some(value) = line.strip_prefix(b"data:") {
            if data.len() as u64 + value.len() as u64 + 1 > MAX_EVENT {
                return;
            }
            if !data.is_empty() {
                data.push(b'\n');
            }
            data.extend_from_slice(value.strip_prefix(b" ").unwrap_or(value));
        }
    }
}
