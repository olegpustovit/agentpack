mod bindings;
pub(super) mod skills;
mod transport;

use super::*;
use crate::gateway::credentials::mcp as vault;
use serde::Deserialize;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;
use std::time::Instant;
use zeroize::Zeroizing;

const UNAVAILABLE_MCP: &str = "connected MCP server unavailable";
const CALL_FAILED: &str = "connected MCP tool failed";
const UNKNOWN_MCP: &str = "unknown connected MCP tool";
const DISCOVERY: Duration = Duration::from_secs(10);
const IDLE: Duration = Duration::from_secs(120);
const RESULT: usize = 1 << 20;
const CATALOG: usize = 8 << 20;
const MAX_TOOLS: usize = 1024;
const MAX_CLIENTS: usize = 128;

type Secrets = BTreeMap<String, Zeroizing<String>>;

#[derive(Default, Deserialize, PartialEq, Eq, Clone)]
#[serde(default)]
struct Binding {
    credential: String,
    module: String,
    oauth: bool,
    url: String,
    sse: bool,
    headers: BTreeMap<String, String>,
    command: String,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    cwd: String,
}

#[derive(Default)]
pub(super) struct Clients(Mutex<BTreeMap<(String, String), Arc<Mutex<Slot>>>>);

struct Slot {
    used: Instant,
    binding: Binding,
    client: Option<Client>,
}

struct Client {
    wire: transport::Transport,
    tools: BTreeMap<String, Value>,
    sent: Vec<Zeroizing<String>>,
    next_id: u64,
    generation: i64,
    publishes_skills: bool,
}

fn qualify(name: &str) -> String {
    name.replace(|c: char| !c.is_ascii_alphanumeric() && c != '_', "_")
}

fn server_prefix(server: &str) -> String {
    format!("mcp__{}__", qualify(server))
}

fn server<'a>(bindings: &'a BTreeMap<String, Binding>, name: &str) -> Option<&'a str> {
    let mut best = (0, None);
    for key in bindings.keys() {
        let prefix = server_prefix(key);
        if name.starts_with(&prefix) && name.len() > prefix.len() {
            match prefix.len().cmp(&best.0) {
                std::cmp::Ordering::Greater => best = (prefix.len(), Some(key.as_str())),
                std::cmp::Ordering::Equal => best.1 = None,
                _ => (),
            }
        }
    }
    best.1
}

fn active_chat(
    g: &mut Gateway,
    actor: &Actor,
) -> Result<Option<saved_sessions::SessionRow>, Failure> {
    if actor.chat.is_empty() || actor.email.is_empty() || actor.incarnation.is_empty() {
        return Ok(None);
    }
    let node = mesh::node_id(g.db)?;
    let row = saved_sessions::lookup(g.db, &actor.chat, false, &node)?;
    let Some(row) = row.filter(|row| {
        row.ended_at.is_none()
            && row.closed_at.is_none()
            && row.archived_at.is_none()
            && row.tools
            && row.code_mode()
            && row.node_id == node
            && row.started_by().is_some_and(|owner| {
                owner.user == actor.email && owner.incarnation == actor.incarnation
            })
    }) else {
        return Ok(None);
    };
    let enabled = integer_query(
        g.db,
        b"SELECT EXISTS(SELECT 1 FROM users WHERE email=? AND incarnation=? AND disabled=0)",
        &[&text_param(&actor.email), &text_param(&actor.incarnation)],
    )
    .map_err(|_| UNAVAILABLE)?;
    Ok((enabled == Some(1)).then_some(row))
}

