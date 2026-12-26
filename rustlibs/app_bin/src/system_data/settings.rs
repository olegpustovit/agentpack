//! What System > Settings reads.
use super::{harness_name, now, read_problems, short_age, usage::clock, Data, OPEN_PROBLEMS};
use app_core::client::{Client, Error, ErrorKind};
use app_core::readers::{agents::{AgentAccount, SharedSignInState}, system_actions, system_panes};
use app_core::time::utc_time_ms;
use app_ui::settings;

/// The page, all but what may take a while: `late`. A part that fails keeps its place on the page.
pub(super) fn collect(client: &mut Client) -> Result<Vec<Data>, Error> {
    Ok(vec![
        network(client)?, Data::Defaults(client.agent_defaults()), shared_agents(client)?, git(client)?, connections(client)?,
        Data::Globals(client.global_action(None, None, app_core::readers::global_packages::Action::Read)),
        Data::Problems(OPEN_PROBLEMS, read_problems(client, &OPEN_PROBLEMS)),
    ])
}

/// The agents' own accounts, and what every machine's projects install.
pub(super) fn late(client: &mut Client) -> Result<Vec<Data>, Error> { Ok(vec![agents(client, false)?, installed(client)?]) }

/// A sign-out ends the whole read; anything else is the part's own to show.
fn part<T>(result: Result<T, Error>) -> Result<Result<T, Error>, Error> {
    match result {
        Err(error) if error.kind == ErrorKind::SignedOut => Err(error),
        result => Ok(result),
    }
}

fn machine_name(client: &mut Client) -> Result<app_core::store::Gateway, Error> { client.identity().map(|identity| identity.node) }

fn agent(row: AgentAccount, node: Option<Box<str>>, machine: &str) -> settings::Agent {
    settings::Agent {
        name: harness_name(&row.harness).into(), harness: row.harness, node, machine: machine.into(), sign_out: row.sign_out,
        methods: row.methods.unwrap_or_default().into_iter().map(|method| (method.id, method.label)).collect(),
    }
}

pub(super) fn agents(client: &mut Client, fresh: bool) -> Result<Data, Error> {
    let machine = part(machine_name(client))?.unwrap_or_default().name;
    let rows = part(client.agents(None, fresh))?.unwrap_or_default();
    Ok(Data::Agents(rows.into_iter().filter(|row| row.installed).map(|row| agent(row, None, &machine)).collect()))
}

pub(super) fn network(client: &mut Client) -> Result<Data, Error> {
    let node = part(machine_name(client))?.unwrap_or_default();
    let settings = match client.settings() {
        Ok(settings) => settings,
        Err(error) if error.kind == ErrorKind::NeedsUpdate => return Ok(Data::Settings(None, None)),
        Err(error) => return Err(error),
    };
    let omp = part(client.machine_info(None, false))?.is_ok_and(|info| info.agents.unwrap_or_default().iter().any(|agent| agent.harness.as_ref() == "omp" && agent.installed));
    let machine = settings::Machine { name: node.name, version: node.version.unwrap_or_default(), platform: settings.platform, omp };
    Ok(Data::Settings(Some(machine), Some(settings::Network {
        can_manage: settings.can_manage, sharing: settings.sharing_enabled, allowed_peers: settings.allowed_peers.unwrap_or_default(), public: settings.public,
    })))
}

/// Prefer Linux, then a machine that can share the credential, with the current gateway first on ties.
pub(super) fn find_agent(client: &mut Client, harness: &str) -> Result<Option<settings::Agent>, Error> {
    let local = machine_name(client)?;
    let mut machines = client.nodes()?;
    machines.retain(|node| node.online && !node.needs_update && node.id != local.id);
    let mut failed = None;
    let mut fallback = None;
    for (index, node) in std::iter::once(local).chain(machines).enumerate() {
        let target = (index > 0).then_some(node.id);
        match part(client.agents(target.as_deref(), false))? {
            Ok(rows) => if let Some(row) = rows.into_iter().find(|row| row.harness.as_ref() == harness && row.installed) {
                let info = part(client.machine_info(target.as_deref(), false))?.unwrap_or_default();
                let rank = vault_sign_in_rank(harness, &info.os);
                let agent = agent(row, target, &node.name);
                if rank == 0 { return Ok(Some(agent)); }
                if fallback.as_ref().is_none_or(|(best, _)| rank < *best) { fallback = Some((rank, agent)); }
            },
            Err(error) => failed = failed.or(Some(error)),
        }
    }
    if let Some((_, agent)) = fallback { return Ok(Some(agent)); }
    failed.map_or(Ok(None), Err)
}

