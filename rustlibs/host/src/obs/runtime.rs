use super::*;
use std::{
    net::SocketAddr,
    sync::mpsc::{self, SyncSender},
    thread,
    time::{Duration, Instant},
};

enum Work {
    Record(Box<Event>),
    Import(Vec<Event>, SyncSender<Result<(), String>>),
    Stop,
}

pub(crate) struct Runtime {
    pub node: String,
    send: SyncSender<Work>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Runtime {
    pub(crate) fn start(home: &Path) -> Result<Self, String> {
        let home = home.to_owned();
        let (send, recv) = mpsc::sync_channel(4096);
        let (ready, start) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("gateway.log_spool".into())
            .spawn(move || {
                let mut store = match Store::open(&home) {
                    Ok(s) => s,
                    Err(e) => {
                        let _ = ready.send(Err(e));
                        return;
                    }
                };
                store.maintain(true);
                if ready.send(Ok(store.node.clone())).is_err() {
                    return;
                }
                let mut minute = Instant::now();
                let mut hour = minute;
                let mut batch = Vec::with_capacity(256);
                let mut deadline = minute + Duration::from_secs(60);
                loop {
                    let due = deadline.min(minute + Duration::from_secs(60));
                    let item = recv.recv_timeout(due.saturating_duration_since(Instant::now()));
                    let mut reply = None;
                    let mut stopping = false;
                    match item {
                        Ok(Work::Record(event)) => {
                            if batch.is_empty() {
                                deadline = Instant::now() + Duration::from_millis(250)
                            }
                            batch.push(*event);
                            if batch.len() < 256 && Instant::now() < deadline {
                                continue;
                            }
                        }
                        Ok(Work::Import(events, ack)) => {
                            batch.extend(events);
                            reply = Some(ack)
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        _ => stopping = true,
                    }
                    let result = store.import(std::mem::take(&mut batch));
                    if let Err(e) = &result {
                        eprintln!("diagnostic events are not saved: {}", clean(e, 256));
                    }
                    if let Some(ack) = reply {
                        let _ = ack.send(result);
                    }
                    if stopping {
                        break;
                    }
                    if minute.elapsed() >= Duration::from_secs(60) {
                        minute = Instant::now();
                        let hourly = hour.elapsed() >= Duration::from_secs(3600);
                        store.maintain(hourly);
                        if hourly {
                            hour = minute
                        }
                    }
                    deadline = minute + Duration::from_secs(60);
                }
            })
            .map_err(err)?;
        let node = start.recv().map_err(err)??;
        Ok(Self {
            node,
            send,
            worker: Some(worker),
        })
    }
    pub(crate) fn record(&self, e: Event) {
        let _ = self
            .send
            .try_send(Work::Record(Box::new(e.sanitized(32768))));
    }
    pub(crate) fn import(&self, events: Vec<Event>) -> Result<(), String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.send
            .try_send(Work::Import(events, tx))
            .map_err(|_| "diagnostic queue unavailable")?;
        rx.recv_timeout(Duration::from_secs(5)).map_err(err)?
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        let _ = self.send.send(Work::Stop);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub(crate) fn enrolled(db: &mut Handle, node: &str) -> Result<bool, String> {
    Ok(scalar(
        db,
        "SELECT node_id FROM registry_peers WHERE mesh=1 AND removed=0 AND node_id=?",
        &[&text_param(node)],
    )?
    .is_some())
}
pub(crate) fn main_node(db: &mut Handle) -> Result<String, String> {
    Ok(scalar(
        db,
        "SELECT CAST(value AS TEXT) FROM mesh_settings WHERE key='main_node'",
        &[],
    )?
    .unwrap_or_default())
}
// Only the mesh transport can resolve an enrolled peer to a verified socket.
pub(crate) static PEER_TARGET: std::sync::OnceLock<fn(&str) -> Option<SocketAddr>> =
    std::sync::OnceLock::new();
pub(crate) fn targets(
    db: &mut Handle,
    all: bool,
) -> Result<BTreeMap<String, Option<SocketAddr>>, String> {
    let mut peers = BTreeMap::new();
    let main = main_node(db)?;
    for node in select::<String>(db,"SELECT json_quote(node_id) FROM registry_peers WHERE mesh=1 AND removed=0 AND node_id<>(SELECT node_id FROM local_node WHERE id=1) AND (? OR node_id=?)",&[&integer(i64::from(all)),&text_param(&main)])?{let addr=PEER_TARGET.get().and_then(|resolve|resolve(&node));peers.insert(node,addr);}
    Ok(peers)
}
