mod guest;
pub(in crate::gateway) mod remote;
mod runtime;
#[path = "code/worker.rs"]
mod transcript_worker;

use super::*;
use base64::Engine as _;
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Condvar, Mutex};
use std::time::Instant;

const OUTPUT_LIMIT: usize = 40 << 10;
const IMAGE_LIMIT: usize = 640 << 10;
const RETENTION: Duration = Duration::from_secs(600);
const LIFE: Duration = Duration::from_secs(30 * 60);
const UNKNOWN: &str = "unknown cell: a finished cell's result is kept for 10 minutes, only for the chat that ran it, and not across gateway restarts; run the script again";

#[derive(Default)]
pub(super) struct Engine {
    pub(super) connected: connected::Clients,
    cells: Mutex<HashMap<String, Arc<Cell>>>,
    store: Mutex<HashMap<String, HashMap<String, String>>>,
}

struct Cell {
    id: String,
    chat: String,
    stop: Arc<guest::Stop>,
    started: Instant,
    tokens: usize,
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    finished: Option<Instant>,
    result: Value,
    output: String,
    bytes: usize,
    images: Vec<Value>,
    image_bytes: usize,
    final_reply: Option<Value>,
    yielded: bool,
    waiters: usize,
    inflight: BTreeMap<u64, (String, Instant)>,
}

fn budget(tokens: u64) -> usize {
    tokens.min((OUTPUT_LIMIT / 4) as u64) as usize * 4
}

fn prefix(s: &str, max: usize) -> &str {
    &s[..s.floor_char_boundary(max.min(s.len()))]
}

impl State {
    fn text(&mut self, text: &str) {
        if !(self.output.is_empty()
            || text.is_empty()
            || self.output.ends_with('\n')
            || text.starts_with('\n'))
        {
            self.bytes += 1;
            if self.output.len() < OUTPUT_LIMIT {
                self.output.push('\n');
            }
        }
        self.bytes += text.len();
        self.output
            .push_str(prefix(text, OUTPUT_LIMIT - self.output.len()));
    }

    fn image(&mut self, value: &str) -> Result<(), String> {
        const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;
        let data = value
            .strip_prefix("data:")
            .and_then(|s| s.split_once(','))
            .map_or(value, |(_, s)| s);
        let compact: String = data.split_whitespace().collect();
        if compact.len() > IMAGE_LIMIT.div_ceil(3) * 4 {
            return Err("image output exceeds 640 KiB per response".into());
        }
        let decoded = B64
            .decode(compact)
            .map_err(|_| "image expects base64 image bytes or a base64 data URL")?;
        let mime = worker::conversation::blobs::mime(&decoded);
        if !matches!(
            mime,
            "image/png" | "image/jpeg" | "image/gif" | "image/webp"
        ) {
            return Err("image data is not PNG, JPEG, GIF or WebP".into());
        }
        let size = decoded.len() + 64;
        if size > IMAGE_LIMIT - self.image_bytes {
            return Err("image output exceeds 640 KiB per response".into());
        }
        self.image_bytes += size;
        self.images
            .push(json!({"type":"image","data":B64.encode(decoded),"mimeType":mime}));
        Ok(())
    }

    fn content(&mut self, mut budget: usize, progress: &str, terminate: bool) -> Value {
        let mut produced = self.bytes;
        let mut err = self.result["error"].as_str().unwrap_or_default();
        if terminate && err == "context canceled" {
            err = "Stopped by wait_cell terminate";
        }
        let error = prefix(err, budget);
        produced += err.len() - error.len();
        budget -= error.len();
        let value = self.result.get("result").filter(|v| !v.is_null());
        let encoded = value.map_or_else(String::new, Value::to_string);
        let value = if encoded.len() > budget {
            produced += encoded.len();
            None
        } else {
            budget -= encoded.len();
            value.map(|v| v.as_str().unwrap_or(&encoded))
        };
        let mut text = std::mem::take(&mut self.output);
        self.bytes = 0;
        if produced > budget {
            let mut keep = prefix(&text, budget).len();
            loop {
                let marker = format!("[… {} bytes cut]", produced - keep);
                if keep == 0 || keep + marker.len() <= budget {
                    text.truncate(keep);
                    text += &marker;
                    break;
                }
                keep = prefix(&text, budget.saturating_sub(marker.len())).len();
            }
        }
        let error = if error.is_empty() {
            String::new()
        } else {
            let reason = error.strip_prefix("Error: ").unwrap_or(error);
            match self.result["line"].as_u64().filter(|line| *line > 0) {
                Some(line) => format!("Error at line {line}: {reason}"),
                None => format!("Error: {reason}"),
            }
        };
        let parts: Vec<_> = [text.as_str(), value.unwrap_or_default(), &error, progress]
            .into_iter()
            .map(|s| s.trim_end_matches('\n'))
            .filter(|s| !s.is_empty())
            .collect();
        let text = if parts.is_empty() {
            "(no output)".into()
        } else {
            parts.join("\n")
        };
        let mut items = vec![json!({"type":"text","text":text})];
        items.append(&mut self.images);
        self.image_bytes = 0;
        json!({"content":items})
    }
}

