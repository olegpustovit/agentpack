use super::*;

#[derive(Default, Serialize, Deserialize)]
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

type Hits = HashMap<String, Node>;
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
fn main_node(db: &mut Handle) -> Result<String, Failure> {
    scalar(
        db,
        b"SELECT value FROM mesh_settings WHERE key='main_node'",
        &[],
    )
}
fn known(db: &mut Handle, status: Option<&Status>, mut hits: Hits) -> Result<Reply, Failure> {
    let sql=b"SELECT node_id,name,app_version,schema_version FROM mesh_nodes WHERE node_id<>(SELECT node_id FROM local_node WHERE id=1)";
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
    let main = main_node(db)?;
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
    Ok(json_response(
        serde_json::to_string(&nodes).map_err(|_| UNAVAILABLE)? + "\n",
    ))
}
fn map(db: &mut Handle, status: &Status, sharing: &Sharing, hits: &Hits) -> Result<Reply, Failure> {
    let main = main_node(db)?;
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
    if call.arg("discover") != Some("1") {
        let result = known(g.db, g.mesh.snapshot().ok(), Hits::new());
        return call.finish(request, result);
    }
    discover(g, request, call, false)
}
pub(in crate::gateway) fn topology(g: &mut Gateway, request: Request, call: &Call) {
    discover(g, request, call, true)
}
fn discover(g: &mut Gateway, request: Request, call: &Call, topology: bool) {
    let (sharing, slot) =
        match Sharing::read(g.db).and_then(|sharing| Ok((sharing, g.mesh.slot()?))) {
            Ok(pair) => pair,
            Err(e) => return call.finish(request, Err(e)),
        };
    if !topology && !sharing.enabled {
        return call.finish(request, known(g.db, None, Hits::new()));
    }
    let sender = g.mesh.sender.clone();
    std::thread::spawn(move || {
        let _slot = slot;
        let status = local::snapshot();
        let hits = status
            .as_ref()
            .map(|s| probe(s, &sharing))
            .unwrap_or_default();
        sender.post(Box::new(move |g, _| {
            let result = if topology {
                status
                    .map_err(|_| UNAVAILABLE)
                    .and_then(|s| map(g.db, &s, &sharing, &hits))
            } else {
                pair(g.db, &sharing, &hits)
                    .and_then(|_| known(g.db, status.as_ref().ok(), hits))
                    .and_then(|reply| match status {
                        Err(_) if reply.data_length() == Some(3) => Err(UNAVAILABLE),
                        _ => Ok(reply),
                    })
            };
            let response = result
                .map(|reply| http::conditional(&request, reply))
                .unwrap_or_else(|(s, m)| error(s, m));
            http::respond(request, response);
        }))
    });
}
