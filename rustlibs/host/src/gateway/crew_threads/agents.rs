use super::*;
use serde::de::{Deserializer, MapAccess, Visitor};

const NAMES: &str = "Pip Juno Moss Fern Otis Ada Alfie Alma Ari Bea Birdie Bo Cleo Coco Dot Echo Finn Flora Gus Hazel Indie Iris Kit Lou Luna Mabel Milo Nell Nico Olive Ori Poppy Remy Rio Rue Sage Sid Sol Tess Wren";
const AGENT: &str = "SELECT id,created_at,spec FROM crew_agents WHERE account=?";

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Project {
    #[serde(deserialize_with = "nullable")]
    project_key: String,
    machines: Option<Vec<String>>,
}

// Field order matches Go's state.CrewAgent, which owns the replicated spec bytes.
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Agent {
    pub(super) id: String,
    #[serde(deserialize_with = "nullable")]
    pub(super) created_at: i64,
    #[serde(deserialize_with = "nullable")]
    pub(super) name: String,
    #[serde(deserialize_with = "nullable")]
    pub(super) seed: String,
    traits: Option<Box<RawValue>>,
    #[serde(deserialize_with = "nullable")]
    pub(super) harness: String,
    #[serde(deserialize_with = "nullable")]
    pub(super) model: String,
    #[serde(deserialize_with = "nullable")]
    pub(super) instructions: String,
    #[serde(deserialize_with = "nullable")]
    pub(super) job: String,
    pub(super) handles: Option<Vec<String>>,
    #[serde(deserialize_with = "nullable")]
    pub(super) hands_off: String,
    #[serde(deserialize_with = "nullable")]
    pub(super) done_when: String,
    #[serde(deserialize_with = "nullable")]
    pub(super) builds: String,
    #[serde(deserialize_with = "nullable")]
    pub(super) builds_max: i64,
    projects: Option<Vec<Project>>,
    pub(super) exclude_projects: Option<Vec<String>>,
    pub(super) exclude_machines: Option<Vec<String>>,
    pub(super) connectors: Option<Vec<String>>,
    #[serde(deserialize_with = "nullable")]
    pub(super) rev: i64,
    #[serde(deserialize_with = "nullable")]
    pub(super) retired_at: i64,
}

impl Agent {
    // AllowsBuild: exclusions always apply, and a non-empty legacy projects list still restricts
    // Builds to its projects and machines. An empty machine checks only the project.
    pub(super) fn allows_build(&self, project: &str, machine: &str) -> bool {
        let has = |list: &Option<Vec<String>>, v: &str| {
            list.as_deref().unwrap_or_default().iter().any(|x| x == v)
        };
        if has(&self.exclude_projects, project)
            || !machine.is_empty() && has(&self.exclude_machines, machine)
        {
            return false;
        }
        let projects = self.projects.as_deref().unwrap_or_default();
        projects.is_empty()
            || projects.iter().any(|p| {
                p.project_key == project && (machine.is_empty() || has(&p.machines, machine))
            })
    }
}

#[derive(Serialize)]
struct Workspace {
    node: String,
    path: String,
}

#[derive(Serialize)]
struct Shown<'a> {
    id: &'a str,
    name: &'a str,
    traits: &'a Option<Box<RawValue>>,
    harness: &'a str,
    model: &'a str,
    instructions: &'a str,
    job: &'a str,
    handles: &'a Option<Vec<String>>,
    hands_off: &'a str,
    done_when: &'a str,
    builds: &'a str,
    builds_max: i64,
    projects: &'a Option<Vec<Project>>,
    exclude_projects: &'a Option<Vec<String>>,
    exclude_machines: &'a Option<Vec<String>>,
    connectors: &'a Option<Vec<String>>,
    rev: i64,
    seed: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    created_at: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    retired_at: String,
    workspace: Workspace,
}

fn scan(row: &mut &[u8]) -> Result<Agent, String> {
    let id = db_string(row)?;
    let created_at = take_integer(row)?;
    let mut agent: Agent = decode(&db_string(row)?)?;
    if let Some(traits) = agent.traits.take() {
        agent.traits = Some(compact_raw(traits.get().to_owned()).map_err(|e| e.to_string())?);
    }
    agent.id = id;
    agent.created_at = created_at;
    Ok(agent)
}

pub(super) fn agents(db: &mut Handle, account: &[u8]) -> Result<Vec<Agent>, Failure> {
    rows(
        db,
        &format!("{AGENT} ORDER BY created_at,id"),
        &[account],
        3,
        scan,
    )
}

