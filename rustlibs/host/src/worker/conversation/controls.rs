use super::*;

pub(in crate::gateway) fn valid_config(p: &Value) -> bool {
    let key = field(p, "key");
    let value = &p["value"];
    (1..=128).contains(&key.len())
        && key != "$start"
        && (value.is_boolean() || value.is_string())
        && value.to_string().len() <= 4096
}
fn body(req: &mut Request, path: &str) -> Api<Value> {
    let mut bytes = Vec::new();
    let limit = if path == "/conversation/cancel" {
        4096
    } else if path == "/exec/script" {
        7 << 20
    } else {
        1 << 20
    };
    req.as_reader()
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| BAD)?;
    if bytes.len() > limit as usize {
        return Err(BAD);
    }
    if bytes.iter().all(u8::is_ascii_whitespace)
        && matches!(path, "/conversation/cancel" | "/restart" | "/stop")
    {
        return Ok(json!({}));
    }
    let p: Value = serde_json::from_slice(&bytes).map_err(|_| BAD)?;
    if !p.is_object() {
        return Err(BAD);
    }
    Ok(p)
}
pub(super) fn fields(p: &Value, names: &[&str]) -> Api<()> {
    if p.as_object()
        .is_some_and(|o| o.keys().all(|k| names.contains(&k.as_str())))
    {
        Ok(())
    } else {
        Err(BAD)
    }
}
impl Chat<'_> {
    pub(super) fn http(&mut self, mut req: Request) {
        if req.headers().iter().any(|h| h.field.equiv("Origin")) {
            return fail(req, 403, "worker does not accept browser origins");
        }
        if !self.endpoint.authorized(&req) {
            return fail(req, 401, "unauthorized");
        }
        let path = req.url().split('?').next().unwrap().to_owned();
        let method = req.method().as_str().to_owned();
        if matches!(method.as_str(), "GET" | "HEAD") {
            match path.as_str() {
                "/conversation" => self.log.serve(req, self.home),
                "/state" => reply(
                    req,
                    json!({"running":true,"exit_code":-1,"restarting":false,"interactive":false,"rows":0,"columns":0}),
                ),
                "/attach" => fail(req, 409, "session has no terminal attachment"),
                _ => {
                    if let Some(hash) = path.strip_prefix("/blobs/").and_then(blobs::sha) {
                        match blobs::load(&self.endpoint.dir, &hash) {
                            Ok(data) => {
                                if req.respond(blobs::response(data)).is_err() {
                                    failure("worker.http.write", 500, "");
                                }
                            }
                            Err(_) => fail(req, 404, "blob not found"),
                        }
                    } else {
                        fail(req, 404, "404 page not found")
                    }
                }
            }
            return;
        }
        if method == "POST" && path == "/conversation/blobs" {
            match blobs::receive(&mut req)
                .and_then(|b| blobs::save(self.log.db, &self.endpoint.dir, &b))
            {
                Ok(v) => reply(req, v),
                Err((s, msg)) => fail(req, s, msg),
            }
            return;
        }
        let p = if method == "DELETE" || path.ends_with("/steer") {
            json!({})
        } else {
            match body(&mut req, &path) {
                Ok(v) => v,
                Err((s, msg)) => return fail(req, s, msg),
            }
        };
        if method == "POST" && matches!(path.as_str(), "/exec" | "/exec/ask") {
            return self.exec_command(req, p, path == "/exec/ask");
        }
        if method == "POST"
            && matches!(path.as_str(), "/exec/script" | "/exec/start" | "/exec/done")
        {
            return match self.exec_log(&path, &p, header(&req, "traceparent")) {
                Ok(value) => reply(req, value),
                Err((status, message)) => {
                    failure("worker.exec", status.into(), header(&req, "traceparent"));
                    fail(req, status, message);
                }
            };
        }
        if method == "POST" && path == "/conversation/config" {
            if fields(&p, &["key", "value"]).is_err() {
                return fail(req, 400, "invalid request");
            }
            if !valid_config(&p) {
                return fail(req, 400, "valid key and value are required");
            }
            if self
                .agent
                .as_ref()
                .is_some_and(|a| a.permission.local(field(&p, "key"), &p["value"]))
            {
                if self.save_config(&p).is_ok() {
                    reply(req, json!({"accepted":true}));
                } else {
                    fail(req, 409, "could not set config");
                }
                return;
            }
            if let Some(agent) = &mut self.agent {
                let (method, params) = agent.config_call(field(&p, "key"), &p["value"]);
                match agent.request(method, params) {
                    Ok(id) => {
                        self.config
                            .insert(id, (req, p, Instant::now() + Duration::from_secs(30)));
                    }
                    Err(_) => fail(req, 409, "could not set config"),
                }
            } else if self.fixture.is_empty() && self.save_config(&p).is_ok() {
                reply(req, json!({"accepted":true}));
            } else {
                fail(req, 409, "could not set config");
            }
            return;
        }
        if method == "PATCH"
            && path == "/conversation/goal"
            && p["action"] == "pause"
            && self.goal_rpc()
            && fields(&p, &["action", "objective", "checks", "limits"]).is_ok()
        {
            if self.pause.is_some() {
                return fail(req, 409, "session unavailable");
            }
            let agent = self.agent.as_mut().unwrap();
            match agent.request(
                "_session/goal",
                json!({"sessionId":agent.session,"action":"pause"}),
            ) {
                Ok(id) => self.pause = Some((id, req, Instant::now() + Duration::from_secs(10))),
                Err(_) => {
                    failure("acp.goal_pause", 500, "");
                    fail(req, 409, "session unavailable");
                }
            }
            return;
        }
        match self.action(&req, &method, &path, &p) {
            Ok(value)
                if method == "POST"
                    && path == "/conversation/prompt"
                    && self.steer_wait.is_none()
                    && value["queued"].as_str().is_some_and(|key| {
                        key.starts_with("crew-followup-")
                            && self
                                .steer
                                .as_ref()
                                .is_some_and(|(_, item)| item["queueId"] == key)
                    }) =>
            {
                let key = value["queued"].as_str().unwrap_or_default().to_owned();
                self.steer_wait = Some((req, key, Instant::now() + Duration::from_secs(19)));
            }
            Ok(v) => reply(req, v),
            Err((s, msg)) if s < 300 => respond(req, s, "text/plain", msg.into()),
            Err((s, msg)) => fail(req, s, msg),
        }
    }
    pub(super) fn save_config(&mut self, p: &Value) -> Result<()> {
        let patch = json!({(field(p,"key")):&p["value"]});
        execute(self.log.db,DB_EXEC,&[b"UPDATE sessions SET wanted_config=json_patch(wanted_config,?) WHERE id=? AND node_id=(SELECT node_id FROM local_node WHERE id=1) AND archived_at=0",&text_param(&patch.to_string()),&text_param(&self.log.id)])?;
        if let Some(agent) = self.agent.as_mut() {
            let key = field(p, "key");
            if key == agent.permission.key {
                agent.permission.select(key, &p["value"]);
                let setting = format!("permission_mode.{}", field(&self.launch.session, "harness"));
                if execute(self.log.db,DB_EXEC,&[b"INSERT INTO mesh_settings(key,value) VALUES (?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",&text_param(&setting),&text_param(field(p,"value"))]).is_err(){failure("worker.remember_permissions",500,"")}
            }
            agent.snapshot(&mut self.log)?;
        }
        Ok(())
    }
    fn action(&mut self, req: &Request, method: &str, path: &str, p: &Value) -> Api<Value> {
        let parts: Vec<_> = path.split('/').skip(1).collect();
        match (method, parts.as_slice()) {
            ("POST", ["stop"]) => {
                self.pause_goal("chat stopped").map_err(|_| FAILED)?;
                self.endpoint.stop.store(true, Ordering::Release);
                return Ok(json!({"stopped":true}));
            }
            ("POST", ["restart"]) => {
                let key = header(req, "Idempotency-Key");
                if !valid_operation_id(key) {
                    return Err((400, "restart requires a valid Idempotency-Key"));
                }
                if !self.restarts.iter().any(|s| s == key) {
                    if query(req.url(), "when").as_deref() == Some("idle") && !self.idle() {
                        publish_private(&self.endpoint.dir.join("restart_pending"), b"")
                            .map_err(|_| FAILED)?;
                        self.deferred = Some(key.into());
                        return Ok(json!({"deferred":true}));
                    }
                    self.restart(key)
                        .map_err(|_| (409, "could not restart session"))?;
                }
                return Ok(json!({"restarted":true}));
            }
            ("POST", ["conversation", "prompt"]) => {
                return self.submit(req, p, false);
            }
            ("POST", ["conversation", "prompt", "images"]) => {
                return self.submit(req, p, true);
            }
            ("DELETE" | "PATCH", ["conversation", "queue", key])
            | ("POST", ["conversation", "queue", key, "steer"]) => {
                fields(p, &["text"])?;
                return self.queue(key, method, p);
            }
            ("POST", ["conversation", "cancel"]) => {
                let child = field(p, "subagent");
                if !child.is_empty() {
                    if child == self.session
                        || child.starts_with("tool:")
                        || !self
                            .agent
                            .as_ref()
                            .is_some_and(|a| a.children.get(child) == Some(&true))
                    {
                        return Err((400, "subagent cannot be cancelled"));
                    }
                    self.agent
                        .as_ref()
                        .ok_or(FAILED)?
                        .cancel(child)
                        .map_err(|_| (409, "could not cancel subagent"))?;
                } else {
                    self.cancel().map_err(|_| (409, "could not cancel turn"))?;
                }
                return Ok(json!({"cancelled":true}));
            }
            ("DELETE", ["conversation", "crew-attempts", attempt]) => {
                if !prompt::is_crew_attempt(attempt) {
                    return Err((400, "invalid crew attempt"));
                }
                if self.current.as_ref().is_some_and(|(_, key)| key == attempt) {
                    self.cancel().map_err(|_| FAILED)?;
                    return Err((202, ""));
                }
                if self.log.queue.iter().any(|v| v["queueId"] == *attempt) {
                    self.queue(attempt, "DELETE", p)?;
                } else if !self.log.seen(attempt).map_err(|_| FAILED)? {
                    self.log
                        .append(
                            "dequeued_prompt",
                            json!({"queueId":attempt,"reason":"removed"}),
                        )
                        .map_err(|_| FAILED)?;
                }
                return Err((204, ""));
            }
            ("POST", ["conversation", kind @ ("permission" | "elicitation")]) => {
                self.answer(kind, p)?
            }
            ("POST" | "PATCH" | "DELETE", ["conversation", "goal"]) => self.goal(method, p)?,
            ("POST", ["conversation", "show"]) => {
                let block = show(&self.endpoint.dir, p)?;
                self.log.append("rich_block", block).map_err(|_| FAILED)?;
                return Ok(json!({"seq":self.log.seq}));
            }
            ("POST", ["conversation", "revert"]) => return self.revert(p),
            _ => return Err((404, "404 page not found")),
        }
        Ok(json!({"accepted":true}))
    }
    fn revert(&mut self, p: &Value) -> Api<Value> {
        fields(p, &["turn"])?;
        if self.fixture == "1" {
            return Err((409, "session has no working directory"));
        }
        if self.current.is_some() || self.log.fold.state.status() != "idle" {
            return Err((409, "a turn is running"));
        }
        let turn = p["turn"].as_i64().unwrap_or_default();
        let mut n = 0;
        let mut echo = false;
        let mut tools: Vec<Value> = Vec::new();
        let mut calls = BTreeMap::new();
        for entry in self.log.snapshot().map_err(|_| FAILED)? {
            let kind = field(&entry, "kind");
            if kind == "prompt" || kind == "user_message_chunk" && !echo {
                n += 1;
            }
            echo = matches!(kind, "prompt" | "user_message_chunk");
            if !matches!(kind, "tool_call" | "tool_call_update") {
                continue;
            }
            let p = &entry["payload"];
            let key = (
                field(p, "_subagent").to_owned(),
                field(p, "toolCallId").to_owned(),
            );
            if let Some(&i) = calls.get(&key) {
                let prev: &mut Value = &mut tools[i];
                if p["_codeModeRefused"] == true {
                    *prev = Value::Null;
                    continue;
                }
                if kind == "tool_call_update" {
                    if let (Some(previous), Some(fields)) = (prev.as_object_mut(), p.as_object()) {
                        previous.extend(fields.clone());
                    }
                    continue;
                }
                calls.remove(&key);
            }
            if n == turn && p["_codeModeRefused"] != true {
                if !key.1.is_empty() {
                    calls.insert(key, tools.len());
                }
                tools.push(p.clone());
            }
        }
        let mut changes: Vec<(PathBuf, Option<String>, String)> = Vec::new();
        for tool in &tools {
            for block in tool["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|b| b["type"] == "diff" && !field(b, "path").is_empty())
            {
                let after = if block["newTextFromInput"] == true {
                    &tool["rawInput"]["content"]
                } else {
                    &block["newText"]
                };
                let after = after
                    .as_str()
                    .ok_or((409, "the change is missing its new text"))?;
                let path = terminal::resolve(&self.launch.directory, field(block, "path"))
                    .map_err(|_| (400, "path is outside the working directory"))?;
                if let Some(change) = changes.iter_mut().find(|c| c.0 == path) {
                    change.2 = after.into();
                } else {
                    changes.push((
                        path,
                        block["oldText"].as_str().map(str::to_owned),
                        after.into(),
                    ));
                }
            }
        }
        if turn < 1 || turn > n {
            return Err((400, "unknown turn"));
        }
        if changes.is_empty() {
            return Err((409, "this turn changed no files"));
        }
        for (path, _, expected) in &changes {
            if !path.is_file() || fs::read_to_string(path).as_ref().ok() != Some(expected) {
                return Err((409, "file changed since this turn"));
            }
        }
        for (i, (path, before, _)) in changes.iter().enumerate().rev() {
            let result = match before {
                Some(s) => terminal::replace(path, s.as_bytes()),
                None => fs::remove_file(path).map_err(Into::into),
            };
            if result.is_err() {
                for (completed, _, after) in &changes[i + 1..] {
                    if terminal::replace(completed, after.as_bytes()).is_err() {
                        failure("acp.revert_rollback", 500, "");
                    }
                }
                return Err((500, "could not revert file"));
            }
        }
        Ok(json!({"reverted":changes.len()}))
    }
}
// validBlock: the card's fields and limits (RichBlock.Valid), before its attachments are checked.
// The gateway's show tool checks a card with it before uploading anything.
pub(in crate::gateway) fn valid_block(p: &Value) -> Api<Value> {
    fields(p, &["title", "markdown", "table", "image", "html"])?;
    let mut block = p.clone();
    let title = field(p, "title").trim();
    if !(1..=200).contains(&title.chars().count()) {
        return Err((400, "a title of 1 to 200 characters is required"));
    }
    block["title"] = json!(title);
    let md = field(p, "markdown");
    if md.len() > 32 << 10 {
        return Err((400, "markdown holds at most 32 KiB"));
    }
    if md.is_empty() && p["table"].is_null() && p["image"].is_null() && p["html"].is_null() {
        return Err((400, "show needs markdown, a table, an image or HTML"));
    }
    if !p["html"].is_null() {
        let html = &p["html"];
        fields(html, &["blob", "title", "height"])?;
        if field(html, "title").trim() != title {
            return Err((400, "HTML title must match the card title"));
        }
        if !(80..=2000).contains(&html["height"].as_i64().unwrap_or_default()) {
            return Err((400, "HTML height must be 80 to 2000 CSS pixels"));
        }
        block["html"]["title"] = json!(title);
    }
    if !p["table"].is_null() {
        let table = &p["table"];
        fields(table, &["columns", "rows"])?;
        let cols = table["columns"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let rows = table["rows"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        if !(1..=12).contains(&cols.len()) || rows.len() > 100 {
            return Err((400, "a table has 1 to 12 columns and at most 100 rows"));
        }
        for row in std::iter::once(&table["columns"]).chain(rows) {
            let cells = row.as_array().ok_or(BAD)?;
            if cells.len() > cols.len() {
                return Err((400, "a row has more cells than the table has columns"));
            }
            if cells
                .iter()
                .any(|c| c.as_str().is_none_or(|v| v.len() > 500))
            {
                return Err((400, "a cell holds at most 500 bytes"));
            }
        }
    }
    Ok(block)
}

fn show(dir: &Path, p: &Value) -> Api<Value> {
    let mut block = valid_block(p)?;
    for key in ["image", "html"] {
        if p[key].is_null() {
            continue;
        }
        let reference = field(&p[key], "blob");
        if key == "image" {
            fields(&p[key], &["blob", "mime"])?;
        }
        let invalid = if key == "html" {
            (400, "invalid HTML blob reference")
        } else {
            (400, "image not found in this chat")
        };
        let hash = match reference.strip_prefix("sha256:") {
            Some(v) => v,
            None if key == "image" => reference,
            None => return Err(invalid),
        };
        let sha = blobs::sha(hash).ok_or(invalid)?;
        let data = blobs::load(dir, &sha);
        if key == "html" {
            if !data.is_ok_and(|v| {
                !v.is_empty() && v.len() <= 512 << 10 && std::str::from_utf8(&v).is_ok()
            }) {
                return Err((400, "invalid HTML blob in this chat"));
            }
        } else {
            data.map_err(|_| invalid)?;
        }
        block[key]["blob"] = json!(format!("sha256:{sha}"));
    }
    Ok(block)
}
