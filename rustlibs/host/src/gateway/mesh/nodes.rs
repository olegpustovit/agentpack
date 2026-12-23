use super::*;
use std::collections::HashSet;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Node {
    main: bool,
    id: String,
    name: String,
    online: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    needs_update: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    version: String,
    #[serde(skip_serializing_if = "zero")]
    schema_version: i64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    claimed: bool,
    #[serde(skip)]
    rtt: u128,
}
fn zero(n: &i64) -> bool {
    *n == 0
}

pub(super) type Hits = HashMap<String, Node>;

/// Whether this machine has a way out at all. Connecting a UDP socket only looks up the route; nothing is sent.
pub(in crate::gateway) fn routed() -> bool {
    [("0.0.0.0:0", "1.1.1.1:53"), ("[::]:0", "[2606:4700:4700::1111]:53")]
        .iter()
        .any(|(from, to)| std::net::UdpSocket::bind(from).and_then(|socket| socket.connect(to)).is_ok())
}

/// The peers that answered last, remembered while any does. Several going silent together, while Tailscale still lists
/// them online, means this machine lost its network and not that each of them did.
fn cut_off(answered: &mut HashSet<String>, online: &HashSet<String>, hits: &Hits) -> bool {
    if !hits.is_empty() {
        answered.clear();
        answered.extend(hits.keys().cloned());
        return false;
    }
    answered.retain(|node| online.contains(node));
    answered.len() > 1
}

pub(super) struct Probe {
    started: Instant,
    sharing: Sharing,
    status: Status,
    hits: Hits,
}