pub(super) fn agent(db: &mut Handle, account: &[u8], id: &str) -> Result<Agent, Failure> {
    rows(
        db,
        &format!("{AGENT} AND id=?"),
        &[account, &text_param(id)],
        3,
        scan,
    )?
    .pop()
    .ok_or(NOT_FOUND)
}

fn show<'a>(
    db: &mut Handle,
    home: &std::path::Path,
    agent: &'a Agent,
) -> Result<Shown<'a>, Failure> {
    let path = super::workspace(home, &agent.id)?;
    Ok(Shown {
        id: &agent.id,
        name: &agent.name,
        traits: &agent.traits,
        harness: &agent.harness,
        model: &agent.model,
        instructions: &agent.instructions,
        job: &agent.job,
        handles: &agent.handles,
        hands_off: &agent.hands_off,
        done_when: &agent.done_when,
        builds: &agent.builds,
        builds_max: agent.builds_max,
        projects: &agent.projects,
        exclude_projects: &agent.exclude_projects,
        exclude_machines: &agent.exclude_machines,
        connectors: &agent.connectors,
        rev: agent.rev,
        seed: agent.seed.parse().unwrap_or_default(),
        created_at: date(agent.created_at),
        retired_at: date(agent.retired_at),
        workspace: Workspace {
            node: write::local_node(db)?,
            path: path.to_string_lossy().into_owned(),
        },
    })
}

pub(in super::super) fn create(g: &mut Gateway, request: &mut Request, call: &Call) -> Result<Reply, Failure> {
    respond(save(g.db, request, call, g.archive.home, None).map(Some))
}

pub(in super::super) fn list(db: &mut Handle, home: &std::path::Path, call: &Call) -> Result<Reply, Failure> {
    read(db, call, |db, account| {
        #[derive(Serialize)]
        struct List<'a> {
            agents: Vec<Shown<'a>>,
        }
        let saved = agents(db, account)?;
        let agents = saved
            .iter()
            .map(|agent| show(db, home, agent))
            .collect::<Result<_, _>>()?;
        render(&List { agents })
    })
}

pub(in super::super) fn detail(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let id = call.param("id")?;
    if *request.method() == Method::Delete {
        return respond(retire(g.db, request, call, &id).map(|()| None));
    }
    respond(save(g.db, request, call, g.archive.home, Some(&id)).map(Some))
}

fn retire(db: &mut Handle, request: &mut Request, call: &Call, id: &str) -> Result<(), Failure> {
    let (account, _) = write::write_body(db, request, call)?;
    transaction(db, true, |db| {
        write::same_account(db, call, &account)?;
        let mut agent = agent(db, &account, id)?;
        if agent.retired_at != 0 {
            return Ok(());
        }
        agent.retired_at = now_ms()?;
        update(db, &account, &mut agent)
    })
}

pub(super) fn update(db: &mut Handle, account: &[u8], agent: &mut Agent) -> Result<(), Failure> {
    agent.rev = write::revision(agent.rev)?;
    write::mutate(
        db,
        &[
            b"UPDATE crew_agents SET spec=? WHERE account=? AND id=?",
            &write::json_param(agent)?,
            account,
            &text_param(&agent.id),
        ],
    )
}

/// Overlay of a request body on the saved agent, with Go's case-insensitive keys.
struct Input<'a> {
    agent: &'a mut Agent,
    seed: Option<Box<RawValue>>,
    connectors: Option<Vec<String>>,
}

impl<'de> serde::de::DeserializeSeed<'de> for &mut Input<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_option(self)
    }
}