fn bindings(ctx: &Ctx) -> Result<BTreeMap<String, Binding>, String> {
    if ctx.actor.chat.is_empty() {
        return Ok(BTreeMap::new());
    }
    let actor = ctx.actor.clone();
    ctx.gateway(move |g| -> Result<_, Failure> {
        let Some(row) = active_chat(g, &actor)? else {
            return Ok(BTreeMap::new());
        };
        let mut bindings = BTreeMap::<String, Binding>::new();
        let path = g
            .archive
            .home
            .join("network/sessions")
            .join(&actor.chat)
            .join("mcp-code-servers.json");
        if path.symlink_metadata().is_ok() {
            let data = Zeroizing::new(worker_conversation::read_private_session_file_bounded(
                g.archive.home,
                &actor.chat,
                "mcp-code-servers.json",
                1 << 20,
            )?);
            bindings = serde_json::from_slice(&data).map_err(|_| UNAVAILABLE)?;
        }
        for binding in bindings.values_mut() {
            if !binding.command.is_empty() {
                binding.cwd = std::path::Path::new(&row.directory)
                    .join(&binding.cwd)
                    .to_string_lossy()
                    .into_owned();
            }
        }
        bindings::resolve(g, &actor, &row, &mut bindings)?;
        if let Some(agent) = row.crew_agent() {
            if actor.owner && owner(g.db, &actor.email, &actor.incarnation)? {
                crew_bindings(g, &actor, agent, &mut bindings)?;
            }
        }
        bindings.retain(|_, binding| {
            binding.credential.is_empty()
                || vault::load_mcp_row(g.db, &binding.credential).is_ok_and(|value| {
                    value.is_some_and(|record| {
                        record.account == actor.email
                            && (record.kind == "env") == !binding.command.is_empty()
                    })
                }) && vault::load_mcp_approvals(g.db, &binding.credential).is_ok_and(|modules| {
                    !modules
                        .iter()
                        .any(|module| module == vault::AGENT_SHARED_MODULE)
                })
        });
        Ok(bindings)
    })?
    .map_err(|_| UNAVAILABLE_MCP.into())
}

fn crew_bindings(
    g: &mut Gateway,
    actor: &Actor,
    agent: &str,
    bindings: &mut BTreeMap<String, Binding>,
) -> Result<(), Failure> {
    let mut connectors = Vec::new();
    bound_rows(
        g.db,
        DB_PREPARE,
        br#"
        SELECT x.value FROM crew_agents a JOIN json_each(a.spec,'$.connectors') x
        WHERE a.account=? AND a.id=? AND coalesce(json_extract(a.spec,'$.retired_at'),0)=0
          AND x.type='text'
    "#,
        &[&text_param(&actor.incarnation), &text_param(agent)],
        1,
        |row| {
            connectors.push(db_string(row)?);
            Ok(())
        },
    )
    .map_err(|_| UNAVAILABLE)?;
    for id in connectors {
        let Some(credential) = vault::load_mcp_row(g.db, &id)? else {
            continue;
        };
        if credential.account != actor.email
            || credential.match_url.is_empty()
            || !matches!(credential.kind.as_str(), "oauth" | "header")
        {
            continue;
        }
        let name = qualify(&credential.label);
        let suffix = &id[id.ceil_char_boundary(id.len().saturating_sub(8))..];
        let alias = format!("crew_{}_{suffix}", &name[..name.len().min(32)]);
        bindings.entry(alias).or_insert(Binding {
            url: credential.match_url,
            credential: id,
            ..Binding::default()
        });
    }
    Ok(())
}

fn secret(
    ctx: &Ctx,
    binding: &Binding,
    rejected: Option<i64>,
) -> Result<Option<vault::Delivery>, String> {
    if binding.credential.is_empty() {
        return Ok(None);
    }
    let id = binding.credential.clone();
    let command = !binding.command.is_empty();
    let actor = ctx.actor.clone();
    let credential_id = id.clone();
    let plan = ctx
        .gateway(move |g| -> Result<_, Failure> {
            if active_chat(g, &actor)?.is_none() {
                return Err((404, "session not found"));
            }
            vault::code_delivery(g, &actor.email, &credential_id, command, rejected)
        })?
        .map_err(|_| UNAVAILABLE_MCP)?;
    match plan {
        vault::CodeDelivery::Ready(secret) => Ok(Some(secret)),
        vault::CodeDelivery::Refresh { node, generation } => {
            let endpoint = format!("/api/mcp/credentials/{}/refresh", tools::segment(&id));
            let path = tools::on_node(&endpoint, &node);
            let data = Zeroizing::new(
                ctx.api(
                    Method::Post,
                    &path,
                    json!({"generation": generation}).to_string().into_bytes(),
                )
                .map_err(|_| UNAVAILABLE_MCP)?,
            );
            let fresh = vault::Delivery::from_peer(&data, generation).ok_or(UNAVAILABLE_MCP)?;
            let actor = ctx.actor.clone();
            ctx.gateway(move |g| {
                if active_chat(g, &actor)?.is_none() {
                    return Err((404, "session not found"));
                }
                let key = (actor.email.clone(), id.clone());
                let cache = &mut g.credentials.mcp.fresh;
                if cache.len() >= MAX_CLIENTS {
                    cache.clear();
                }
                if cache.get(&key).is_none_or(|old| old.generation < fresh.generation) {
                    cache.insert(key, fresh);
                }
                match vault::code_delivery(g, &actor.email, &id, command, rejected)? {
                    vault::CodeDelivery::Ready(secret) => Ok(Some(secret)),
                    vault::CodeDelivery::Refresh { .. } => Err((502, "MCP token refresh failed")),
                }
            })?
            .map_err(|_| UNAVAILABLE_MCP.into())
        }
    }
}