fn vault_sign_in_rank(harness: &str, os: &str) -> u8 {
    match (harness, os) {
        (_, "linux") => 0,
        // A Claude or Antigravity login on macOS may stay in Keychain.
        ("claude" | "agy", "darwin" | "macos" | "") => 2,
        _ => 1,
    }
}

#[test]
fn vault_sign_in_prefers_linux_for_every_shared_agent() {
    for harness in ["claude", "codex", "cursor", "grok", "opencode", "agy"] {
        assert!(vault_sign_in_rank(harness, "linux") < vault_sign_in_rank(harness, "darwin"));
        assert!(vault_sign_in_rank(harness, "linux") < vault_sign_in_rank(harness, "windows"));
    }
    assert!(vault_sign_in_rank("claude", "windows") < vault_sign_in_rank("claude", "darwin"));
    assert_eq!(vault_sign_in_rank("codex", "darwin"), vault_sign_in_rank("codex", "windows"));
}

pub(super) fn shared_agents(client: &mut Client) -> Result<Data, Error> {
    Ok(Data::SharedAgents(part(client.shared_agent_sign_ins())?.and_then(|rows| {
        let local = machine_name(client)?;
        let nodes = client.nodes()?;
        let now = now();
        Ok(["claude", "codex", "cursor", "grok", "opencode", "agy"].iter().filter_map(|harness| rows.iter().find(|row| row.harness.as_ref() == *harness)).map(|row| {
            // Its own machine signs it out, or this one while that is away.
            let publisher = row.publisher_node.as_ref().filter(|id| **id != local.id).and_then(|id| nodes.iter().find(|node| node.id == *id && node.online));
            let expires = row.expires_at.as_deref().filter(|_| row.renewer_node.as_ref().is_none_or(|node| node.is_empty()) && row.state == SharedSignInState::Shared)
                .and_then(utc_time_ms).map(|at| (at / 1000) as i64).filter(|at| at - now < 86_400);
            settings::SharedAgent {
                harness: row.harness.clone(), state: row.state,
                target: settings::AgentTarget { harness: row.harness.clone(), node: publisher.map(|node| node.id.clone()) },
                machine: publisher.map_or(&local.name, |node| &node.name).clone(),
                expires: expires.map(|at| short_age(now, at).into()),
            }
        }).collect())
    })))
}

pub(super) fn git(client: &mut Client) -> Result<Data, Error> {
    Ok(Data::Git(part(client.git_identities())?.map(|data| data.identities.unwrap_or_default().into_iter().map(|row| settings::GitIdentity {
        label: if row.label.is_empty() { row.name.clone() } else { row.label },
        name: row.name, email: row.email, default: data.default.as_ref() == Some(&row.id), id: row.id, key: row.key, github_ssh_aliases: row.github_ssh_aliases, uses: row.uses,
        github: row.github.map(|row| settings::GitHub {
            login: row.login, connected: row.connected, verified_emails: row.verified_emails.unwrap_or_default(), noreply: row.noreply.unwrap_or_default(), scopes: row.scopes,
        }),
    }).collect())))
}

pub(super) fn connections(client: &mut Client) -> Result<Data, Error> {
    let data = match part(client.connections())? {
        Ok(data) => data,
        Err(error) => return Ok(Data::Connections(Err(error))),
    };
    let rows = data.credentials.unwrap_or_default();
    // The resolver takes the first of several logins for one server.
    let default = |row: &system_panes::Connection| {
        let mut same = rows.iter().filter(|other| row.server.is_some() && other.server == row.server && other.kind.as_ref() != "env");
        same.next().is_some_and(|first| first.id == row.id) && same.next().is_some()
    };
    Ok(Data::Connections(Ok((data.callback_url, rows.iter().filter_map(|row| Some(settings::Connection {
        kind: match row.kind.as_ref() {
            "oauth" => settings::ConnectionKind::Oauth,
            "header" => settings::ConnectionKind::Header,
            "env" => settings::ConnectionKind::Env,
            _ => return None,
        },
        id: row.id.clone(), label: row.label.clone(), status: row.status.clone(), default: default(row),
        address: row.server.clone().filter(|address| !address.is_empty()), server: row.server.as_deref().filter(|address| !address.is_empty()).map(system_panes::server_name),
        names: row.names.clone().unwrap_or_default(), approvals: row.plugins.clone().unwrap_or_default(),
    })).collect()))))
}