impl<'de> Visitor<'de> for &mut Input<'_> {
    type Value = ();

    fn expecting(&self, out: &mut std::fmt::Formatter) -> std::fmt::Result {
        out.write_str("a Crew agent")
    }

    fn visit_none<E>(self) -> Result<(), E> {
        Ok(())
    }

    fn visit_unit<E>(self) -> Result<(), E> {
        Ok(())
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_map(self)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut fields: A) -> Result<(), A::Error> {
        fn text<'de, A: MapAccess<'de>>(fields: &mut A, out: &mut String) -> Result<(), A::Error> {
            if let Some(value) = fields.next_value::<Option<String>>()? {
                *out = value;
            }
            Ok(())
        }
        fn number<'de, A: MapAccess<'de>>(fields: &mut A, out: &mut i64) -> Result<(), A::Error> {
            if let Some(value) = fields.next_value::<Option<i64>>()? {
                *out = value;
            }
            Ok(())
        }
        fn list<'de, A: MapAccess<'de>>(fields: &mut A) -> Result<Option<Vec<String>>, A::Error> {
            Ok(fields
                .next_value::<Option<Vec<Option<String>>>>()?
                .map(|values| values.into_iter().map(Option::unwrap_or_default).collect()))
        }
        let agent = &mut *self.agent;
        while let Some(key) = fields.next_key::<String>()? {
            match key.to_ascii_lowercase().as_str() {
                "id" => text(&mut fields, &mut agent.id)?,
                "created_at" => number(&mut fields, &mut agent.created_at)?,
                "name" => text(&mut fields, &mut agent.name)?,
                "seed" => self.seed = Some(fields.next_value()?),
                "traits" => {
                    let raw = fields.next_value::<Box<RawValue>>()?;
                    agent.traits =
                        Some(compact_raw(raw.get().to_owned()).map_err(serde::de::Error::custom)?);
                }
                "harness" => text(&mut fields, &mut agent.harness)?,
                "model" => text(&mut fields, &mut agent.model)?,
                "instructions" => text(&mut fields, &mut agent.instructions)?,
                "job" => text(&mut fields, &mut agent.job)?,
                "handles" => agent.handles = list(&mut fields)?,
                "hands_off" => text(&mut fields, &mut agent.hands_off)?,
                "done_when" => text(&mut fields, &mut agent.done_when)?,
                "builds" => text(&mut fields, &mut agent.builds)?,
                "builds_max" => number(&mut fields, &mut agent.builds_max)?,
                "projects" => {
                    agent.projects = fields
                        .next_value::<Option<Vec<Option<Project>>>>()?
                        .map(|values| values.into_iter().map(Option::unwrap_or_default).collect())
                }
                "exclude_projects" => agent.exclude_projects = list(&mut fields)?,
                "exclude_machines" => agent.exclude_machines = list(&mut fields)?,
                "connectors" => self.connectors = list(&mut fields)?,
                "rev" => number(&mut fields, &mut agent.rev)?,
                "retired_at" => number(&mut fields, &mut agent.retired_at)?,
                _ => {
                    fields.next_value::<serde::de::IgnoredAny>()?;
                }
            }
        }
        Ok(())
    }
}

fn save(
    db: &mut Handle,
    request: &mut Request,
    call: &Call,
    home: &std::path::Path,
    id: Option<&str>,
) -> Result<String, Failure> {
    let (account, body) = write::write_body(db, request, call)?;
    transaction(db, true, |db| {
        write::same_account(db, call, &account)?;
        let mut agent = match id {
            Some(id) => Agent {
                rev: 0,
                ..agent(db, &account, id)?
            },
            None => Agent {
                builds_max: 1,
                ..Agent::default()
            },
        };
        let mut input = Input {
            agent: &mut agent,
            seed: None,
            connectors: None,
        };
        let mut decoder = serde_json::Deserializer::from_slice(&body);
        serde::de::DeserializeSeed::deserialize(&mut input, &mut decoder)
            .and_then(|()| decoder.end())
            .map_err(|_| INVALID)?;
        let Input {
            seed, connectors, ..
        } = input;
        if let Some(connectors) = connectors {
            if !matches!(
                call.caller,
                Caller::Browser | Caller::Cli | Caller::Peer { .. }
            ) {
                return Err(NOT_FOUND);
            }
            agent.connectors = Some(connectors);
        }
        if id.is_some() && agent.rev <= 0
            || id.is_none() && (!agent.id.is_empty() || agent.job.trim().is_empty())
        {
            return Err(INVALID);
        }
        agent.id = id.unwrap_or_default().into();
        if let Some(seed) = seed {
            // Go reads JSON null as the number zero.
            agent.seed = match serde_json::from_str::<Option<i64>>(seed.get()) {
                Ok(number) => number.unwrap_or_default().to_string(),
                Err(_) => serde_json::from_str::<String>(seed.get())
                    .ok()
                    .filter(|text| text.parse::<i64>().is_ok())
                    .ok_or(INVALID)?,
            };
        }
        if id.is_none() {
            name_new(db, &account, &mut agent)?;
        }
        validate(&agent)?;
        store(db, &account, agent).and_then(|agent| render(&show(db, home, &agent)?))
    })
}

