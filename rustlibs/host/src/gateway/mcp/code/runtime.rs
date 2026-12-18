use super::*;
use std::cell::RefCell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};

const MAX_PENDING: usize = 1024;
const MAX_BYTES: usize = 8 << 20;
const PRELUDE: &str = include_str!("../../../../../../internal/gateway/mcp/code_runtime.js");
const BIND: &str = r#"((host) => {
    delete globalThis.__cell_host;
    const {parse, stringify} = JSON;
    const {Error: ScriptError, Object: ScriptObject} = globalThis;
    const names = ["start", "list", "timer", "clear", "finish", "text", "image", "store", "load", "yield", "exit"];
    for (const name of names) {
        ScriptObject.defineProperty(globalThis, "__cell_" + name, {enumerable: true, configurable: true, value: (...args) => {
            const [error, result] = parse(host(stringify([name, ...args])));
            if (error) throw new ScriptError(error);
            return result;
        }});
    }
    const dispatch = ("#;
const END: &str = r#" );
    const bound = dispatch(CATALOG);
    return {start: bound.start, resume: notice => {
        const [id, timer, payload] = parse(notice);
        bound.resume(id, timer, payload);
    }};
})(globalThis.__cell_host)"#;

struct ToolReply {
    id: u64,
    response: Result<Value, String>,
    size: usize,
}

struct Broker<'a> {
    engine: Arc<Engine>,
    cell: &'a Arc<Cell>,
    link: Link,
    actor: Actor,
    flavour: &'a str,
    log_id: &'a str,
    next_id: u64,
    pending: HashMap<u64, usize>,
    pending_bytes: usize,
    reply_bytes: Arc<AtomicUsize>,
    replies: (SyncSender<ToolReply>, Receiver<ToolReply>),
    timers: BTreeMap<u64, Instant>,
    result: Option<Value>,
}

pub(super) fn run(
    cell: &Arc<Cell>,
    engine: Arc<Engine>,
    link: Link,
    actor: Actor,
    flavour: &str,
    source: &str,
    log_id: &str,
) -> Value {
    let (done, ended) = mpsc::sync_channel(1);
    let result = std::thread::scope(|scope| {
        scope.spawn(move || {
            if ended.recv_timeout(LIFE) == Err(mpsc::RecvTimeoutError::Timeout) {
                cell.stop.cancel();
                cell.changed.notify_all();
            }
        });
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            drive(
                Broker {
                    engine,
                    cell,
                    link,
                    actor,
                    flavour,
                    log_id,
                    next_id: 0,
                    pending: HashMap::new(),
                    pending_bytes: 0,
                    reply_bytes: Arc::default(),
                    replies: mpsc::sync_channel(MAX_PENDING),
                    timers: BTreeMap::new(),
                    result: None,
                },
                source,
            )
        }));
        let _ = done.send(());
        result.unwrap_or(Err(
            "Script runtime stopped (memory limit or VM trap)".into()
        ))
    });
    match result {
        Ok(result) => result,
        Err(_) if cell.stop.cancelled() => failure("context canceled", ""),
        Err(error) => failure(&error, ""),
    }
}

