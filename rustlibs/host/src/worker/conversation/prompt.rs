use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use regex_lite::Regex;
use std::sync::LazyLock;

const NETWORK_RETRY: [u64; 3] = [30, 120, 480];
static LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\W*(api error|error|stream disconnected|request failed|connection error)\b.*\b(connection|network|econnreset|econnrefused|enotfound|eai_again|etimedout|enetunreach|fetch failed|error sending request|timed out|disconnected|socket hang up|unreachable)").unwrap()
});
static ERROR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(connection (error|refused|reset)|econnreset|econnrefused|enotfound|eai_again|etimedout|enetunreach|fetch failed|error sending request|stream disconnected|network is unreachable|socket hang up)\b").unwrap()
});
fn oversized_history(message: &str) -> bool {
    static INPUT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"input\[\d+\]\.(arguments|input)\b").unwrap());
    message.contains("1048576")
        && (message.contains("string_above_max_length") || message.contains("string too long"))
        && INPUT.is_match(message)
}
fn network_drop(reply: &str, error: &str) -> bool {
    let last = reply.trim().rsplit('\n').next().unwrap_or_default();
    last.len() < 400 && LINE.is_match(last) || ERROR.is_match(error)
}
const EMPTY: Error = (400, "text or image is required");
const REJECTED: Error = (409, "could not send prompt");
pub(in crate::gateway) const MAX_IMAGES: usize = 32;

pub(in crate::gateway) fn image_name(name: &str) -> String {
    let clean = name
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>();
    match clean.trim() {
        "" | "." | ".." => "attachment".into(),
        name => name.into(),
    }
}

pub(super) fn is_crew_attempt(key: &str) -> bool {
    key.strip_prefix("crew-").is_some_and(|s| {
        s.len() == 64
            && s.bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
    })
}