fn probe_one(peer: &Peer, deadline: Instant) -> Option<Node> {
    let target = endpoint(peer.address()?);
    let start = Instant::now();
    let timeout = deadline
        .checked_duration_since(start)?
        .min(Duration::from_secs(4));
    let mut result = lifecycle::local_client(timeout)
        .get(format!("http://{target}/peer"))
        .call()
        .ok()?;
    if result.status() != 200 {
        return None;
    }
    let raw = result
        .body_mut()
        .with_config()
        .limit(4096)
        .read_to_vec()
        .ok()?;
    let mut node: Node = serde_json::from_slice(&raw).ok()?;
    if node.id != peer.id {
        return None;
    }
    node.name = peer.host_name.clone();
    node.online = true;
    node.rtt = start.elapsed().as_millis();
    Some(node)
}
pub(super) fn probe(status: &Status, sharing: &Sharing) -> Hits {
    let deadline = Instant::now() + Duration::from_secs(8);
    let peers = status
        .peers()
        .filter(|p| p.online && status.me.allows(p, sharing) && p.address().is_some())
        .collect::<Vec<_>>();
    let mut hits = HashMap::new();
    for batch in peers.chunks(8) {
        std::thread::scope(|scope| {
            let tasks = batch
                .iter()
                .map(|p| scope.spawn(move || probe_one(p, deadline)))
                .collect::<Vec<_>>();
            for handle in tasks {
                if let Ok(Some(node)) = handle.join() {
                    hits.insert(node.id.clone(), node);
                }
            }
        });
    }
    hits
}
pub(super) fn pair(db: &mut Handle, sharing: &Sharing, hits: &Hits) -> Result<(), Failure> {
    if hits.is_empty() || &Sharing::read(db)? != sharing {
        return Ok(());
    }
    for node in hits.values() {
        let mode = if node.claimed {
            Mode::DiscoveredOwner
        } else {
            Mode::Contact
        };
        match enroll(db, &node.id, mode) {
            Ok(()) | Err((403, _)) => (),
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
fn known(
    db: &mut Handle,
    status: Option<&Status>,
    mut hits: Hits,
    discovery_failed: bool,
) -> Result<Vec<Node>, Failure> {
    let retired = "SELECT node_id FROM registry_peers WHERE removed=1";
    bound_rows(db, DB_PREPARE, retired.as_bytes(), &[], 1, |row| {
        hits.remove(&db_string(row)?);
        Ok(())
    })
    .map_err(|_| UNAVAILABLE)?;
    let sql=b"SELECT node_id,name,app_version,schema_version FROM mesh_nodes
        WHERE node_id<>(SELECT node_id FROM local_node WHERE id=1)
        AND node_id NOT IN (SELECT node_id FROM registry_peers WHERE removed=1)";
    bound_rows(db, DB_PREPARE, sql, &[], 4, |r| {
        let id = db_string(r)?;
        let node = hits.entry(id.clone()).or_insert_with(|| Node {
            id,
            ..Node::default()
        });
        let name = db_string(r)?;
        let version = db_string(r)?;
        let schema = take_integer(r)?;
        if node.name.is_empty() {
            node.name = name
        }
        if node.version.is_empty() {
            node.version = version
        }
        if node.schema_version == 0 {
            node.schema_version = schema
        }
        node.claimed = false;
        Ok(())
    })
    .map_err(|_| UNAVAILABLE)?;
    bound_rows(
        db,
        DB_PREPARE,
        b"SELECT node_id,mesh FROM registry_peers WHERE removed=0",
        &[],
        2,
        |r| {
            let id = db_string(r)?;
            let mesh = take_integer(r)? == 1;
            if mesh || hits.contains_key(&id) {
                hits.entry(id.clone())
                    .or_insert_with(|| Node {
                        id,
                        ..Node::default()
                    })
                    .needs_update = !mesh
            }
            Ok(())
        },
    )
    .map_err(|_| UNAVAILABLE)?;
    if hits.is_empty() && discovery_failed {
        return Err(UNAVAILABLE);
    }
    let main = obs::runtime::main_node(db).map_err(|_| UNAVAILABLE)?;
    let mut nodes = hits.into_values().collect::<Vec<_>>();
    for node in &mut nodes {
        node.main = node.id == main;
        if node.name.is_empty() || node.name == node.id {
            node.name = status
                .and_then(|s| {
                    s.peers()
                        .find(|p| p.id == node.id && !p.host_name.is_empty())
                })
                .map_or_else(|| node.id.clone(), |p| p.host_name.clone());
        }
    }
    nodes.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
    Ok(nodes)
}

fn nodes_reply(nodes: Vec<Node>) -> Result<Reply, Failure> {
    Ok(json_response(
        serde_json::to_string(&nodes).map_err(|_| UNAVAILABLE)? + "\n",
    ))
}

pub(in crate::gateway) struct EventPeers {
    pub nodes: String,
    pub peers: Vec<(String, SocketAddr, bool)>,
    pub offline: bool,
}

pub(in crate::gateway) fn event_peers(
    db: &mut Handle,
    answered: &mut HashSet<String>,
) -> Result<EventPeers, Failure> {
    let sharing = Sharing::read(db)?;
    let routed = routed();
    let status = if sharing.enabled && routed {
        Some(local::snapshot())
    } else {
        None
    };
    let live = status.as_ref().and_then(|s| s.as_ref().ok());
    let hits = live.map(|s| probe(s, &sharing)).unwrap_or_default();
    pair(db, &sharing, &hits)?;
    let offline = !routed
        || live.is_some_and(|s| {
            let online = s.peers().filter(|p| p.online).map(|p| p.id.clone()).collect();
            !s.me.online || cut_off(answered, &online, &hits)
        });
    let nodes = known(db, live, hits, status.as_ref().is_some_and(|s| s.is_err()))?;
    let mut peers = Vec::new();
    for node in &nodes {
        if let Some(address) = live.and_then(|s| s.target(&sharing, &node.id)) {
            peers.push((node.id.clone(), address, enrolled(db, &node.id)?));
        }
    }
    Ok(EventPeers {
        nodes: serde_json::to_string(&nodes).map_err(|_| UNAVAILABLE)?,
        peers,
        offline,
    })
}

#[test]
fn peers_that_fall_silent_together_mean_this_machine_is_offline() {
    let names = |list: &[&str]| list.iter().map(|id| id.to_string()).collect::<HashSet<_>>();
    let hits = |list: &[&str]| list.iter().map(|id| (id.to_string(), Node::default())).collect::<Hits>();
    let mut answered = HashSet::new();
    let online = names(&["mini", "vm", "phone"]);
    // Devices without a gateway never answered, so their silence says nothing.
    assert!(!cut_off(&mut answered, &online, &hits(&[])));
    assert!(!cut_off(&mut answered, &online, &hits(&["mini", "vm"])));
    assert!(cut_off(&mut answered, &online, &hits(&[])));
    assert!(cut_off(&mut answered, &online, &hits(&[])));
    assert!(!cut_off(&mut answered, &online, &hits(&["vm"])));
    // One silent peer, or peers Tailscale knows are off, are offline themselves.
    assert!(!cut_off(&mut answered, &online, &hits(&[])));
    assert!(!cut_off(&mut names(&["mini", "vm"]), &names(&["phone"]), &hits(&[])));
}

fn map(db: &mut Handle, status: &Status, sharing: &Sharing, hits: &Hits) -> Result<Reply, Failure> {
    let main = obs::runtime::main_node(db).map_err(|_| UNAVAILABLE)?;
    let mut peers = status.peers().collect::<Vec<_>>();
    peers.sort_by(|a, b| (&a.host_name, &a.id).cmp(&(&b.host_name, &b.id)));
    let describe = |p: &Peer| json!({"main":p.id==main,"id":p.id,"name":p.host_name,"os":p.os,"relay":p.relay});
    let peers = peers
        .into_iter()
        .map(|p| {
            let mut row = describe(p);
            row["sessions"] = 0.into();
            row["connection"] = if !p.cur_addr.is_empty() {
                "direct"
            } else if !p.relay.is_empty() {
                "relay"
            } else {
                ""
            }
            .into();
            row["state"] = if !p.online {
                "offline"
            } else if !status.me.allows(p, sharing) {
                "not-allowed"
            } else if let Some(hit) = hits.get(&p.id) {
                if hit.rtt > 0 {
                    row["rtt_ms"] = json!(hit.rtt)
                }
                if !hit.version.is_empty() {
                    row["version"] = json!(hit.version)
                }
                "reachable"
            } else {
                "no-gateway"
            }
            .into();
            if let Some(seen) = &p.last_seen {
                if !seen.starts_with("0001-") {
                    row["last_seen"] = json!(seen)
                }
            }
            row
        })
        .collect::<Vec<_>>();
    Ok(json_reply(
        json!({"self":describe(&status.me),"peers":peers}),
    ))
}

pub(in crate::gateway) fn nodes(g: &mut Gateway, request: Request, call: &Call) {
    discover(g, request, call, false)
}
pub(in crate::gateway) fn topology(g: &mut Gateway, request: Request, call: &Call) {
    discover(g, request, call, true)
}
fn discover(g: &mut Gateway, request: Request, call: &Call, topology: bool) {
    let sharing = match Sharing::read(g.db) {
        Ok(sharing) => sharing,
        Err(e) => return call.finish(request, Err(e)),
    };
    let explicit = call.arg("discover") == Some("1");
    if !topology {
        if !sharing.enabled {
            return call.finish(
                request,
                known(g.db, None, Hits::new(), false).and_then(nodes_reply),
            );
        }
        if let Some(probe) = g.mesh.node_probe.as_ref().filter(|probe| {
            !explicit
                && probe.sharing == sharing
                && probe.started.elapsed() < Duration::from_secs(5)
        }) {
            let hits = probe.hits.clone();
            let result = known(g.db, Some(&probe.status), hits, false).and_then(nodes_reply);
            return call.finish(request, result);
        }
    }
    let slot = match g.mesh.slot() {
        Ok(slot) => slot,
        Err(e) => return call.finish(request, Err(e)),
    };
    let sender = g.mesh.sender.clone();
    let route = call.route.pattern;
    std::thread::spawn(move || {
        let _slot = slot;
        let started = Instant::now();
        let status = local::snapshot();
        let hits = status
            .as_ref()
            .map(|s| probe(s, &sharing))
            .unwrap_or_default();
        sender.post_step(route, Box::new(move |g, _| {
            let result = if topology {
                status
                    .map_err(|_| UNAVAILABLE)
                    .and_then(|s| map(g.db, &s, &sharing, &hits))
            } else {
                (|| {
                    if Sharing::read(g.db)? != sharing {
                        return known(g.db, None, Hits::new(), false).and_then(nodes_reply);
                    }
                    pair(g.db, &sharing, &hits)?;
                    let reply = known(g.db, status.as_ref().ok(), hits.clone(), explicit && status.is_err())
                        .and_then(nodes_reply);
                    if let Ok(status) = status {
                        if g.mesh.node_probe.as_ref().is_none_or(|probe| probe.started < started) {
                            g.mesh.node_probe = Some(Probe { started, sharing, status, hits });
                        }
                    }
                    reply
                })()
            };
            let response = result
                .map(|reply| http::conditional(&request, reply))
                .unwrap_or_else(|(s, m)| error(s, m));
            http::respond(request, response);
        }))
    });
}