/// The remote servers projects on every online machine install, one per address.
pub(super) fn installed(client: &mut Client) -> Result<Data, Error> {
    let local = part(machine_name(client))?.unwrap_or_default().id;
    let machines = part(client.nodes())?.unwrap_or_default();
    let mut found: Vec<settings::Installed> = Vec::new();
    for node in std::iter::once(None).chain(machines.iter().filter(|node| node.online && !node.needs_update && node.id != local).map(|node| Some(node.id.as_ref()))) {
        for server in part(client.project_inventory(node))?.unwrap_or_default().into_iter().flat_map(|project| project.mcp.unwrap_or_default()) {
            let Some(address) = server.url.filter(|address| !address.is_empty()) else { continue };
            let index = found.iter().position(|row| row.address == address).unwrap_or_else(|| {
                found.push(settings::Installed { name: server.name, address, modules: Vec::new() });
                found.len() - 1
            });
            if let Some(module) = server.module.filter(|module| server.source.as_ref() == "plugin" && !module.is_empty() && !found[index].modules.contains(module)) { found[index].modules.push(module); }
        }
    }
    Ok(Data::Installed(found))
}

const TABS: [&str; 9] = ["model", "interaction", "context", "memory", "files", "shell", "tools", "tasks", "providers"];
const ROLES: [(&str, &str, &str); 16] = [
    ("modelRoles.default", "Default", "Chat roles"), ("modelRoles.smol", "Fast", "Chat roles"), ("modelRoles.slow", "Thinking", "Chat roles"),
    ("modelRoles.vision", "Vision", "Chat roles"), ("modelRoles.plan", "Architect", "Chat roles"), ("modelRoles.commit", "Commit", "Chat roles"),
    ("modelRoles.tiny", "Tiny", "Chat roles"), ("modelRoles.memory", "Memory", "Chat roles"), ("modelRoles.task", "Subtask", "Chat roles"),
    ("modelRoles.advisor", "Advisor", "Chat roles"), ("modelRoles.widget", "Job widgets", "Chat roles"),
    ("modelRoles.image", "Image generation", "Model kinds"), ("modelRoles.web", "Web search", "Model kinds"), ("modelRoles.speech", "Speech", "Model kinds"),
    ("modelRoles.dictation", "Dictation", "Model kinds"), ("modelRoles.judge", "Judge", "Model kinds"),
];
pub(crate) fn chat_roles(data: &system_panes::OmpSettings) -> Vec<(&'static str, Box<str>)> {
    ROLES.iter().take_while(|(_, _, group)| *group == "Chat roles").filter_map(|(key, name, _)| {
        let value = data.overridden(key).filter(|value| !value.is_null()).or_else(|| data.inherited(key))?.as_str()?;
        system_panes::omp_role_model(value)?;
        Some((*name, value.into()))
    }).collect()
}

// Rows Oh My Pi's own tabs leave out.
const SWITCHING: [(&str, &str, &str, &str); 5] = [
    ("cycleOrder", "array", "Cycle order", "Roles that Ctrl+P and the chat's model menu step through."),
    ("enabledModels", "array", "Enabled models", "Limit pickers to these patterns. Empty shows every model a machine can use."),
    ("modelProviderOrder", "array", "Provider order", "Preferred provider when several offer the same model."),
    ("retry.fallbackChains", "record", "Fallback chains", "Models to switch to after provider errors, per role or model."),
    ("modelPresets", "record", "Presets", "Named sets of role models and thinking levels you can switch between."),
];