fn rounded(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs_f64().round() as u64;
    if seconds < 60 {
        format!("{seconds}s")
    } else {
        format!("{}m{}s", seconds / 60, seconds % 60)
    }
}

impl Cell {
    fn progress(&self, out: &State) -> String {
        let mut message = format!(
            "Script running for {} with cell ID {}.",
            rounded(self.started.elapsed()),
            self.id
        );
        if let Some((title, at)) = out.inflight.values().next() {
            let short = prefix(title, 120);
            let suffix = if short.len() < title.len() { "…" } else { "" };
            let more = if out.inflight.len() > 1 {
                format!(" and {} more", out.inflight.len() - 1)
            } else {
                String::new()
            };
            message += &format!(
                " Waiting on {short}{suffix} ({}){more}.",
                rounded(at.elapsed())
            );
        }
        message + " Call wait_cell with this cell_id."
    }

    fn wait(&self, limits: &Value, terminate: bool, initial: bool) -> Value {
        let duration = limits["yield_time_ms"]
            .as_u64()
            .filter(|n| *n != 0)
            .unwrap_or(10_000)
            .min(40_000);
        let tokens = limits["max_output_tokens"]
            .as_u64()
            .filter(|n| *n != 0)
            .map_or(self.tokens, budget);
        if terminate {
            self.stop.cancel();
            self.changed.notify_all();
        }
        let mut state = self.state.lock().unwrap();
        if !initial {
            state.waiters += 1;
        }
        state = if terminate {
            self.changed
                .wait_while(state, |s| s.finished.is_none())
                .unwrap()
        } else {
            self.changed
                .wait_timeout_while(state, Duration::from_millis(duration), |s| {
                    !s.yielded && s.finished.is_none()
                })
                .unwrap()
                .0
        };
        state.waiters -= 1;
        state.yielded = false;
        self.changed.notify_all();
        if let Some(final_reply) = &state.final_reply {
            return final_reply.clone();
        }
        let finished = state.finished.is_some();
        let progress = if finished {
            String::new()
        } else {
            self.progress(&state)
        };
        let reply = state.content(tokens, &progress, terminate);
        if finished {
            state.final_reply = Some(reply.clone());
        }
        reply
    }

    fn yield_now(&self) {
        let mut state = self.state.lock().unwrap();
        if state.waiters != 0 && !self.stop.cancelled() {
            state.yielded = true;
            self.changed.notify_all();
            let _guard = self
                .changed
                .wait_while(state, |s| s.yielded && !self.stop.cancelled())
                .unwrap();
        }
    }
}