fn drive(broker: Broker<'_>, source: &str) -> Result<Value, String> {
    let stop = Arc::clone(&broker.cell.stop);
    let names = catalog(broker.flavour)
        .filter_map(|tool| {
            let name = tool["name"].as_str()?;
            let description = tool["description"].as_str().unwrap_or_default();
            Some((
                name,
                description
                    .split_once(". ")
                    .map_or(description, |(first, _)| first),
            ))
        })
        .collect::<BTreeMap<_, _>>();
    let names = serde_json::to_string(&serde_json::to_string(&names).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let state = RefCell::new(broker);
    let mut dispatch = |value| state.borrow_mut().dispatch(value);
    let vm = guest::Vm::open(stop.clone(), &mut dispatch)
        .map_err(|_| "Could not start script runtime")?;
    let hooks = vm.eval(&[BIND, PRELUDE, &END.replace("CATALOG", &names)].concat())?;
    let start = vm.property(hooks, "start")?;
    let resume = vm.property(hooks, "resume")?;
    let script = vm.eval(&format!("(async () => {{\n{source}\n}})"))?;
    let first = vm.invoke(start, script);
    if let Some(result) = state.borrow_mut().result.take() {
        return Ok(result);
    }
    first?;
    vm.free(script);
    vm.free(start);
    vm.free(hooks);
    loop {
        if let Some(result) = state.borrow_mut().result.take() {
            vm.free(resume);
            return Ok(result);
        }
        let turn = vm.eval("0")?;
        vm.free(turn);
        if state.borrow().result.is_some() {
            continue;
        }
        let message = state.borrow_mut().next()?;
        let resumed = vm.invoke_json(resume, &message);
        if let Some(result) = state.borrow_mut().result.take() {
            return Ok(result);
        }
        resumed?;
    }
}

impl Broker<'_> {
    fn dispatch(&mut self, value: Value) -> Result<Value, String> {
        let field = |i: usize| value[i].as_str().unwrap_or_default();
        match field(0) {
            "start" => return self.start(field(1), field(2)),
            "list" => {
                let ctx = Ctx {
                    sender: &self.link,
                    actor: &self.actor,
                };
                let names: BTreeMap<_, _> = connected::list(&ctx)?
                    .into_iter()
                    .filter_map(|tool| {
                        Some((
                            tool["name"].as_str()?.to_owned(),
                            connected::summary(tool["description"].as_str().unwrap_or_default())
                                .to_owned(),
                        ))
                    })
                    .collect();
                return Ok(json!(
                    serde_json::to_string(&names).map_err(|_| "invalid MCP catalog")?
                ));
            }
            "timer" => {
                if self.timers.len() >= MAX_PENDING {
                    return Err("too many pending timers".into());
                }
                self.next_id += 1;
                let delay = value[1]
                    .as_u64()
                    .unwrap_or_default()
                    .min(LIFE.as_millis() as u64);
                self.timers
                    .insert(self.next_id, Instant::now() + Duration::from_millis(delay));
                return Ok(self.next_id.into());
            }
            "clear" => {
                self.timers.remove(&value[1].as_u64().unwrap_or_default());
            }
            "finish" => {
                if self.result.is_none() {
                    self.result = Some(if value[1] == true {
                        failure(field(2), field(3))
                    } else if field(2).is_empty() {
                        json!({})
                    } else {
                        json!({"result":serde_json::from_str::<Value>(field(2)).map_err(|_| "Script result is not valid JSON")?})
                    });
                }
            }
            "text" => {
                let plain;
                let data = if value[1] == true {
                    plain = serde_json::from_str::<String>(field(2))
                        .map_err(|_| "Invalid script output")?;
                    &plain
                } else {
                    field(2)
                };
                self.cell.state.lock().unwrap().text(data);
            }
            "image" => self.cell.state.lock().unwrap().image(field(1))?,
            "store" => {
                let mut all = self.engine.store.lock().unwrap();
                let total: usize = all
                    .values()
                    .flat_map(|s| s.iter())
                    .map(|(k, v)| k.len() + v.len() + 64)
                    .sum();
                let store = all.entry(self.cell.chat.clone()).or_default();
                let others: usize = store
                    .iter()
                    .filter(|(k, _)| k.as_str() != field(1))
                    .map(|(k, v)| k.len() + v.len() + 64)
                    .sum();
                if others + field(1).len() + field(2).len() + 64 > 64 << 10
                    || total + field(1).len() + field(2).len() + 64 > 64 << 20
                {
                    return Err("code store byte limit exceeded".into());
                }
                store.insert(field(1).to_owned(), field(2).to_owned());
            }
            "load" => {
                return Ok(self
                    .engine
                    .store
                    .lock()
                    .unwrap()
                    .get(&self.cell.chat)
                    .and_then(|s| s.get(field(1)))
                    .map_or("null", String::as_str)
                    .into());
            }
            "yield" => self.cell.yield_now(),
            "exit" => {
                self.result = Some(json!({}));
                self.cell.stop.cancel();
                return Ok(Value::Null);
            }
            _ => return Err("Invalid script bridge request".into()),
        }
        Ok(Value::Null)
    }

    fn start(&mut self, name: &str, data: &str) -> Result<Value, String> {
        if self.pending.len() >= MAX_PENDING {
            return Err("too many pending tool calls".into());
        }
        if data.len() > MAX_BYTES - self.pending_bytes {
            return Err("pending tool input exceeds byte limit".into());
        }
        if !catalog(self.flavour).any(|tool| tool["name"] == name) && !name.starts_with("mcp__") {
            return Err("unknown tool".into());
        }
        let input: Value = serde_json::from_str(data).map_err(|_| "Invalid tool input")?;
        self.next_id += 1;
        let id = self.next_id;
        let (cell, link, actor, tx, count, name) = (
            self.cell.clone(),
            self.link.clone(),
            self.actor.clone(),
            self.replies.0.clone(),
            Arc::clone(&self.reply_bytes),
            name.to_owned(),
        );
        let log_id = self.log_id.to_owned();
        let direct = if self.flavour == "crew_code" {
            "crew"
        } else {
            "std"
        };
        self.cell
            .state
            .lock()
            .unwrap()
            .inflight
            .insert(id, (name.clone(), Instant::now()));
        if std::thread::Builder::new()
            .name("code-tool".into())
            .spawn(move || {
                let ctx = Ctx {
                    sender: &link,
                    actor: &actor,
                };
                let response = if cell.stop.cancelled() {
                    Err("context canceled".into())
                } else if matches!(
                    name.as_str(),
                    "sh" | "read" | "write" | "edit" | "apply_patch"
                ) {
                    ctx.tools_enabled()
                        .and_then(|()| transcript_worker::call(&ctx, &cell, &log_id, &name, input))
                } else {
                    transcript_worker::nested(&ctx, &log_id, &name, input.clone(), || {
                        nested(&ctx, direct, &name, input)
                    })
                };
                let response =
                    response.map_err(|message| prefix(&message, OUTPUT_LIMIT).to_owned());
                let size = response
                    .as_ref()
                    .map_or_else(|e| e.len(), |v| v.to_string().len());
                let (response, size) = if count.fetch_add(size, Ordering::AcqRel) + size > MAX_BYTES
                {
                    count.fetch_sub(size, Ordering::AcqRel);
                    (Err("pending tool replies exceed byte limit".into()), 0)
                } else {
                    (response, size)
                };
                let _ = tx.send(ToolReply { id, response, size });
            })
            .is_err()
        {
            self.cell.state.lock().unwrap().inflight.remove(&id);
            return Err("could not start nested tool".into());
        }
        self.pending.insert(id, data.len());
        self.pending_bytes += data.len();
        Ok(id.into())
    }

    fn next(&mut self) -> Result<Value, String> {
        loop {
            if self.cell.stop.cancelled() {
                return Err("context canceled".into());
            }
            let limit = Duration::from_millis(50);
            let timer = self.timers.iter().min_by_key(|(id, due)| (**due, **id));
            let timeout = if let Some((&id, due)) = timer {
                let wait = due.saturating_duration_since(Instant::now());
                if wait == Duration::ZERO {
                    self.timers.remove(&id);
                    return Ok(json!([id, true, ""]));
                }
                limit.min(wait)
            } else {
                limit
            };
            if let Ok(reply) = self.replies.1.recv_timeout(timeout) {
                self.pending_bytes -= self.pending.remove(&reply.id).unwrap_or_default();
                self.reply_bytes.fetch_sub(reply.size, Ordering::AcqRel);
                self.cell.state.lock().unwrap().inflight.remove(&reply.id);
                let parts = match reply.response {
                    Ok(result) => [String::new(), result.to_string()],
                    Err(error) => [
                        if error.is_empty() {
                            "tool failed".into()
                        } else {
                            error
                        },
                        String::new(),
                    ],
                };
                return Ok(json!([reply.id, false, json!(parts).to_string()]));
            }
        }
    }
}

fn nested(ctx: &Ctx, flavour: &str, name: &str, input: Value) -> Result<Value, String> {
    ctx.tools_enabled()?;
    if name.starts_with("mcp__") {
        return connected::call(ctx, name, input);
    }
    if let Some(tool) = SERVERS[flavour]["list"]["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|t| t["name"] == name)
    {
        schema::validate(&tool["inputSchema"], &input)
            .map_err(|e| format!("validating \"arguments\": validating root: {e}"))?;
        return tools::call(ctx, name, input);
    }
    Err(format!("tool {name:?} is not served by this gateway yet"))
}

fn failure(message: &str, stack: &str) -> Value {
    static LINE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"cell:(\d+)(?::\d+)?").unwrap());
    let line = LINE
        .captures(stack)
        .or_else(|| LINE.captures(message))
        .and_then(|m| m[1].parse::<u64>().ok())
        .unwrap_or_default()
        .saturating_sub(1);
    let message = if message.is_empty() {
        "Script threw an empty string"
    } else {
        message
    };
    json!({"error":message,"line":line})
}
