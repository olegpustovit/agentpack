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
fn fields(p: &Value, names: &[&str]) -> Api<()> {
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
                "/conversation" => self.log.serve(req),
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
        if method == "POST" && path == "/conversation/config" {
            if fields(&p, &["key", "value"]).is_err() {
                return fail(req, 400, "invalid request");
            }
            if !valid_config(&p) {
                return fail(req, 400, "valid key and value are required");
            }
            if let Some(agent) = &mut self.agent {
                let (method, params) = if p["key"] == "mode" {
                    (
                        "session/set_mode",
                        json!({"sessionId":agent.session,"modeId":p["value"]}),
                    )
                } else {
                    (
                        "session/set_config_option",
                        json!({"sessionId":agent.session,"configId":p["key"],"value":p["value"]}),
                    )
                };
                match agent.request(method, params) {
                    Ok(id) => {
                        self.config.insert(id, (req, p));
                    }
                    Err(_) => fail(req, 409, "could not set config"),
                }
            } else if self.save_config(&p).is_ok() {
                reply(req, json!({"accepted":true}));
            } else {
                fail(req, 409, "could not set config");
            }
            return;
        }
        match self.action(&req, &method, &path, &p) {
            Ok(v) => reply(req, v),
            Err((s, msg)) if s < 300 => respond(req, s, "text/plain", msg.into()),
            Err((s, msg)) => fail(req, s, msg),
        }
    }
    pub(super) fn save_config(&mut self, p: &Value) -> Result<()> {
        let patch = json!({(field(p,"key")):&p["value"]});
        execute(self.log.db,DB_EXEC,&[b"UPDATE sessions SET wanted_config=json_patch(wanted_config,?) WHERE id=? AND node_id=(SELECT node_id FROM local_node WHERE id=1) AND archived_at=0",&text_param(&patch.to_string()),&text_param(&self.log.id)])?;
        Ok(())
    }
    fn action(&mut self, req: &Request, method: &str, path: &str, p: &Value) -> Api<Value> {
        let parts: Vec<_> = path.split('/').skip(1).collect();
        match (method, parts.as_slice()) {
            ("POST", ["stop"]) => {
                self.endpoint.stop.store(true, Ordering::Release);
                return Ok(json!({"stopped":true}));
            }
            ("POST", ["restart"]) => {
                let key = header(req, "Idempotency-Key");
                if !valid_operation(key) {
                    return Err((400, "restart requires a valid Idempotency-Key"));
                }
                if !self.restarts.iter().any(|s| s == key) {
                    if self.current.is_some() {
                        self.cancel().map_err(|_| FAILED)?;
                        self.current = None;
                        self.log
                            .append("turn_end", json!({"stopReason":"cancelled"}))
                            .map_err(|_| FAILED)?;
                    }
                    self.connect()
                        .map_err(|_| (409, "could not restart session"))?;
                    if self.restarts.len() == 64 {
                        self.restarts.pop_front();
                    }
                    self.restarts.push_back(key.into());
                }
                return Ok(json!({"restarted":true}));
            }
            ("POST", ["conversation", "prompt"]) => {
                fields(p, &["text", "image", "resource_link", "steer"])?;
                return self.submit(req, p, false);
            }
            ("POST", ["conversation", "prompt", "images"]) => {
                fields(p, &["text", "images", "steer"])?;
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
                    let mut known = false;
                    bound_rows(self.log.db,DB_PREPARE,b"SELECT 1 FROM conversation_events WHERE session_id=? AND json_extract(body,'$.payload._subagent')=? LIMIT 1",&[&text_param(&self.log.id),&text_param(child)],1,|r|{known=take_integer(r)?==1;Ok(())}).map_err(|_|FAILED)?;
                    if !known || child == self.session {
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
                if !attempt
                    .strip_prefix("crew-")
                    .is_some_and(|s| blobs::sha(s).as_deref() == Some(s))
                {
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
    fn answer(&mut self, kind: &str, p: &Value) -> Api<()> {
        let permission = kind == "permission";
        let key = if permission {
            fields(p, &["request_id", "option_id"])?;
            field(p, "request_id")
        } else {
            fields(p, &["elicitation_id", "value"])?;
            field(p, "elicitation_id")
        };
        if key.is_empty() || permission && field(p, "option_id").is_empty() {
            return Err((
                400,
                if permission {
                    "request_id and option_id are required"
                } else {
                    "elicitation_id is required"
                },
            ));
        }
        let stale = (
            409,
            if permission {
                "This request is no longer waiting for an answer."
            } else {
                "could not answer elicitation"
            },
        );
        let (id, question) = self.pending.get(key).ok_or(stale)?;
        if permission != question["toolCall"].is_object() {
            return Err(stale);
        }
        let (outcome, entry, payload) = if permission {
            let option = field(p, "option_id");
            if !question["options"]
                .as_array()
                .is_some_and(|a| a.iter().any(|o| o["optionId"] == option))
            {
                return Err(stale);
            }
            (
                json!({"outcome":{"outcome":"selected","optionId":option}}),
                "permission_result",
                json!({"requestId":key,"optionId":option}),
            )
        } else {
            let value = field(p, "value");
            let form = question["requestedSchema"]["properties"].as_object();
            let name = form
                .filter(|o| o.len() == 1)
                .and_then(|o| o.keys().next())
                .map(String::as_str)
                .unwrap_or("value");
            let content = serde_json::from_str::<Value>(value)
                .ok()
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({(name):value}));
            let result = if question["url"].is_string() {
                json!({"action":if value=="decline"{"decline"}else{"accept"}})
            } else {
                json!({"action":"accept","content":content})
            };
            (
                result,
                "elicitation_result",
                json!({"elicitationId":key,"value":value}),
            )
        };
        self.agent
            .as_ref()
            .ok_or(stale)?
            .answer(id, outcome)
            .map_err(|_| stale)?;
        self.pending.remove(key);
        self.log.append(entry, payload).map_err(|_| FAILED)
    }
    fn goal(&mut self, method: &str, p: &Value) -> Api<()> {
        fields(p, &["action", "objective", "checks", "limits"])?;
        let action = field(p, "action");
        if !matches!(action, "" | "pause" | "resume") {
            return Err((400, "action must be pause or resume"));
        }
        let time = now() / 1_000_000;
        let objective = field(p, "objective").trim();
        if (method == "POST" || p.get("objective").is_some()) && objective.is_empty() {
            return Err((400, "objective is required"));
        }
        let mut g = if method == "POST" {
            json!({"engine":"gateway","state":"active","started_at":time,"resumed_at":time,"active_ms":0,"turns":0})
        } else {
            self.log.goal.clone()
        };
        if g.is_null() {
            return Err((404, "no goal is set"));
        }
        if !objective.is_empty() {
            g["objective"] = json!(objective);
        }
        if p.get("checks").is_some() {
            g["checks"] = json!(field(p, "checks").trim());
        }
        if !p["limits"].is_null() {
            fields(&p["limits"], &["turns", "minutes", "cost_usd", "tokens"])?;
            if p["limits"]
                .as_object()
                .unwrap()
                .values()
                .any(|v| !v.is_number())
            {
                return Err(BAD);
            }
            g["limits"] = p["limits"].clone();
        }
        if method == "DELETE" {
            g["state"] = json!("cleared");
        } else if action == "pause" {
            park(&mut g, "paused", time);
        } else if action == "resume" || method == "POST" {
            g["state"] = json!("active");
            g["resumed_at"] = json!(time);
            self.cancelled = false;
            self.goal_idle = 0;
            self.goal_blocked = 0;
        }
        g["updated_at"] = json!(time);
        self.log.append("goal_update", g).map_err(|_| FAILED)
    }
    pub(super) fn pause_goal(&mut self) -> Result<()> {
        if self.log.goal["state"] == "active" {
            let mut goal = self.log.goal.clone();
            park(&mut goal, "paused", now() / 1_000_000);
            self.log.append("goal_update", goal)?;
        }
        Ok(())
    }
    pub(super) fn finish_goal(&mut self) -> Result<()> {
        let mut g = self.log.goal.clone();
        if g["state"] != "active" || g["engine"] != "gateway" {
            return Ok(());
        }
        let now = now() / 1_000_000;
        let turns = g["turns"].as_i64().unwrap_or_default() + 1;
        g["turns"] = json!(turns);
        g["updated_at"] = json!(now);
        let text = self.last.to_lowercase();
        let verdict = text
            .lines()
            .rev()
            .find_map(|s| s.trim().strip_prefix("goal:"))
            .unwrap_or_default()
            .trim();
        if self.used_tools {
            self.goal_idle = 0;
        } else {
            self.goal_idle += 1;
        }
        if verdict.starts_with("blocked") {
            self.goal_blocked += 1;
        } else {
            self.goal_blocked = 0;
        }
        let limits = &g["limits"];
        let elapsed = now - g["resumed_at"].as_i64().unwrap_or(now)
            + g["active_ms"].as_i64().unwrap_or_default();
        let state = if verdict == "met" {
            "met"
        } else if self.goal_idle >= 3 || self.goal_blocked >= 3 {
            "blocked"
        } else if limits["turns"]
            .as_i64()
            .is_some_and(|n| n > 0 && turns >= n)
            || limits["minutes"]
                .as_f64()
                .is_some_and(|n| n > 0. && elapsed as f64 >= n * 60000.)
        {
            "limited"
        } else {
            "active"
        };
        if state != "active" {
            park(&mut g, state, now);
        }
        self.log.append("goal_update", g)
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
        let mut changes: BTreeMap<PathBuf, (Option<String>, String)> = BTreeMap::new();
        let mut refusal = None;
        state::scan_bound_rows(
            self.log.db,
            DB_PREPARE,
            b"SELECT body FROM conversation_events WHERE session_id=? ORDER BY seq",
            &[&text_param(&self.log.id)],
            1,
            (4 << 20) + 64,
            |row| {
                let entry: Value =
                    serde_json::from_str(&state::db_string(row)?).map_err(|_| "invalid event")?;
                let kind = field(&entry, "kind");
                if kind == "prompt" || kind == "user_message_chunk" && !echo {
                    n += 1;
                }
                echo = matches!(kind, "prompt" | "user_message_chunk");
                if n == turn && matches!(kind, "tool_call" | "tool_call_update") {
                    for block in entry["payload"]["content"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|b| b["type"] == "diff")
                    {
                        let Some(after) = block["newText"].as_str() else {
                            refusal = Some((409, "the change is missing its new text"));
                            return Ok(false);
                        };
                        let Ok(path) =
                            terminal::resolve(&self.launch.directory, field(block, "path"))
                        else {
                            refusal = Some((400, "path is outside the working directory"));
                            return Ok(false);
                        };
                        changes
                            .entry(path)
                            .or_insert_with(|| {
                                (block["oldText"].as_str().map(str::to_owned), String::new())
                            })
                            .1 = after.into();
                    }
                }
                Ok(true)
            },
        )
        .map_err(|_| FAILED)?;
        if let Some(err) = refusal {
            return Err(err);
        }
        if turn < 1 || turn > n {
            return Err((400, "unknown turn"));
        }
        if changes.is_empty() {
            return Err((409, "this turn changed no files"));
        }
        for (path, (_, expected)) in &changes {
            if !path.is_file() || fs::read_to_string(path).as_ref().ok() != Some(expected) {
                return Err((409, "file changed since this turn"));
            }
        }
        for (path, (before, _)) in &changes {
            match before {
                Some(s) => terminal::replace(path, s.as_bytes())
                    .map_err(|_| (500, "could not revert file"))?,
                None => fs::remove_file(path).map_err(|_| (500, "could not revert file"))?,
            }
        }
        Ok(json!({"reverted":changes.len()}))
    }
}
fn park(goal: &mut Value, state: &str, time: i64) {
    if goal["state"] == "active" {
        goal["active_ms"] = json!(
            goal["active_ms"].as_i64().unwrap_or_default()
                + (time - goal["resumed_at"].as_i64().unwrap_or(time)).max(0)
        );
    }
    goal["state"] = json!(state);
    goal["updated_at"] = json!(time);
    goal["resumed_at"] = json!(0);
}
fn show(dir: &Path, p: &Value) -> Api<Value> {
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