fn attachment(input: &Value, key: &str) -> Api<Value> {
    let sha = blobs::sha(field(input, "sha")).ok_or((
        400,
        match key {
            "image" => "invalid image sha",
            "resource_link" => "invalid resource link sha",
            _ => "invalid image",
        },
    ))?;
    let mut image = json!({"blob":format!("sha256:{sha}")});
    for dim in ["width", "height"] {
        if let Some(n) = input[dim].as_i64() {
            if n > 0 {
                image[dim] = json!(n);
            } else if n < 0 && key == "images" {
                return Err((400, "invalid image"));
            }
        }
    }
    if key != "image" {
        image["name"] = json!(image_name(field(input, "name")));
    }
    Ok(image)
}
pub(in crate::gateway) fn parse(p: &Value, images: bool, key: &str) -> Api<Value> {
    if images {
        controls::fields(p, &["text", "images", "steer"])?;
    } else {
        controls::fields(p, &["text", "image", "resource_link", "steer"])?;
    }
    if p.get("text")
        .is_some_and(|s| !s.is_string() && !s.is_null())
        || p.get("steer")
            .is_some_and(|v| !v.is_boolean() && !v.is_null())
    {
        return Err(BAD);
    }
    let mut item = json!({});
    let text = field(p, "text").trim();
    if !text.is_empty() {
        item["text"] = json!({"text":text});
    }
    if images {
        let list = p["images"]
            .as_array()
            .ok_or((400, "images must be an array"))?;
        if list.len() > MAX_IMAGES {
            return Err((400, "too many images"));
        }
        if !list.is_empty() {
            item["images"] = Value::Array(
                list.iter()
                    .map(|v| attachment(v, "images"))
                    .collect::<Api<Vec<_>>>()?,
            );
        }
    } else {
        if !p["image"].is_null() && !p["resource_link"].is_null() {
            return Err((400, "choose an image or a resource link"));
        }
        if !field(&p["image"], "sha").is_empty() {
            item["image"] = attachment(&p["image"], "image")?;
        }
        if !p["resource_link"].is_null() {
            item["resource_link"] = attachment(&p["resource_link"], "resource_link")?;
        }
    }
    if item == json!({}) {
        return Err(EMPTY);
    }
    if !key.is_empty() {
        if !valid_operation_id(key) {
            return Err((400, "invalid Idempotency-Key"));
        }
        item["queueId"] = json!(key);
    }
    if p["steer"] == true && !is_crew_attempt(key) {
        item["steer"] = json!(true);
    }
    Ok(item)
}
pub(in crate::gateway) fn title(item: &Value) -> String {
    let mut text = field(&item["text"], "text");
    if text.starts_with("[agentpack ") {
        if let Some((_, body)) = text.split_once("\n---\n") {
            text = body;
        }
    }
    if let Some(goal) = text.trim().strip_prefix("/goal ") {
        text = goal.split_once(". Done when:").map_or(goal, |(s, _)| s);
    }
    let title = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.chars().count() > 80 {
        title.chars().take(79).chain(['…']).collect()
    } else {
        title
    }
}
impl Chat<'_> {
    pub(super) fn submit(&mut self, req: &Request, p: &Value, images: bool) -> Api<Value> {
        let mut item = parse(p, images, header(req, "Idempotency-Key"))?;
        if let Ok(from) = serde_json::from_str::<Value>(header(req, "X-Agentpack-From")) {
            if !field(&from, "task").is_empty() && !field(&from, "session").is_empty() {
                item["from"] = from;
            }
        }
        if let Ok(mentions) =
            serde_json::from_str::<Vec<Value>>(header(req, "X-Agentpack-Mentions"))
        {
            if item["from"].is_null() {
                item["mentions"] = json!(
                    mentions
                        .into_iter()
                        .filter(|m| !field(m, "id").is_empty() && !field(m, "name").is_empty())
                        .collect::<Vec<_>>()
                );
            }
        }

        let mut key = field(&item, "queueId").to_owned();
        if !key.is_empty() && self.log.seen(&key).map_err(|_| FAILED)? {
            return Ok(
                json!({"accepted":true,"queued":key,"delivered":!self.log.queue.iter().any(|q|q["queueId"]==key)}),
            );
        }
        if self.fixture == "1" {
            return Err(REJECTED);
        }
        if !self.idle_agent.sleeping && self.idle()
            && (self
                .endpoint
                .dir
                .join("restart_pending")
                .try_exists()
                .map_err(|_| FAILED)?
                || self.stale().unwrap_or_else(|_| {
                    failure("worker.environment_check", 500, "");
                    false
                }))
        {
            self.connect(None)
                .map_err(|_| (409, "could not restart session"))?;
        }
        self.due = None;
        self.retries = 0;
        if item["from"].is_null() && !field(&item["text"], "text").starts_with("/goal") {
            self.person_prompt().map_err(|_| FAILED)?;
        }
        if !item["from"].is_null()
            && !is_crew_attempt(&key)
            && self.agent.as_ref().is_some_and(|a| a.steering)
        {
            item["steer"] = json!(true);
        }
        if !item["from"].is_null() && self.log.fold.state.needs_you {
            item.as_object_mut().unwrap().remove("steer");
        }
        if self.current.is_none()
            && !self.idle_agent.sleeping
            && !self.log.fold.state.needs_you
            && self.log.queue.is_empty()
            && key.is_empty()
        {
            self.deliver(item).map_err(|_| REJECTED)?;
            return Ok(json!({"accepted":true}));
        }
        if key.is_empty() {
            key = token().map_err(|_| FAILED)?;
            item["queueId"] = json!(key);
        }
        self.log
            .append("queued_prompt", item.clone())
            .map_err(|_| FAILED)?;
        if item["steer"] == true {
            self.inject(item).map_err(|_| FAILED)?;
        }
        Ok(json!({"accepted":true,"queued":key,"delivered":false}))
    }
    fn blocks(&self, item: &mut Value) -> Result<Vec<Value>> {
        let mut blocks = Vec::new();
        let text = field(&item["text"], "text");
        if !text.is_empty() {
            let mut text = text.to_owned();
            if let Some(mentions) = item["mentions"].as_array() {
                for mention in mentions {
                    let name = field(mention, "name");
                    let example =
                        json!({"agent":mention["id"],"text":"Write the whole message here"});
                    text.push_str(&format!("\n\n[agentpack: @{name} in this message is the person's Crew agent {name:?}. To pass something to it, call agentpack tell_agent {example} with the whole message, resolving words like \"that\" from this chat, which {name} cannot see. Its answer appears in its Crew thread.]"));
                }
            }
            blocks.push(json!({"type":"text","text":text}));
        }
        let mut total = 0;
        for key in ["image", "images", "resource_link"] {
            if item[key].is_null() {
                continue;
            }
            let list = if key == "images" {
                item[key]
                    .as_array_mut()
                    .ok_or("invalid images")?
                    .as_mut_slice()
            } else {
                std::slice::from_mut(&mut item[key])
            };
            for image in list {
                let hash = field(image, "blob")
                    .strip_prefix("sha256:")
                    .ok_or("invalid blob")?;
                let data = blobs::load(&self.endpoint.dir, hash)?;
                total += data.len();
                if total > 100 << 20 {
                    return Err("attachment limit".into());
                }
                let mime = blobs::mime(&data);
                let is_image = mime.starts_with("image/");
                if key != "images" && !is_image {
                    return Err("invalid image".into());
                }
                if key == "image"
                    || key == "images"
                        && is_image
                        && self
                            .agent
                            .as_ref()
                            .is_some_and(|a| a.capabilities["promptCapabilities"]["image"] == true)
                {
                    blocks
                        .push(json!({"type":"image","mimeType":mime,"data":STANDARD.encode(data)}));
                    if key == "images" {
                        image["kind"] = json!("image");
                    }
                } else {
                    let uri = url::Url::from_file_path(self.endpoint.dir.join("blobs").join(hash))
                        .map_err(|_| "invalid path")?;
                    if !is_image {
                        image["kind"] = json!("file");
                        image["mime"] = json!(mime);
                        if self.launch.session["harness"] == "claude"
                            && matches!(mime, "application/pdf" | "text/plain")
                        {
                            blocks.push(json!({"type":"resource","resource":{"uri":uri.as_str(),"mimeType":mime,"blob":STANDARD.encode(data)}}));
                            continue;
                        }
                        blocks.push(json!({"type":"text","text":format!("Attached file: {}",image["name"])}));
                    } else if key == "images" {
                        image["kind"] = json!("resource_link");
                    }
                    blocks.push(json!({"type":"resource_link","uri":uri.as_str(),"name":image["name"],"mimeType":mime,"size":data.len()}));
                }
            }
        }
        if blocks.is_empty() {
            return Err("empty prompt".into());
        }
        Ok(blocks)
    }
    fn deliver(&mut self, mut item: Value) -> Result<()> {
        let key = field(&item, "queueId").to_owned();
        self.crew_from = self.log.seq;
        let mut blocks = match self.blocks(&mut item) {
            Ok(blocks) => blocks,
            Err(_) if !key.is_empty() => {
                failure("acp.deliver", 400, "");
                self.log
                    .append("dequeued_prompt", json!({"queueId":key,"reason":"removed"}))?;
                self.log.append(
                    "notice",
                    json!({"severity":"error","title":"A queued attachment is unavailable"}),
                )?;
                return self.crew_end(&key, true);
            }
            Err(e) => return Err(e),
        };
        if self.agent.is_some() {
            if let Some(context) = self.log.handoff_context()? {
                blocks.insert(0, json!({"type":"text","text":context}));
            }
        }
        item.as_object_mut()
            .ok_or("invalid prompt")?
            .remove("steer");
        self.log.append("prompt", item)?;
        self.sign_in_lost = false;
        self.last.clear();
        self.used_tools = false;
        self.cancelled = false;
        if let Some(agent) = self.agent.as_mut() {
            let mut params = json!({"sessionId":agent.session,"prompt":blocks});
            if let Some(relay) = &self.tools_relay {
                let meta = relay.begin(&key);
                if !meta.is_null() {
                    params["_meta"] = meta;
                }
            }
            let id = agent.request("session/prompt", params).inspect_err(|_| {
                if let Some(relay) = &self.tools_relay {
                    relay.revoke();
                }
            })?;
            self.current = Some((id, key));
        } else if self.fixture == "2" {
            for e in &self.replay {
                self.log.append(field(e, "kind"), e["payload"].clone())?;
            }
            self.log
                .append("turn_end", json!({"stopReason":"end_turn"}))?;
            self.crew_end(&key, false)?;
        } else {
            return Err("agent unavailable".into());
        }
        Ok(())
    }
    // Only the turn runner knows when this exact Crew attempt drained; the gateway reads its outcome from here.
    fn crew_end(&mut self, key: &str, failed: bool) -> Result<()> {
        if is_crew_attempt(key) {
            self.log.append(
                "crew_attempt_end",
                json!({"queueId":key,"after":self.crew_from,"failed":failed}),
            )?;
        }
        Ok(())
    }
    pub(super) fn inject(&mut self, mut item: Value) -> Result<()> {
        if self.current.is_none() || self.steer.is_some() {
            return Ok(());
        }
        if self.log.fold.state.needs_you && !item["from"].is_null() {
            return Ok(());
        }
        if !self.log.fold.state.needs_you
            && self
                .agent
                .as_ref()
                .is_some_and(|a| a.steering || a.prompt_steers)
        {
            let blocks = self.blocks(&mut item)?;
            let agent = self.agent.as_mut().unwrap();
            let id = if agent.prompt_steers {
                agent.request(
                    "session/prompt",
                    json!({"sessionId":agent.session,"prompt":blocks}),
                )?
            } else {
                agent.request("_session/steering",json!({"sessionId":agent.session,"prompt":blocks,"_meta":{"steering":{"idleBehavior":"promptRequired"}}}))?
            };
            self.steer = Some((id, item));
        } else if !field(&item, "queueId").starts_with("crew-followup-") {
            self.cancel()?;
        }
        Ok(())
    }
    pub(super) fn cancel(&mut self) -> Result<()> {
        self.due = None;
        self.cancelled = true;
        if let Some(relay) = &self.tools_relay {
            relay.revoke();
        }
        self.pause_goal("stopped by the user")?;
        if let Some(agent) = &self.agent {
            agent.cancel(&agent.session)?;
            if self.current.is_none()
                && !self.log.fold.in_turn
                && self.log.fold.state.status() == "working"
            {
                self.log.fold.settle.cancel();
            }
        }
        Ok(())
    }
    pub(super) fn queue(&mut self, key: &str, method: &str, p: &Value) -> Api<Value> {
        let mut item = self
            .log
            .queue
            .iter()
            .find(|q| q["queueId"] == key)
            .cloned()
            .ok_or((404, "prompt is not queued"))?;
        if method == "DELETE" {
            self.log
                .append("dequeued_prompt", json!({"queueId":key,"reason":"removed"}))
                .map_err(|_| FAILED)?;
            self.restore_goal().map_err(|_| FAILED)?;
        } else {
            if method == "POST" {
                if is_crew_attempt(key) {
                    return Err(FAILED);
                }
                item["steer"] = json!(true);
            } else {
                let text = field(p, "text").trim();
                if text.is_empty()
                    && item["images"].is_null()
                    && item["image"].is_null()
                    && item["resource_link"].is_null()
                {
                    return Err(EMPTY);
                }
                item["text"] = json!({"text":text});
            }
            self.log
                .append("queued_prompt", item.clone())
                .map_err(|_| FAILED)?;
            if method == "POST" {
                self.inject(item).map_err(|_| FAILED)?;
            }
        }
        Ok(json!({"accepted":true}))
    }
    pub(super) fn goal_wants_turn(&self) -> bool {
        self.log.goal["state"] == "active"
            && self.log.goal["engine"] == "gateway"
            && !self.cancelled
    }
    pub(super) fn drain(&mut self) -> Result<()> {
        if self.current.is_some()
            || self.steer.is_some()
            || self.log.fold.state.needs_you
            || self.fixture == "1"
            || self.idle_agent.sleeping
        {
            return Ok(());
        }
        if let Some(item) = self.log.queue.front().cloned() {
            self.due = None;
            self.deliver(item)?;
        } else if let Some(deadline) = self.due {
            if Instant::now() >= deadline {
                self.due = None;
                self.deliver(json!({"text":{"text":"The connection to your model service dropped and your last turn failed. Continue where you left off."}}))?;
            }
        } else if self.goal_wants_turn() {
            let mut text = format!(
                "Continue working toward this goal.\n\nGoal: {}",
                field(&self.log.goal, "objective")
            );
            let checks = field(&self.log.goal, "checks");
            if !checks.is_empty() {
                text.push_str(&format!("\nDone when: {checks}"));
            }
            text.push_str("\n\nBefore you stop, audit the work against the goal");
            if !checks.is_empty() {
                text.push_str(" and its done-when criteria");
            }
            text.push_str(r#": check what is actually finished and verified, not what you intended. If anything remains and you can do it, do it now instead of describing it.

End your reply with exactly one final line, and nothing after it:
GOAL: met
GOAL: continue
GOAL: blocked <reason>

Use "met" only when the audit shows the goal is fully achieved, "blocked" only when you cannot make progress without the user, and "continue" otherwise."#);
            self.deliver(json!({"text":{"text":text},"goal":true}))?;
        }
        Ok(())
    }
    pub(super) fn finish(&mut self, f: &Value) -> Result<()> {
        if let Some(relay) = &self.tools_relay {
            relay.revoke();
        }
        let key = self.current.take().map(|(_, key)| key).unwrap_or_default();
        let replacing = self.restored;
        self.restored = false;
        let mut end = f["result"].clone();
        if !end.is_object() {
            end = json!({"stopReason":"error"});
        }
        if self.cancelled {
            end["stopReason"] = json!("cancelled");
        }
        let error = &f["error"];
        let message = field(error, "message");
        let auth = agent::auth_required(error);
        self.sign_in_lost =
            auth && !self.cancelled && self.launch.session["crew_link"]["turn_chat"] != true;
        if !error.is_null() {
            failure("acp.turns", 409, "");
            let title = "The agent could not run this prompt";
            let notice = if auth {
                agent::sign_in_notice(&self.log.harness, title)
            } else {
                let mut notice = json!({"sessionUpdate":"notice","severity":"error","title":title});
                if self.cancelled
                    || message.contains("context canceled")
                    || message.contains("Request cancelled")
                {
                    notice["description"] = json!(
                        "The request to the agent was interrupted before it finished. Send the message again."
                    );
                }
                notice
            };
            self.log.append("notice", notice)?;
        }
        let stop = field(&end, "stopReason").to_owned();
        self.log.append("turn_end", end)?;
        self.crew_end(&key, !error.is_null())?;
        self.pending.retain(|key, _| {
            self.log
                .fold
                .state
                .items
                .iter()
                .any(|i| i["data"]["requestId"] == *key || i["data"]["elicitationId"] == *key)
        });
        self.finish_goal(&stop)?;
        let oversized = self.launch.session["harness"] == "codex"
            && [message, self.last.as_str()]
                .iter()
                .any(|v| oversized_history(v));
        if !replacing
            && !self.cancelled
            && (oversized
                || error["code"] == -32002
                || message.contains("process exited unexpectedly"))
        {
            self.restored = true;
            if !oversized {
                self.log.append("notice",json!({"sessionUpdate":"notice","severity":"warning","title":"The agent stopped unexpectedly","description":"Restarting it on the same conversation."}))?;
            }
            publish_private(&self.endpoint.dir.join("restart_pending"), b"")?;
            self.connect(None)
                .inspect_err(|_| failure("worker.replace_lost_agent", 500, ""))?;
            if oversized && self.agent.as_ref().is_some_and(|a| a.repaired) {
                self.log.append("queued_prompt",json!({"queueId":token()?,"text":{"text":"Codex reloaded after an oversized tool call blocked the last turn. Continue where you left off. Check the original tool result before retrying changes, and use smaller chunks or files."}}))?;
            }
            return Ok(());
        }
        if !self.cancelled
            && !auth
            && self.launch.session["crew_link"]["turn_chat"] != true
            && network_drop(&self.last, field(&f["error"], "message"))
        {
            let (title, description) = if let Some(&delay) = NETWORK_RETRY.get(self.retries) {
                self.due = Some(Instant::now() + Duration::from_secs(delay));
                self.retries += 1;
                let duration = ["30s", "2m0s", "8m0s"][self.retries - 1];
                (
                    "Lost the connection to the agent's service",
                    format!("Retrying in {duration} ({} of 3).", self.retries),
                )
            } else {
                (
                    "The agent's service is still unreachable",
                    "Send a message to try again.".into(),
                )
            };
            self.log
                .append("notice", json!({"sessionUpdate":"notice","severity":"warning","title":title,"description":description}))?;
        } else {
            self.retries = 0;
        }
        Ok(())
    }
}
#[test]
fn retry_only_on_transport_failures() {
    assert_eq!(NETWORK_RETRY, [30, 120, 480]);
    assert!(network_drop("API Error: Connection error.", ""));
    assert!(network_drop("", "ECONNRESET"));
    assert!(!network_drop("A network connection error was handled.", ""));
}