pub(super) fn call(ctx: &Ctx, flavour: &str, name: &str, input: Value) -> Result<Value, String> {
    if name == "tool_search" {
        let mut connected = connected::list(ctx)?;
        for tool in &mut connected {
            tool["declaration"] = connected::declaration(tool).into();
        }
        let out = search(flavour, &input, &connected);
        let text = saved_sessions::escape_json(&out.to_string());
        return Ok(json!({"content":[{"type":"text","text":text}],"structuredContent":out}));
    }
    let engine = ctx.gateway(|g| Arc::clone(&g.mcp.code))?;
    let chat = &ctx.actor.chat;
    let mut cells = engine.cells.lock().unwrap();
    cells.retain(|_, cell| {
        cell.state
            .lock()
            .unwrap()
            .finished
            .is_none_or(|t| t.elapsed() < RETENTION)
    });
    if name == "wait_cell" {
        let id = input["cell_id"].as_str().unwrap_or_default();
        let cell = cells
            .get(id)
            .filter(|c| &c.chat == chat)
            .cloned()
            .ok_or(UNKNOWN)?;
        drop(cells);
        return Ok(cell.wait(&input, input["terminate"] == true, false));
    }
    if chat.is_empty() {
        return Err("execute is for a chat agent".into());
    }
    let source = input["code"].as_str().unwrap_or_default();
    if source.len() > 128 << 10 {
        return Err(
            "execute code exceeds 128 KiB; split it into smaller chunks or work with files on disk"
                .into(),
        );
    }
    if cells
        .values()
        .filter(|c| &c.chat == chat && c.state.lock().unwrap().finished.is_none())
        .count()
        >= 4
    {
        return Err("at most 4 running cells per chat".into());
    }
    let mut bytes = [0; 8];
    getrandom::fill(&mut bytes).map_err(|_| "could not generate script cell ID")?;
    let (limits, source) = pragma(source);
    let cell = Arc::new(Cell {
        id: bytes.iter().map(|byte| format!("{byte:02x}")).collect(),
        chat: chat.clone(),
        stop: Arc::default(),
        started: Instant::now(),
        changed: Condvar::new(),
        tokens: budget(
            limits["max_output_tokens"]
                .as_u64()
                .filter(|n| *n != 0)
                .unwrap_or(10_000),
        ),
        state: Mutex::new(State {
            waiters: 1,
            ..State::default()
        }),
    });
    cells.insert(cell.id.clone(), Arc::clone(&cell));
    drop(cells);
    let logs = ctx.gateway(|g| g.logs.hook.logs())?;
    let (actor, link, flavour) = (ctx.actor.clone(), ctx.sender.clone(), flavour.to_owned());
    let running = Arc::clone(&cell);
    let runner = Arc::clone(&engine);
    if std::thread::Builder::new()
        .name("code-cell".into())
        .spawn(move || {
            let mut event = crate::state::obs::Event::new(
                &logs.node,
                "gateway",
                "gateway.code_cell",
                "run",
                &link.traceparent(),
            );
            event.session_id = actor.chat.clone();
            let transcript = Ctx {
                sender: &link,
                actor: &actor,
            };
            let log_id = transcript_worker::script_start(&transcript, &running.id, &source);
            let out = runtime::run(
                &running,
                runner,
                link.clone(),
                actor.clone(),
                &flavour,
                &source,
                &log_id,
            );
            running.stop.cancel();
            if out["error"]
                .as_str()
                .is_some_and(|e| e != "context canceled")
            {
                event.fail("code cell failed");
            }
            event.duration_us = running.started.elapsed().as_micros() as i64;
            logs.record(event);
            if log_id.starts_with("script-cell-") {
                let (mut output, images) = {
                    let state = running.state.lock().unwrap();
                    let mut output = out.as_object().cloned().unwrap_or_default();
                    output.insert("cell_id".into(), running.id.clone().into());
                    if !state.output.is_empty() {
                        output.insert("output".into(), state.output.clone().into());
                    }
                    let images: Vec<_> = state
                        .images
                        .iter()
                        .map(|i| json!({"data":i["data"],"mime_type":i["mimeType"]}))
                        .collect();
                    (output, images)
                };
                if output.get("line").is_some_and(|v| v == 0) {
                    output.remove("line");
                }
                transcript_worker::script_end(&transcript, &running.id, output.into(), images);
            }
            let mut state = running.state.lock().unwrap();
            state.result = out;
            state.finished = Some(Instant::now());
            running.changed.notify_all();
        })
        .is_err()
    {
        engine.cells.lock().unwrap().remove(&cell.id);
        return Err("Could not start script runtime".into());
    }
    Ok(cell.wait(&limits, false, true))
}

fn pragma(source: &str) -> (Value, String) {
    static PRAGMA: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"^[ \t]*//[ \t]*@exec:[ \t]*(\{.*\})[ \t\r]*$").unwrap()
    });
    let (first, rest) = source.split_once('\n').unwrap_or((source, ""));
    if let Some(pragma) = PRAGMA.captures(first) {
        return (
            serde_json::from_str(&pragma[1]).unwrap_or_default(),
            format!("\n{rest}"),
        );
    }
    (Value::Null, source.to_owned())
}

fn catalog(flavour: &str) -> impl Iterator<Item = &Value> {
    SERVERS[flavour]["catalog"].as_array().into_iter().flatten()
}

fn search(flavour: &str, input: &Value, connected: &[Value]) -> Value {
    let query = input["query"].as_str().unwrap_or_default().to_lowercase();
    let terms: Vec<_> = query
        .split_whitespace()
        .map(|s| s.strip_prefix("tools.").unwrap_or(s))
        .collect();
    let query = terms.join(" ");
    let limit = input["limit"].as_u64().filter(|n| *n > 0).unwrap_or(10) as usize;
    let mut hits = Vec::new();
    for tool in catalog(flavour).chain(connected) {
        let name = tool["name"].as_str().unwrap_or_default();
        let description = tool["description"]
            .as_str()
            .unwrap_or_default()
            .to_lowercase();
        let lower_name = name.to_lowercase();
        let mut score = i32::from(lower_name == query);
        for term in &terms {
            if lower_name.contains(term) {
                score += 5;
            } else if description.contains(term) {
                score += 1;
            }
        }
        if score > 0 || terms.is_empty() {
            hits.push((
                -score,
                name,
                tool["declaration"].as_str().unwrap_or_default(),
            ));
        }
    }
    hits.sort_unstable();
    let mut declarations = String::new();
    for (_, _, declaration) in hits.into_iter().take(limit) {
        declarations.push_str(declaration);
        declarations.push('\n');
    }
    json!({"declarations":declarations})
}