pub(super) fn omp(client: &mut Client) -> Result<Vec<settings::OmpSetting>, Error> {
    let mut data = client.omp_settings()?;
    let schema = data.schema.take().unwrap_or_default();
    let row = |key: &str, kind: &str, label: &str, group: &str, about: &str| system_panes::OmpSetting {
        key: key.into(), tab: "roles".into(), group: Some(group.into()), label: Some(label.into()), description: Some(about.into()), kind: kind.into(), ..Default::default()
    };
    let mut rows: Vec<_> = ROLES.iter().map(|(key, label, group)| row(key, "string", label, group, "")).collect();
    rows.extend(SWITCHING.iter().map(|(key, kind, label, about)| {
        let kind = schema.iter().find(|row| row.key.as_ref() == *key).map_or(*kind, |row| &row.kind);
        row(key, kind, label, "Switching and fallback", about)
    }));
    // A tab's groups each hold together, in the order they first appear.
    for tab in TABS {
        let mut of_tab: Vec<_> = schema.iter().filter(|row| row.tab.as_ref() == tab && row.key.as_ref() != "modelRoleStorage").collect();
        let groups: Vec<_> = of_tab.iter().map(|row| &row.group).collect();
        let places: std::collections::HashMap<_, _> = of_tab.iter().map(|row| (row.key.clone(), groups.iter().position(|group| **group == row.group))).collect();
        of_tab.sort_by_key(|row| places[&row.key]);
        rows.extend(of_tab.into_iter().map(|row| system_panes::OmpSetting {
            key: row.key.clone(), tab: row.tab.clone(), group: row.group.clone(), label: row.label.clone(), description: row.description.clone(),
            default: row.default.clone(), kind: row.kind.clone(), values: row.values.clone(),
        }));
    }
    Ok(rows.into_iter().map(|row| omp_setting(&data, row)).collect())
}

fn omp_setting(data: &system_panes::OmpSettings, row: system_panes::OmpSetting) -> settings::OmpSetting {
    let unset = if row.key.starts_with("modelRoles.") { "Automatic" } else { "Not set" };
    let words = |value: Option<_>| -> Box<str> { value.map_or_else(|| unset.into(), system_panes::format_omp) };
    let (set, inherited) = (data.overridden(&row.key), data.inherited(&row.key).or(row.default.as_ref()));
    let value = set.or(inherited).filter(|value| !value.is_null());
    let (editable, lines) = system_panes::omp_text(&row.kind, value);
    let label = row.label.unwrap_or_else(|| row.key.clone());
    let description = row.description.unwrap_or_default();
    settings::OmpSetting {
        search: format!("{label} {description} {}", row.key).to_lowercase().into(),
        group: row.group.filter(|group| !group.is_empty()).unwrap_or_else(|| {
            let mut letters = row.tab.chars();
            letters.next().map_or_else(Box::default, |first| (first.to_uppercase().collect::<String>() + letters.as_str()).into())
        }),
        value: words(value), inherited: set.map(|_| words(inherited)), editable: editable.into(), lines, options: row.values,
        key: row.key, tab: row.tab, label, description, kind: row.kind,
    }
}

pub(super) fn login(target: settings::AgentTarget, step: system_actions::LoginStep, github_identity: Option<settings::GitHubLoginPurpose>) -> settings::Login {
    settings::Login {
        github_identity,
        github_account: None,
        target,
        id: step.id,
        url: step.url,
        code: step.code,
        state: match step.state {
            system_actions::LoginState::Waiting => settings::LoginState::Waiting,
            system_actions::LoginState::Done => settings::LoginState::Done,
            system_actions::LoginState::Failed => settings::LoginState::Failed,
            system_actions::LoginState::Expired => settings::LoginState::Expired,
        },
        input: match step.input.as_ref() {
            "code" => settings::LoginInput::Code,
            "url" => settings::LoginInput::Address,
            _ => settings::LoginInput::None,
        },
        vault: step.vault,
        expires: step.expires_at.as_deref().and_then(utc_time_ms).and_then(|at| clock((at / 1000) as i64)).map(Into::into),
    }
}

#[test]
fn chat_roles_use_the_effective_machine_settings() {
    let data = system_panes::OmpSettings {
        values: Some([("modelRoles.default", "p/default:medium"), ("modelRoles.smol", "p/fast"), ("modelRoles.slow", "automatic"), ("modelRoles.image", "p/image")].into_iter().collect()),
        network: Some([("modelRoles.default", "p/model:variant:high")].into_iter().collect()),
        ..Default::default()
    };
    let roles = chat_roles(&data);
    assert_eq!(roles, [("Default", "p/model:variant:high".into()), ("Fast", "p/fast".into())]);
    assert_eq!(system_panes::omp_role_model(&roles[0].1), Some(("p/model:variant", "high")));
}