fn name_new(db: &mut Handle, account: &[u8], agent: &mut Agent) -> Result<(), Failure> {
    if agent.seed.is_empty() {
        let mut random = [0; 8];
        getrandom::fill(&mut random).map_err(|_| crew_failure())?;
        agent.seed = (u64::from_le_bytes(random) % 1_000_000).to_string();
    }
    if !agent.name.trim().is_empty() {
        return Ok(());
    }
    let taken: Vec<String> = agents(db, account)?
        .into_iter()
        .filter(|agent| agent.retired_at == 0)
        .map(|agent| agent.name.trim().to_lowercase())
        .collect();
    let names: Vec<&str> = NAMES.split(' ').collect();
    let n = names.len() as i64;
    let start = agent.seed.parse::<i64>().unwrap_or_default().rem_euclid(n) as usize;
    let free = |name: &str| !taken.contains(&name.to_lowercase());
    agent.name = (0..names.len())
        .map(|offset| names[(start + offset) % names.len()].to_owned())
        .chain((2..).map(|number| format!("{} {number}", names[start])))
        .find(|name| free(name))
        .unwrap_or_default();
    Ok(())
}

pub(super) fn validate(agent: &Agent) -> Result<(), Failure> {
    let handles = agent.handles.as_deref().unwrap_or_default();
    let model = &agent.model;
    let size = agent.instructions.len()
        + agent.job.len()
        + agent.hands_off.len()
        + agent.done_when.len()
        + handles.join(", ").len();
    if !matches!(
        agent.harness.as_str(),
        "" | "claude" | "codex" | "cursor" | "agent" | "opencode" | "grok" | "agy" | "omp"
    ) || model.len() > 512
        || model.trim() != model
        || model.chars().any(char::is_control)
        || agent.name.trim().is_empty()
        || handles.len() > 5
        || size > 7 << 10
    {
        return Err(INVALID);
    }
    Ok(())
}

fn store(db: &mut Handle, account: &[u8], mut agent: Agent) -> Result<Agent, Failure> {
    let connectors = agent.connectors.take().unwrap_or_default();
    if agent.builds_max < 0 || connectors.len() > 64 {
        return Err(INVALID);
    }
    if agent.builds.is_empty() {
        agent.builds = "ask".into();
    }
    let excluded = |list: &Option<Vec<String>>| list.as_ref().map_or(0, Vec::len) > 256;
    if !matches!(agent.builds.as_str(), "never" | "ask" | "auto")
        || excluded(&agent.exclude_projects)
        || excluded(&agent.exclude_machines)
    {
        return Err(INVALID);
    }
    let mut sorted = connectors;
    sorted.sort();
    sorted.dedup();
    agent.handles.get_or_insert_default();
    agent.projects.get_or_insert_default();
    agent.exclude_projects.get_or_insert_default();
    agent.exclude_machines.get_or_insert_default();
    let previous = if agent.id.is_empty() {
        if agent.rev != 0 || agent.retired_at != 0 {
            return Err(INVALID);
        }
        Vec::new()
    } else {
        let old = self::agent(db, account, &agent.id)?;
        if old.rev != agent.rev || old.retired_at != 0 {
            return Err(write::CONFLICT);
        }
        agent.created_at = old.created_at;
        agent.retired_at = 0;
        old.connectors.unwrap_or_default()
    };
    // Removed connections may stay in a saved spec until the owner clears them.
    for connector in sorted.iter().filter(|id| !previous.contains(id)) {
        let found = integer_query(db, b"SELECT EXISTS(SELECT 1 FROM mcp_credentials JOIN users ON users.email=mcp_credentials.account
            WHERE users.incarnation=? AND mcp_credentials.id=? AND kind IN ('header','oauth') AND match<>'')",
            &[account, &text_param(connector)]).map_err(|_| crew_failure())?;
        if found != Some(1) {
            return Err(INVALID);
        }
    }
    agent.connectors = Some(sorted);
    if agent.id.is_empty() {
        agent.id = new_id()?;
        agent.created_at = now_ms()?;
        agent.rev = 1;
        write::mutate(
            db,
            &[
                b"INSERT INTO crew_agents(spec,id,account,created_at) VALUES(?,?,?,?)",
                &write::json_param(&agent)?,
                &text_param(&agent.id),
                account,
                &integer(agent.created_at),
            ],
        )?;
    } else {
        update(db, account, &mut agent)?;
    }
    Ok(agent)
}
