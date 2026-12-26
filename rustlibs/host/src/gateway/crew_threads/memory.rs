use super::*;
use serde_json::{json, Value};

mod screen;
#[cfg(test)]
mod tests;
mod tools;

pub(in crate::gateway) use screen::screen_text;
pub(in crate::gateway) use tools::{
    call, select, validate_selection, MemoryReceiptEntry, MemorySelection,
};

const INVALID_MEMORY: Failure = (400, "invalid_memory");
const CREDENTIAL: Failure = (400, "memory_contains_credential");
const CONFLICT: Failure = (409, "memory_conflict");
const UNAVAILABLE_MEMORY: Failure = (500, "memory_unavailable");
const SCOPES: &[&str] = &["owner", "agent", "project", "thread"];
const STATUSES: &[&str] = &["proposed", "active", "unsure", "superseded", "forgotten"];
const COLUMNS: &str = "id,scope,scope_id,kind,text,stated,supersedes,author,source_thread,source_seq,source_quote,valid_from,recorded_at,coalesce((SELECT uses FROM crew_memory_use WHERE id=crew_memories.id),0),state";
const ACTIVE: &str = "json_extract(state,'$.status')='active'";

#[derive(Default)]
struct Memory {
    id: String,
    scope: String,
    scope_id: String,
    kind: String,
    text: String,
    stated: bool,
    supersedes: String,
    author: String,
    source_thread: String,
    source_seq: i64,
    source_quote: String,
    valid_from: i64,
    recorded_at: i64,
    uses: i64,
    state: MemoryState,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct MemoryState {
    status: String,
    pinned: bool,
    valid_to: i64,
    rev: i64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    forget_requested: bool,
}

impl Memory {
    fn scan(row: &mut &[u8]) -> Result<Self, String> {
        Ok(Self {
            id: db_string(row)?,
            scope: db_string(row)?,
            scope_id: db_string(row)?,
            kind: db_string(row)?,
            text: db_string(row)?,
            stated: take_integer(row)? != 0,
            supersedes: db_string(row)?,
            author: db_string(row)?,
            source_thread: db_string(row)?,
            source_seq: take_integer(row)?,
            source_quote: db_string(row)?,
            valid_from: take_integer(row)?,
            recorded_at: take_integer(row)?,
            uses: take_integer(row)?,
            state: decode(&db_string(row)?)?,
        })
    }