fn failure(ctx: &Ctx, message: &'static str) {
    let _ = ctx.gateway(move |g| g.logs.hook.fail_msg(message));
}

impl Clients {
    pub(super) fn reap(&self) {
        self.0
            .lock()
            .unwrap()
            .retain(|_, slot| slot.try_lock().map_or(true, |s| s.used.elapsed() < IDLE));
    }

    fn use_client<T>(
        &self,
        ctx: &Ctx,
        name: &str,
        binding: &Binding,
        deadline: Instant,
        work: impl FnOnce(&mut Client) -> Result<T, String>,
    ) -> Result<T, String> {
        let slot = {
            let mut clients = self.0.lock().unwrap();
            let key = (ctx.actor.chat.clone(), name.to_owned());
            if clients.len() >= MAX_CLIENTS && !clients.contains_key(&key) {
                return Err(UNAVAILABLE_MCP.into());
            }
            Arc::clone(clients.entry(key).or_insert_with(|| {
                Arc::new(Mutex::new(Slot {
                    used: Instant::now(),
                    binding: binding.clone(),
                    client: None,
                }))
            }))
        };
        let mut slot = loop {
            if Instant::now() >= deadline {
                return Err(UNAVAILABLE_MCP.into());
            }
            if let Ok(guard) = slot.try_lock() {
                break guard;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        if bindings(ctx)?.get(name) != Some(binding) {
            return Err(UNAVAILABLE_MCP.into());
        }
        if &slot.binding != binding {
            slot.client = None;
            slot.binding = binding.clone();
        }
        if slot.client.is_none() {
            slot.client = Some(Client::connect(ctx, name, binding, deadline)?);
        }
        let result = work(slot.client.as_mut().unwrap());
        if slot.client.as_ref().is_some_and(|c| c.wire.disconnected()) {
            slot.client = None;
        }
        slot.used = Instant::now();
        result
    }
}

pub(super) fn list(ctx: &Ctx) -> Result<Vec<Value>, String> {
    if ctx.actor.chat.is_empty() {
        return Ok(Vec::new());
    }
    let bindings = bindings(ctx).inspect_err(|_| failure(ctx, UNAVAILABLE_MCP))?;
    if bindings.is_empty() {
        return Ok(Vec::new());
    }
    let engine = ctx.gateway(|g| Arc::clone(&g.mcp.code))?;
    let deadline = Instant::now() + DISCOVERY;
    let mut out = BTreeMap::new();
    let mut bytes = 0;
    for (name, binding) in &bindings {
        if Instant::now() >= deadline {
            break;
        }
        let listed = engine
            .connected
            .use_client(ctx, name, binding, deadline, |c| {
                for (alias, tool) in &c.tools {
                    if server(&bindings, alias) == Some(name.as_str()) {
                        bytes += tool.to_string().len();
                        if bytes > CATALOG || out.len() >= MAX_TOOLS {
                            break;
                        }
                        let mut tool = tool.clone();
                        tool["name"] = json!(alias);
                        out.insert(alias.clone(), tool);
                    }
                }
                Ok(())
            });
        if listed.is_err() {
            failure(ctx, UNAVAILABLE_MCP);
        }
        if bytes > CATALOG || out.len() >= MAX_TOOLS {
            break;
        }
    }
    Ok(out.into_values().collect())
}

pub(super) fn call(ctx: &Ctx, name: &str, input: Value) -> Result<Value, String> {
    let result = (|| {
        let bindings = bindings(ctx)?;
        let server = server(&bindings, name).ok_or(UNKNOWN_MCP)?;
        let binding = &bindings[server];
        let engine = ctx.gateway(|g| Arc::clone(&g.mcp.code))?;
        let deadline = Instant::now() + CALL_TIMEOUT;
        engine
            .connected
            .use_client(ctx, server, binding, deadline, |c| {
                let tool = c.tools.get(name).ok_or(UNKNOWN_MCP)?;
                let args = json!({"name":tool["name"],"arguments":input});
                let reply = c
                    .request(ctx, binding, "tools/call", args, deadline)
                    .map_err(|_| CALL_FAILED)?;
                if !reply["error"].is_null() {
                    let error = &reply["error"];
                    let detail = c.error_detail(error["message"].as_str().unwrap_or(""), &input);
                    let code = error["code"].as_i64().unwrap_or_default();
                    return Err(format!("{CALL_FAILED} (JSON-RPC {code}){detail}"));
                }
                let result = &reply["result"];
                let text = text_content(result);
                if result["isError"] == true {
                    let detail = c.error_detail(text.as_deref().unwrap_or_default(), &input);
                    return Err(format!("{CALL_FAILED}{detail}"));
                }
                let out = result
                    .get("structuredContent")
                    .filter(|v| !v.is_null())
                    .cloned()
                    .unwrap_or_else(|| text.map_or_else(|| result.clone(), Value::String));
                let data = out.to_string();
                if data.len() > RESULT || c.reflected(&data) {
                    return Err(CALL_FAILED.into());
                }
                Ok(out)
            })
    })();
    if result.is_err() {
        failure(ctx, CALL_FAILED);
    }
    result
}

fn text_content(value: &Value) -> Option<String> {
    let text = value["content"]
        .as_array()?
        .iter()
        .map(|item| {
            if item["type"] != "text" {
                return None;
            }
            item["text"].as_str()
        })
        .collect::<Option<Vec<_>>>()?;
    Some(text.join("\n"))
}

impl Client {
    fn connect(
        ctx: &Ctx,
        name: &str,
        binding: &Binding,
        deadline: Instant,
    ) -> Result<Self, String> {
        let secret = secret(ctx, binding, None)?;
        let mut sent = Vec::new();
        let wire = transport::Transport::open(binding, secret.as_ref(), &mut sent, deadline)?;
        let mut c = Self {
            wire,
            tools: BTreeMap::new(),
            sent,
            next_id: 0,
            generation: secret.map_or(0, |s| s.generation),
            publishes_skills: false,
        };
        let response = c.request(ctx, binding, "initialize", json!({
            "protocolVersion": VERSIONS[0], "capabilities": {"extensions": {skills::EXTENSION: {}}}, "clientInfo": {"name":"agentpack","version":"1"},
        }), deadline)?;
        let version = response["result"]["protocolVersion"]
            .as_str()
            .filter(|v| VERSIONS.contains(v))
            .ok_or(UNAVAILABLE_MCP)?;
        c.publishes_skills =
            response["result"]["capabilities"]["extensions"][skills::EXTENSION].is_object();
        c.wire.initialized(version, deadline)?;
        let mut collisions = BTreeSet::new();
        let mut visited = BTreeSet::new();
        let mut params = json!({});
        let mut bytes = 0;
        let prefix = server_prefix(name);
        loop {
            let page = c.request(ctx, binding, "tools/list", params, deadline)?;
            let tools = page["result"]["tools"].as_array().ok_or(UNAVAILABLE_MCP)?;
            for tool in tools {
                let data = tool.to_string();
                if data.len() > RESULT || c.reflected(&data) {
                    continue;
                }
                bytes += data.len();
                if bytes > CATALOG || c.tools.len() + collisions.len() >= MAX_TOOLS {
                    return Ok(c);
                }
                let Some(name) = tool["name"].as_str().filter(|n| !n.is_empty()) else {
                    continue;
                };
                let alias = format!("{prefix}{}", qualify(name));
                if c.tools.remove(&alias).is_some() {
                    collisions.insert(alias.clone());
                }
                if !collisions.contains(&alias) {
                    c.tools.insert(alias, tool.clone());
                }
            }
            let Some(cursor) = page["result"]["nextCursor"]
                .as_str()
                .filter(|s| !s.is_empty())
            else {
                break;
            };
            if visited.len() == MAX_TOOLS || !visited.insert(cursor.to_owned()) {
                return Err(UNAVAILABLE_MCP.into());
            }
            params = json!({"cursor":cursor});
        }
        Ok(c)
    }

    fn request(
        &mut self,
        ctx: &Ctx,
        binding: &Binding,
        method: &str,
        params: Value,
        deadline: Instant,
    ) -> Result<Value, String> {
        self.next_id += 1;
        let message = json!({"jsonrpc":"2.0","id":self.next_id,"method":method,"params":params});
        if let Some(delivery) = secret(ctx, binding, None)? {
            if binding.command.is_empty() && delivery.generation != self.generation {
                self.generation = delivery.generation;
                self.wire
                    .headers(binding, &delivery.headers, &mut self.sent);
            }
        }
        match self.wire.request(message.clone(), self.next_id, deadline) {
            Err(transport::Error::Unauthorized) if !binding.credential.is_empty() => {
                let delivery =
                    secret(ctx, binding, Some(self.generation))?.ok_or(UNAVAILABLE_MCP)?;
                self.wire
                    .headers(binding, &delivery.headers, &mut self.sent);
                self.generation = delivery.generation;
                self.wire
                    .request(message, self.next_id, deadline)
                    .map_err(|_| UNAVAILABLE_MCP.into())
            }
            reply => reply.map_err(|_| UNAVAILABLE_MCP.into()),
        }
    }

    fn reflected(&self, data: &str) -> bool {
        self.sent.iter().any(|secret| {
            let secret = secret.as_str();
            !secret.is_empty()
                && (data.contains(secret) || {
                    let escaped = json!(secret).to_string();
                    data.contains(&escaped[1..escaped.len() - 1])
                })
        })
    }

    fn error_detail(&self, detail: &str, input: &Value) -> String {
        let detail = detail.trim();
        if detail.is_empty() || self.reflected(detail) || contains_input(detail, input) {
            return String::new();
        }
        let limit = detail.floor_char_boundary(1021.min(detail.len()));
        let suffix = if limit < detail.len() { "…" } else { "" };
        format!(": {}{suffix}", &detail[..limit])
    }
}

fn contains_input(detail: &str, value: &Value) -> bool {
    match value {
        Value::String(text) => !text.is_empty() && detail.contains(text),
        Value::Array(values) => values.iter().any(|v| contains_input(detail, v)),
        Value::Object(values) => values.values().any(|v| contains_input(detail, v)),
        _ => false,
    }
}

pub(super) fn summary(description: &str) -> &str {
    let line = description.trim().lines().next().unwrap_or_default();
    let first = line.split_once(". ").map_or(line, |(first, _)| first);
    first.strip_suffix('.').unwrap_or(first)
}

pub(super) fn describe(description: &mut String, tools: &[Value]) {
    use std::fmt::Write;
    description.push_str(
        "Connected MCP tools (each returns its structured result, or its text as a string):\n",
    );
    for tool in tools.iter().take(60) {
        let schema = &tool["inputSchema"];
        let options: &[Value] = schema["anyOf"]
            .as_array()
            .filter(|v| !v.is_empty())
            .map_or(std::slice::from_ref(schema), Vec::as_slice);
        let mut accepts_string = false;
        let mut input = String::new();
        for option in options {
            if option.is_null() {
                break;
            }
            if option["type"] == "string" {
                accepts_string = true;
                continue;
            }
            let mut keys = Vec::new();
            if let Some(properties) = option["properties"].as_object() {
                for (key, property) in properties {
                    if required(option, key) {
                        keys.insert(0, key.to_owned());
                    } else if !property["description"]
                        .as_str()
                        .is_some_and(|s| s.starts_with("Alias of"))
                    {
                        keys.push(format!("{key}?"));
                    }
                }
            }
            input = format!(
                "{}{{{}}}",
                if accepts_string { "string | " } else { "" },
                keys.join(", ")
            );
            break;
        }
        if input.is_empty() && accepts_string {
            input = "string".into();
        }
        let name = tool["name"].as_str().unwrap_or_default();
        let summary = summary(tool["description"].as_str().unwrap_or_default());
        let _ = writeln!(description, "- {name}({input}): {summary}.");
    }
    if tools.len() > 60 {
        let _ = writeln!(
            description,
            "- and {} more; find them with tool_search.",
            tools.len() - 60
        );
    }
}

const TYPE_BUDGET: usize = 16 << 10;
const CUT: &str = "// …declaration truncated to 16 KiB\n";

pub(super) fn declaration(tool: &Value) -> String {
    let name = tool["name"].as_str().unwrap_or_default();
    let build = |input: &str, output: &str| {
        format!("declare function {name}(input: {input}): Promise<{output}>;\n")
    };
    if name.len() + CUT.len() + 64 > TYPE_BUDGET {
        return CUT.into();
    }
    let (input, a) = ts(&tool["inputSchema"], 0);
    let mut line = build(&input, "unknown");
    if line.len() + CUT.len() > TYPE_BUDGET {
        return build("unknown", "unknown") + CUT;
    }
    let summary = summary(tool["description"].as_str().unwrap_or_default());
    if !summary.is_empty() {
        let comment = format!("/** {}. */\n", summary.replace("*/", ""));
        if line.len() + comment.len() + CUT.len() > TYPE_BUDGET {
            return line + CUT;
        }
        line.insert_str(0, &comment);
    }
    if a {
        line.push_str(CUT);
    }
    line
}

fn required(schema: &Value, key: &str) -> bool {
    schema["required"]
        .as_array()
        .is_some_and(|fields| fields.iter().any(|field| field == key))
}

fn ts(schema: &Value, depth: usize) -> (String, bool) {
    if depth > 12 {
        return ("unknown".into(), false);
    }
    if let Some(values) = schema["enum"].as_array().filter(|v| !v.is_empty()) {
        if values.iter().any(|v| v.is_array() || v.is_object()) {
            return ("unknown".into(), false);
        }
        return union(
            values
                .iter()
                .map(|v| (saved_sessions::escape_json(&v.to_string()), false)),
        );
    }
    if let Some(choices) = schema["anyOf"].as_array().filter(|v| !v.is_empty()) {
        return union(choices.iter().map(|choice| ts(choice, depth + 1)));
    }
    if let Some(types) = schema["type"].as_array().filter(|v| !v.is_empty()) {
        return union(
            types
                .iter()
                .map(|kind| ts_kind(kind.as_str().unwrap_or_default(), schema, depth)),
        );
    }
    ts_kind(schema["type"].as_str().unwrap_or_default(), schema, depth)
}

fn union(parts: impl Iterator<Item = (String, bool)>) -> (String, bool) {
    let mut merged = String::new();
    let mut cut = false;
    for (part, clipped) in parts {
        if merged.len() + part.len() + 3 > TYPE_BUDGET {
            return ("unknown".into(), true);
        }
        if !merged.is_empty() {
            merged.push_str(" | ");
        }
        merged.push_str(&part);
        cut |= clipped;
    }
    (merged, cut)
}

fn ts_kind(kind: &str, schema: &Value, depth: usize) -> (String, bool) {
    use std::fmt::Write;
    match kind {
        "array" => {
            let (item, cut) = ts(&schema["items"], depth + 1);
            let item = if item.contains(" | ") {
                format!("({item})[]")
            } else {
                format!("{item}[]")
            };
            (item, cut)
        }
        "integer" | "number" => ("number".into(), false),
        "string" | "boolean" | "null" => (kind.into(), false),
        "object" | "" => {
            let Some(fields) = schema["properties"]
                .as_object()
                .filter(|fields| !fields.is_empty())
            else {
                return (
                    if kind.is_empty() {
                        "unknown"
                    } else {
                        "Record<string, unknown>"
                    }
                    .into(),
                    false,
                );
            };
            static IDENT: LazyLock<regex::Regex> =
                LazyLock::new(|| regex::Regex::new(r"^[A-Za-z_$][A-Za-z0-9_$]*$").unwrap());
            let mut out = "{\n".to_owned();
            let mut cut = false;
            for (key, property) in fields {
                let (ty, clipped) = ts(property, depth + 1);
                let description = property["description"].as_str().unwrap_or_default();
                if out.len() + key.len() + ty.len() + description.len() + 20 > TYPE_BUDGET {
                    return ("unknown".into(), true);
                }
                if !description.is_empty() {
                    let _ = writeln!(out, "  /** {} */", description.replace("*/", ""));
                }
                let optional = if required(schema, key) { "" } else { "?" };
                let key = if IDENT.is_match(key) {
                    key.to_owned()
                } else {
                    saved_sessions::escape_json(&json!(key).to_string())
                };
                let _ = writeln!(out, "  {key}{optional}: {ty};");
                cut |= clipped;
            }
            out.push('}');
            (out, cut)
        }
        _ => ("unknown".into(), false),
    }
}
