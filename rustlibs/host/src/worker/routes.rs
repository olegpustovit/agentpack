use super::{socket, valid_id, WorkerRecord, CHUNK};
use crate::gateway::*;
use std::time::Duration;

const MISSING: Failure = (404, "session unavailable");
const FAILED: Failure = (502, "session unavailable");
fn authorize(
    g: &mut Gateway,
    call: &Call,
) -> Result<(String, saved_sessions::SessionRow), Failure> {
    // Go authorizes against the stored session first; only a worker record needs a session- ID.
    let id = call.param("id")?;
    let actor = account(g.db, call)?;
    let session = saved_sessions::lookup(g.db, &id, false, "")?.ok_or(MISSING)?;
    if !session.readable(&actor) {
        return Err((404, "session not found"));
    }
    if call
        .arg("node")
        .is_some_and(|node| !node.is_empty() && node != session.node_id)
    {
        return Err((400, "session belongs to another node"));
    }
    if session.archived_at.is_some() {
        return Err((409, "archived"));
    }
    // Go checks writes to a shell's terminal, and terminal input to a chat (authorizeACPWriteByID).
    let input = call.route.pattern.starts_with("POST ");
    if session.transport == "shell" || session.transport == "acp" && input {
        if !session.writable_by_account(
            &actor.email,
            &actor.incarnation,
            call.caller == Caller::Cli,
        ) {
            return Err((403, "read-only actor cannot modify this session"));
        }
    }
    Ok((id, session))
}
fn record(g: &mut Gateway, call: &Call) -> Result<WorkerRecord, Failure> {
    let (id, session) = authorize(g, call)?;
    if !valid_id(&id)
        || session.ended_at.is_some()
        || integer_query(
            g.db,
            b"SELECT node_id=? FROM local_node WHERE id=1",
            &[&text_param(&session.node_id)],
        )
        .map_err(|_| UNAVAILABLE)?
            != Some(1)
    {
        return Err(MISSING);
    }
    WorkerRecord::load(&lifecycle::home().map_err(|_| UNAVAILABLE)?, &id)
}
pub(in crate::gateway) fn shells(
    g: &mut Gateway,
    _: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let (id, parent) = authorize(g, call).map_err(|e| {
        if e == MISSING {
            (404, "chat not found")
        } else {
            e
        }
    })?;
    if parent.transport != "acp" {
        return Err((404, "chat not found"));
    }
    let mut shells = Vec::new();
    let sql = format!(
        "SELECT {} FROM sessions WHERE transport='shell'
             AND parent_id=? AND node_id=? AND hidden=0 AND ended_at=0 ORDER BY started_at, id",
        saved_sessions::COLUMNS
    );
    saved_sessions::query_rows(
        g.db,
        &sql,
        &[&text_param(&id), &text_param(&parent.node_id)],
        "",
        |s, _| shells.push(s),
    )?;
    Ok(json_response(format!(
        "{}\n",
        serde_json::to_string(&shells).map_err(|_| UNAVAILABLE)?
    )))
}
pub(in crate::gateway) fn detach(
    g: &mut Gateway,
    _: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let (id, _) = authorize(g, call)?;
    if integer_query(
        g.db,
        b"UPDATE sessions SET parent_id='' WHERE id=? AND transport='shell'
             AND ended_at=0 AND archived_at=0 AND node_id=(SELECT node_id
             FROM local_node WHERE id=1) RETURNING 1",
        &[&text_param(&id)],
    )
    .map_err(|_| UNAVAILABLE)?
        != Some(1)
    {
        return Err((409, "terminal has ended"));
    }
    Ok(json_response("{\"detached\":true}\n".to_owned()))
}
pub(in crate::gateway) fn data(g: &mut Gateway, mut request: Request, call: &Call) {
    let worker = match record(g, call) {
        Ok(worker) => worker,
        Err(e) => return call.finish(request, Err(e)),
    };
    std::thread::spawn(move || {
        let result =
            forward(&mut request, worker).unwrap_or_else(|(status, msg)| error(status, msg));
        http::respond(request, result);
    });
}
fn forward(req: &mut Request, worker: WorkerRecord) -> Result<Reply, Failure> {
    let client = lifecycle::local_client(Duration::from_secs(5));
    let trace = super::header(req, "traceparent");
    let parent = crate::state::obs::trace_parent(trace)
        .map_or("", |_| trace)
        .to_owned();
    let auth = format!("Bearer {}", worker.secret);
    let mut response = if req.method() == &Method::Post {
        let mut data = Vec::new();
        req.as_reader()
            .take(CHUNK as u64 + 1)
            .read_to_end(&mut data)
            .map_err(|_| FAILED)?;
        if data.len() > CHUNK {
            return Err(FAILED);
        }
        client
            .post(format!("http://{}/input", worker.address))
            .header("Authorization", auth)
            .header("traceparent", &parent)
            .send(&data)
    } else {
        let query = req.url().split_once('?').map_or("", |(_, q)| q);
        client
            .get(format!("http://{}/output?{query}", worker.address))
            .header("Authorization", auth)
            .header("traceparent", &parent)
            .call()
    }
    .map_err(|_| FAILED)?;
    let status = response.status().as_u16();
    let mut body = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(256 << 10)
        .read_to_end(&mut body)
        .map_err(|_| FAILED)?;
    Ok(add(
        Response::from_data(body).with_status_code(status),
        "Content-Type",
        if status == 200 {
            "application/json"
        } else {
            "text/plain; charset=utf-8"
        },
    ))
}
pub(in crate::gateway) fn terminal_socket(g: &mut Gateway, request: Request, call: &Call) {
    if call.caller == Caller::Browser
        && unique_header(&request, "Origin")
            .ok()
            .flatten()
            .is_none_or(str::is_empty)
    {
        return call.finish(request, Err((403, "origin required")));
    }
    let worker = match record(g, call) {
        Ok(worker) => worker,
        Err(e) => return call.finish(request, Err(e)),
    };
    let since = call.arg("since").and_then(|s| s.parse().ok()).unwrap_or(0);
    let hash = call.hash;
    let peer = call.peer.clone();
    std::thread::spawn(move || {
        let Ok(connection) = socket::connect(&worker, since) else {
            return http::respond(request, error(502, "session unavailable"));
        };
        let _ = socket::relay(request, connection, hash, peer);
    });
}