    fn owner(text: String, kind: String, scope: String, scope_id: String, pinned: bool) -> Self {
        Self {
            text,
            kind,
            scope,
            scope_id,
            stated: true,
            author: "owner".into(),
            state: MemoryState {
                status: "active".into(),
                pinned,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn response(&self) -> Value {
        let forgotten = self.state.status == "forgotten";
        let mut value = json!({
            "id": self.id, "scope": self.scope, "scope_id": self.scope_id, "kind": self.kind,
            "text": if forgotten { "" } else { &self.text }, "stated": self.stated,
            "supersedes": self.supersedes, "author": self.author, "source_thread": self.source_thread,
            "source_seq": self.source_seq, "source_quote": if forgotten { "" } else { &self.source_quote },
            "valid_from": memory_date(self.valid_from), "recorded_at": memory_date(self.recorded_at),
            "uses": self.uses, "status": self.state.status, "pinned": self.state.pinned, "rev": self.state.rev,
        });
        if self.state.valid_to != 0 {
            value["valid_to"] = json!(memory_date(self.state.valid_to));
        }
        if self.state.forget_requested {
            value["forget_requested"] = json!(true);
        }
        value
    }
}

fn memory_date(ms: i64) -> String {
    if ms == 0 {
        "1970-01-01T00:00:00Z".into()
    } else {
        date(ms)
    }
}

fn load(db: &mut Handle, account: &[u8], id: &str) -> Result<Memory, Failure> {
    memories(db, "account=? AND id=?", &[account, &text_param(id)])?
        .pop()
        .ok_or(NOT_FOUND)
}

fn memories(db: &mut Handle, filter: &str, params: &[&[u8]]) -> Result<Vec<Memory>, Failure> {
    rows(
        db,
        &format!("SELECT {COLUMNS} FROM crew_memories WHERE {filter}"),
        params,
        15,
        Memory::scan,
    )
    .map_err(|_| UNAVAILABLE_MEMORY)
}

fn mutate(db: &mut Handle, args: &[&[u8]]) -> Result<(), Failure> {
    exec(db, args).map_err(|_| UNAVAILABLE_MEMORY)
}

fn exists(db: &mut Handle, sql: &[u8], args: &[&[u8]]) -> Result<bool, Failure> {
    integer_query(db, sql, args)
        .map(|result| result == Some(1))
        .map_err(|_| UNAVAILABLE_MEMORY)
}

fn set_state(db: &mut Handle, account: &[u8], memory: &mut Memory) -> Result<(), Failure> {
    memory.state.rev = memory.state.rev.checked_add(1).ok_or(CONFLICT)?;
    mutate(
        db,
        &[
            b"UPDATE crew_memories SET state=? WHERE account=? AND id=?",
            &write::json_param(&memory.state).map_err(|_| UNAVAILABLE_MEMORY)?,
            account,
            &text_param(&memory.id),
        ],
    )
}

fn supersede(db: &mut Handle, account: &[u8], next: &Memory, at: i64) -> Result<(), Failure> {
    let mut prev = load(db, account, &next.supersedes)?;
    if prev.scope != next.scope
        || prev.scope_id != next.scope_id
        || prev.state.status != "active"
        || prev.stated && !next.stated
    {
        return Err(CONFLICT);
    }
    prev.state.status = "superseded".into();
    prev.state.valid_to = at;
    prev.state.forget_requested = false;
    set_state(db, account, &mut prev)
}

fn reject_forgotten(db: &mut Handle, account: &[u8], memory: &Memory) -> Result<(), Failure> {
    if exists(db, b"SELECT EXISTS(SELECT 1 FROM crew_memories WHERE account=? AND scope=? AND scope_id=? AND text=? AND json_extract(state,'$.status')='forgotten')",
        &[account, &text_param(&memory.scope), &text_param(&memory.scope_id), &text_param(&memory.text)])? {
        return Err(CONFLICT);
    }
    Ok(())
}

fn insert(db: &mut Handle, incarnation: &str, mut m: Memory) -> Result<Memory, Failure> {
    if go_trim(&m.text).is_empty()
        || m.text.len() > 500
        || m.source_quote.len() > 300
        || !SCOPES.contains(&m.scope.as_str())
        || !["preference", "fact", "decision", "lesson"].contains(&m.kind.as_str())
        || !["active", "proposed", "unsure"].contains(&m.state.status.as_str())
        || m.author.is_empty()
    {
        return Err(INVALID_MEMORY);
    }
    let account = &text_param(incarnation);
    m.id = new_id().map_err(|_| UNAVAILABLE_MEMORY)?;
    m.recorded_at = now_ms().map_err(|_| UNAVAILABLE_MEMORY)?;
    m.state.rev = 1;
    m.state.valid_to = 0;
    if m.valid_from == 0 {
        m.valid_from = m.recorded_at;
    }
    screen_text(db, incarnation, &[&m.text, &m.source_quote])?;
    let scope_id = &text_param(&m.scope_id);
    match m.scope.as_str() {
        "owner" if !m.scope_id.is_empty() => return Err(INVALID_MEMORY),
        "project" if m.scope_id.is_empty() => return Err(INVALID_MEMORY),
        "agent" => {
            agents::agent(db, account, &m.scope_id).map_err(store_failure)?;
        }
        "thread" => {
            thread(db, account, scope_id).map_err(store_failure)?;
        }
        _ => {}
    }
    if (!m.source_thread.is_empty() || m.source_seq != 0 || !m.source_quote.is_empty())
        && !exists(
            db,
            b"SELECT EXISTS(SELECT 1 FROM crew_items WHERE account=? AND thread_id=? AND seq=?)",
            &[
                account,
                &text_param(&m.source_thread),
                &integer(m.source_seq),
            ],
        )?
    {
        return Err(NOT_FOUND);
    }
    if !m.supersedes.is_empty() {
        if m.state.status == "active" {
            supersede(db, account, &m, m.recorded_at)?;
        } else {
            let prev = load(db, account, &m.supersedes)?;
            if prev.scope != m.scope || prev.scope_id != m.scope_id {
                return Err(CONFLICT);
            }
        }
    }
    mutate(db, &[b"INSERT INTO crew_memories(state,id,account,scope,scope_id,kind,text,stated,supersedes,author,source_thread,source_seq,source_quote,valid_from,recorded_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
        &write::json_param(&m.state).map_err(|_| UNAVAILABLE_MEMORY)?, &text_param(&m.id), account, &text_param(&m.scope), scope_id,
        &text_param(&m.kind), &text_param(&m.text), &integer(i64::from(m.stated)), &text_param(&m.supersedes),
        &text_param(&m.author), &text_param(&m.source_thread), &integer(m.source_seq), &text_param(&m.source_quote),
        &integer(m.valid_from), &integer(m.recorded_at)])?;
    Ok(m)
}

fn update(db: &mut Handle, incarnation: &str, id: &str, change: Change) -> Result<Memory, Failure> {
    let account = &text_param(incarnation);
    let mut m = load(db, account, id)?;
    let now = now_ms().map_err(|_| UNAVAILABLE_MEMORY)?;
    if change.rev.is_some_and(|rev| rev != m.state.rev) || m.state.status == "forgotten" {
        return Err(CONFLICT);
    }
    if matches!(change.op.as_str(), "approve" | "restore" | "pin" | "unpin") {
        screen_text(db, incarnation, &[&m.text, &m.source_quote])?;
    }
    match change.op.as_str() {
        "edit" if m.state.status == "active" => {
            let mut next = Memory::owner(
                go_trim(&change.text).into(),
                m.kind,
                m.scope,
                m.scope_id,
                m.state.pinned,
            );
            next.supersedes = m.id;
            return insert(db, incarnation, next);
        }
        "approve" if matches!(m.state.status.as_str(), "proposed" | "unsure") => {
            reject_forgotten(db, account, &m)?;
            if !m.supersedes.is_empty() {
                supersede(db, account, &m, now)?;
            }
            m.state.status = "active".into();
        }
        "dismiss" if m.state.forget_requested => m.state.forget_requested = false,
        "dismiss" if matches!(m.state.status.as_str(), "proposed" | "unsure") => {
            forget(&mut m, now)
        }
        "forget" => forget(&mut m, now),
        "pin" | "unpin" if m.state.status == "active" => m.state.pinned = change.op == "pin",
        "restore" if m.state.status == "superseded" => {
            restore(db, account, &m, now)?;
            m.state.status = "active".into();
            m.state.valid_to = 0;
            m.state.forget_requested = false;
        }
        "edit" | "approve" | "dismiss" | "pin" | "unpin" | "restore" => return Err(CONFLICT),
        _ => return Err(INVALID_MEMORY),
    }
    set_state(db, account, &mut m)?;
    Ok(m)
}

fn forget(m: &mut Memory, now: i64) {
    m.state.status = "forgotten".into();
    m.state.pinned = false;
    m.state.valid_to = now;
    m.state.forget_requested = false;
}

fn restore(db: &mut Handle, account: &[u8], memory: &Memory, now: i64) -> Result<(), Failure> {
    const FAMILY: &str = "WITH RECURSIVE ancestors(id,supersedes) AS (
        SELECT id,supersedes FROM crew_memories WHERE account=?1 AND id=?2
        UNION SELECT m.id,m.supersedes FROM crew_memories m JOIN ancestors a ON m.id=a.supersedes WHERE m.account=?1
        ), family(id) AS (
        SELECT id FROM ancestors
        UNION SELECT m.id FROM crew_memories m JOIN family f ON m.supersedes=f.id WHERE m.account=?1
        ) ";
    let active = format!("WHERE account=?1 AND id IN (SELECT id FROM family) AND {ACTIVE}");
    let id = &text_param(&memory.id);
    if !memory.stated
        && exists(
            db,
            format!("{FAMILY}SELECT EXISTS(SELECT 1 FROM crew_memories {active} AND stated=1)")
                .as_bytes(),
            &[account, id],
        )?
    {
        return Err(CONFLICT);
    }
    mutate(db, &[format!("{FAMILY}UPDATE crew_memories SET state=json_set(state,'$.status','superseded','$.valid_to',?3,'$.rev',json_extract(state,'$.rev')+1,'$.forget_requested',json('false')) {active}").as_bytes(),
        account, id, &integer(now)])
}

fn go_space(c: char) -> bool {
    c.is_whitespace() // Rust and Go use Unicode's White_Space property.
}

fn go_trim(s: &str) -> &str {
    s.trim_matches(go_space)
}

fn store_failure(failure: Failure) -> Failure {
    match failure {
        NOT_FOUND => NOT_FOUND,
        _ => UNAVAILABLE_MEMORY,
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Save {
    #[serde(deserialize_with = "nullable")]
    text: String,
    #[serde(deserialize_with = "nullable")]
    kind: String,
    #[serde(deserialize_with = "nullable")]
    scope: String,
    #[serde(deserialize_with = "nullable")]
    scope_id: String,
    #[serde(deserialize_with = "nullable")]
    pinned: bool,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Change {
    #[serde(deserialize_with = "nullable")]
    op: String,
    #[serde(deserialize_with = "nullable")]
    text: String,
    rev: Option<i64>,
}

fn read_body<T: Default + DeserializeOwned>(request: &mut Request) -> Result<T, Failure> {
    read_input_limit::<Option<T>>(request, 4096)
        .map(Option::unwrap_or_default)
        .map_err(|_| INVALID_MEMORY)
}

fn memory_failure(failure: Failure) -> Failure {
    match failure {
        INVALID_MEMORY | CREDENTIAL | CONFLICT | NOT_FOUND => failure,
        _ => UNAVAILABLE_MEMORY,
    }
}

pub(in crate::gateway) fn list(db: &mut Handle, _: &std::path::Path, call: &Call) -> Result<Reply, Failure> {
    memory_reply(transaction(db, false, |db| {
        let account = super::account(db, call)?;
        let scope = call.arg("scope").unwrap_or_default();
        let scope_id = call.arg("scope_id").unwrap_or_default();
        let status = call.arg("status").unwrap_or_default();
        if !scope.is_empty() && !SCOPES.contains(&scope)
            || !status.is_empty() && !STATUSES.contains(&status)
        {
            return Err(INVALID_MEMORY);
        }
        let all = memories(db, "account=?1 AND (?2='' OR scope=?2) AND (?3='' OR scope_id=?3) AND (?4='' OR json_extract(state,'$.status')=?4) ORDER BY recorded_at DESC,id",
            &[&account, &text_param(scope), &text_param(scope_id), &text_param(status)])?;
        Ok(json!({"memories": all.iter().map(Memory::response).collect::<Vec<_>>()}))
    }))
}

pub(in crate::gateway) fn serve(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let result = match request.method() {
        Method::Post | Method::Patch => {
            let patch = request.method() == &Method::Patch;
            let caller = transaction(g.db, false, |db| {
                super::super::account(db, call).and_then(|a| {
                    if a.owner && !a.incarnation.is_empty() {
                        Ok(a.incarnation)
                    } else {
                        Err(NOT_FOUND)
                    }
                })
            });
            caller.and_then(|caller| {
                if patch {
                    let change: Change = read_body(request)?;
                    let id = call.param("id")?;
                    transaction(g.db, true, |db| {
                        write::same_account(db, call, &text_param(&caller))?;
                        update(db, &caller, &id, change).map(|m| m.response())
                    })
                } else {
                    let save: Save = read_body(request)?;
                    let memory = Memory::owner(
                        go_trim(&save.text).into(),
                        save.kind,
                        save.scope,
                        save.scope_id,
                        save.pinned,
                    );
                    transaction(g.db, true, |db| {
                        write::same_account(db, call, &text_param(&caller))?;
                        insert(db, &caller, memory).map(|m| m.response())
                    })
                }
            })
        }
        _ => Err(NOT_FOUND),
    };
    memory_reply(result)
}

fn memory_reply(result: Result<serde_json::Value, Failure>) -> Result<Reply, Failure> {
    match result {
        Ok(value) => Ok(json_response(
            render(&value).map_err(|_| UNAVAILABLE_MEMORY)?,
        )),
        Err(failure) => Ok(crew_error(memory_failure(failure))),
    }
}
