use super::{basename, harness_name, plural, relative_time, short_age, usage::now};
use app_core::time::utc_time_ms;
use app_core::client::{Client, Error, ErrorKind};
use app_core::readers::{agents::AgentAccount, machines as read, system_panes::Contact};
use app_core::store::Gateway;
use app_ui::system;

pub(super) fn optional<T>(result: Result<T, Error>, needs_update: &mut bool) -> Result<Option<T>, Error> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind == ErrorKind::NeedsUpdate => {
            *needs_update = true;
            Ok(None)
        }
        Err(error) if error.kind == ErrorKind::Status(403) => Ok(None),
        Err(error) => Err(error),
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    Number(u64),
    Word(Box<str>),
}

/// Orders releases as semantic versions: a pre-release comes before its release. None when it is not a version.
fn version(text: &str) -> Option<([u64; 3], bool, Vec<Part>)> {
    let text = text.strip_prefix('v').unwrap_or(text).split('+').next()?;
    let (core, pre) = text.split_once('-').map_or((text, None), |(core, pre)| (core, Some(pre)));
    let mut numbers = core.split('.').map(|part| part.parse().ok());
    let parts = [numbers.next()??, numbers.next()??, numbers.next()??];
    if numbers.next().is_some() {
        return None;
    }
    let pre_parts = pre.into_iter().flat_map(|pre| pre.split('.'))
        .map(|part| part.parse().map_or_else(|_| Part::Word(part.into()), Part::Number)).collect();
    Some((parts, pre.is_none(), pre_parts))
}

fn older(left: Option<&str>, right: Option<&str>) -> bool {
    left.and_then(version).zip(right.and_then(version)).is_some_and(|(left, right)| left < right)
}

fn bytes(value: u64) -> String {
    let gigabytes = value as f64 / (1_u64 << 30) as f64;
    if gigabytes >= 10.0 { format!("{gigabytes:.0} GB") } else { format!("{gigabytes:.1} GB") }
}

fn size(value: u64) -> String {
    let megabytes = value as f64 / (1_u64 << 20) as f64;
    if value == 0 {
        "0 MB".into()
    } else if megabytes >= 1024.0 {
        format!("{:.1} GB", megabytes / 1024.0)
    } else {
        format!("{:.0} MB", megabytes.max(1.0))
    }
}

/// What stops a mesh machine from syncing, in lower case; a healthy one says nothing.
fn sync_problem(gateway: &Gateway, enrolled: bool, contact: Option<&Contact>) -> Option<String> {
    if contact.is_some_and(|row| row.needs_trust) || !enrolled {
        return Some(if enrolled { format!("add this machine on {} to sync", gateway.name.to_lowercase()) } else { "waiting for your approval".into() });
    }
    if gateway.needs_update || contact.is_some_and(|row| row.needs_update) {
        return Some("needs update to sync".into());
    }
    contact.filter(|row| gateway.online && row.error.as_deref().is_some_and(|error| !error.is_empty())).map(|row| match row.lag.unwrap_or(0) {
        0 => "sync failed".into(),
        1 => "sync failed · 1 batch behind".into(),
        lag => format!("sync failed · {lag} batches behind"),
    })
}

pub(super) fn machines(client: &mut Client, detail: Option<&str>) -> Result<Vec<system::Machine>, Error> {
    let mut local = client.identity()?.node;
    local.online = true;
    let mut local_needs_update = false;
    let replication = optional(client.replication_status(), &mut local_needs_update)?.unwrap_or_default();
    let (contacts, peers) = (replication.contacts.unwrap_or_default(), replication.peers.unwrap_or_default());
    let settings = optional(client.settings(), &mut local_needs_update)?;
    let can_manage = settings.as_ref().is_none_or(|settings| settings.can_manage);
    let sharing = settings.as_ref().is_none_or(|settings| settings.sharing_enabled);
    let removed = optional(client.removed_peers(), &mut local_needs_update)?.unwrap_or_default();
    // A removed peer's own row knows whether it is online, so it goes before the removed list's.
    let (gone, mut nodes): (Vec<_>, Vec<_>) = client.nodes()?.into_iter().filter(|row| row.id != local.id)
        .partition(|row| removed.iter().any(|gone| gone.id == row.id));
    let members = nodes.len();
    let release = optional_quietly(client.latest_version())?;
    if detail.is_none() {
        let found = optional_quietly(client.discover_nodes())?.unwrap_or_default();
        nodes.extend(found.into_iter().filter(|row| row.id != local.id));
    }
    nodes.extend(gone.into_iter().chain(removed));
    let mut seen = std::collections::HashSet::new();
    let latest = release.as_deref().into_iter().chain(local.version.as_deref())
        .chain(nodes[..members].iter().filter_map(|row| row.version.as_deref()))
        .filter_map(|text| Some((version(text)?, text))).max_by(|a, b| a.0.cmp(&b.0)).map(|(_, text)| Box::<str>::from(text));
    let schema = local.schema_version;
    let mut rows: Vec<_> = std::iter::once((local, true, true))
        .chain(nodes.into_iter().enumerate().map(|(index, row)| (row, false, index < members)))
        .filter(|(row, ..)| seen.insert(row.id.clone()))
        .map(|(gateway, is_local, listed)| {
            let contact = contacts.get(gateway.id.as_ref());
            let peer = peers.iter().find(|peer| peer.node == gateway.id);
            let enrolled = !is_local && listed && peer.is_some_and(|peer| peer.mesh);
            let member = is_local || listed && peer.is_some();
            let outdated = older(gateway.version.as_deref(), latest.as_deref());
            let problem = (member && !is_local).then(|| sync_problem(&gateway, enrolled, contact)).flatten();
            let theirs = contact.and_then(|row| row.schema_version).or(gateway.schema_version);
            let schema = schema.zip(theirs).filter(|(ours, theirs)| ours != theirs).map(|(_, theirs)| format!("schema {theirs}"));
            let words = |outdated: bool| [
                is_local.then(|| "This machine".to_owned()), gateway.main.then(|| "main".into()), outdated.then(|| "needs update".into()),
                problem.clone(), schema.clone(),
            ].into_iter().flatten().collect::<Vec<_>>().join(" · ").into();
            system::Machine {
                words: words(outdated),
                updating_words: words(false),
                needs_update: gateway.needs_update || is_local && local_needs_update,
                can_add: !is_local && !enrolled && sharing && can_manage && gateway.online,
                can_manage,
                can_stop: is_local && can_manage && settings.as_ref().is_some_and(|settings| settings.running),
                update_label: latest.as_ref().filter(|_| outdated).map_or("Update".into(), |latest| format!("Update to {latest}").into()),
                latest: latest.clone().filter(|_| outdated),
                error: contact.filter(|_| member).and_then(|row| row.error.clone()).filter(|error| !error.is_empty()),
                local: is_local,
                member,
                enrolled,
                gateway,
                detail: None,
                maintenance: Default::default(),
            }
        })
        .collect();
    if let Some(row) = detail.and_then(|id| rows.iter_mut().find(|row| row.gateway.id.as_ref() == id)) {
        read_detail(client, row)?;
    }
    Ok(rows)
}

// A machine list stays readable when only the release check or discovery fails.
fn optional_quietly<T>(result: Result<T, Error>) -> Result<Option<T>, Error> {
    match result {
        Err(error) if error.kind == ErrorKind::SignedOut => Err(error),
        result => Ok(result.ok()),
    }
}

// A second unavailable endpoint must not hide the machine-info error.
fn detail_optional<T>(result: Result<T, Error>, needs_update: &mut bool, tolerate: bool) -> Result<Option<T>, Error> {
    match optional(result, needs_update) {
        Err(error) if tolerate && error.kind != ErrorKind::SignedOut => Ok(None),
        result => result,
    }
}

fn read_detail(client: &mut Client, row: &mut system::Machine) -> Result<(), Error> {
    let now = now();
    let peer = if row.local { None } else {
        optional_quietly(client.topology())?.and_then(|topology| topology.peers.unwrap_or_default().into_iter().find(|peer| peer.id == row.gateway.id))
    };
    let mut detail = system::MachineDetail::default();
    let mut version = row.gateway.version.clone();
    if row.gateway.online && row.member {
        let node = (!row.local).then_some(row.gateway.id.as_ref());
        let info = match client.machine_info(node, false) {
            Ok(info) => Some(info),
            Err(error) if error.kind == ErrorKind::SignedOut => return Err(error),
            Err(error) if error.kind == ErrorKind::NeedsUpdate => { row.needs_update = true; None }
            Err(error) => { detail.failure = Some(error); None }
        };
        if let Some(info) = info {
            let accounts = optional_quietly(client.agents(node, false))?.unwrap_or_default();
            let mut facts = vec![format!("{} {}", info.os, info.arch), plural(u64::from(info.cores), "core")];
            facts.extend(info.memory.filter(|memory| *memory > 0).map(bytes));
            detail.system = Some(facts.join(" · ").into());
            if let Some(total) = info.disk_total.filter(|total| *total > 0) {
                let free = info.disk_free.unwrap_or(0);
                detail.disk = Some(format!("{} free of {}", bytes(free), bytes(total)).into());
                detail.low_disk = (free as f64 / (total as f64) < 0.1).then(|| format!("Disk almost full: {} free", bytes(free)).into());
            }
            detail.checks_accounts = info.os.as_ref() == "darwin";
            let agents = info.agents.unwrap_or_default();
            let missing: Vec<_> = agents.iter().filter(|agent| !agent.installed).map(|agent| harness_name(&agent.harness)).collect();
            detail.missing = (!missing.is_empty()).then(|| format!("Not installed: {}", missing.join(", ")).into());
            detail.clis = agents.into_iter().filter(|agent| agent.installed)
                .map(|agent| cli(accounts.iter().find(|row| row.harness == agent.harness), agent)).collect();
            version = Some(info.version);
        }
        let key = row.gateway.id.as_ref();
        let tolerate = detail.failure.is_some();
        row.maintenance = system::Maintenance {
            update: detail_optional(client.machine_update(key), &mut row.needs_update, tolerate)?,
            worktrees: detail_optional(client.machine_worktrees(key), &mut row.needs_update, tolerate)?.map(|rows| worktrees(rows.worktrees, now)),
            settings: detail_optional(client.machine_worktree_settings(key), &mut row.needs_update, tolerate)?,
        };
    }
    let state = if row.gateway.online {
        "Online".into()
    } else if let Some(at) = peer.as_ref().and_then(|peer| utc_time_ms(peer.last_seen.as_deref()?)) {
        format!("Offline · last seen {}", relative_time((at / 1000) as i64, now))
    } else {
        "Offline".into()
    };
    let mut words = vec![state];
    words.extend(row.local.then(|| "this machine".into()));
    words.extend((row.needs_update || row.latest.is_some()).then(|| "needs update".into()));
    detail.state = words.join(" · ").into();
    detail.agentpack = version.map(|version| {
        let mut words = vec![version.into_string()];
        words.extend(row.latest.as_ref().map(|latest| format!("{latest} available")));
        words.extend(peer.map(|peer| peer.connection.into_string()).filter(|connection| !connection.is_empty()));
        words.join(" · ").into()
    });
    row.detail = Some(detail);
    Ok(())
}

fn cli(account: Option<&AgentAccount>, agent: read::MachineAgent) -> system::Cli {
    let signed_out = account.is_some_and(|row| row.installed && !row.signed_in && !row.check_required);
    let mut words: Vec<_> = agent.version.map(String::from).into_iter().collect();
    match account {
        _ if signed_out => words.push("signed out".into()),
        Some(row) if row.signed_in => words.extend(row.label.as_deref().filter(|label| !label.is_empty()).map(str::to_owned)),
        Some(row) if row.check_required => words.push("unchecked".into()),
        _ => (),
    }
    system::Cli {
        name: harness_name(&agent.harness).into(),
        note: words.join(" · ").into(),
        methods: account.filter(|_| signed_out).and_then(|row| row.methods.as_deref()).unwrap_or_default().iter()
            .map(|method| (method.id.clone(), method.label.clone())).collect(),
        sign_out: account.is_some_and(|row| row.signed_in && row.sign_out),
        harness: agent.harness,
    }
}

/// Running first, then the most recently used, parked ones last, each with the line that says what is left in it.
fn worktrees(mut rows: Vec<read::Worktree>, now: i64) -> system::Worktrees {
    rows.sort_by(|a, b| (a.parked, b.running, &b.last_used).cmp(&(b.parked, a.running, &a.last_used)));
    let total = rows.iter().map(|row| row.size).sum();
    system::Worktrees {
        summary: format!("{} · {}", plural(rows.len() as u64, "worktree"), size(total)).into(),
        rows: rows.into_iter().map(|row| {
            let changed = u64::from(row.dirty + row.untracked);
            let state = if row.orphaned {
                "Main folder is gone".into()
            } else if !row.error.is_empty() {
                row.error.to_string()
            } else {
                let mut parts = Vec::new();
                parts.extend((changed > 0).then(|| plural(changed, "uncommitted file")));
                parts.extend((row.unpushed > 0 && !row.merged).then(|| format!("{} not pushed", plural(u64::from(row.unpushed), "commit"))));
                if parts.is_empty() { parts.push(if row.merged { "Merged" } else { "Clean" }.into()); }
                if row.parked { parts.insert(0, "Parked".into()); }
                parts.join(" · ")
            };
            let used = if row.running > 0 { "Running".into() } else {
                row.last_used.as_deref().and_then(utc_time_ms).map_or(String::new(), |at| short_age((at / 1000) as i64, now))
            };
            let note = [basename(&row.main), &state, &used, &size(row.size)].into_iter().filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" · ");
            let name = if row.branch.is_empty() { basename(&row.path) } else { &row.branch };
            let (title, body) = if changed > 0 {
                let files = plural(changed, "file");
                let commits = if row.unpushed > 0 { format!(" ({} remain on the branch)", plural(u64::from(row.unpushed), "unpushed commit")) } else { String::new() };
                (format!("Discard {}?", plural(changed, "uncommitted file")),
                    format!("Removes the worktree for {name} and loses {files} that were never committed{commits}. The branch stays."))
            } else {
                (format!("Remove {name}?"), format!("Removes the worktree folder for {name}. The branch and its commits stay."))
            };
            let body = if row.orphaned { "Its main folder is gone. Deletes the leftover folder.".into() } else { body };
            system::WorktreeRow { name: name.into(), note: note.into(), confirm: (title.into(), body.into()), tree: row }
        }).collect(),
    }
}

#[cfg(test)]
#[test]
fn versions_and_sync_problems_name_only_what_needs_a_look() {
    assert!(older(Some("0.15.9"), Some("v0.15.12")) && !older(Some("0.15.12"), Some("0.15.12")));
    assert!(older(Some("0.16.0-dev.9"), Some("0.16.0-dev.10")) && older(Some("0.16.0-dev.9"), Some("0.16.0")));
    assert!(!older(Some("source"), Some("0.15.12")) && !older(None, Some("0.15.12")));
    let node = Gateway { name: "Studio".into(), online: true, ..Default::default() };
    let contact = |error: Option<&str>, lag| Contact { error: error.map(Into::into), lag: Some(lag), ..Default::default() };
    assert_eq!(sync_problem(&node, true, Some(&contact(None, 4))), None);
    assert_eq!(sync_problem(&node, true, Some(&contact(Some("refused"), 4))).as_deref(), Some("sync failed · 4 batches behind"));
    assert_eq!(sync_problem(&node, false, None).as_deref(), Some("waiting for your approval"));
    assert_eq!((size(0), size(700), size(2_147_483_648), bytes(32 << 30)), ("0 MB".into(), "1 MB".into(), "2.0 GB".into(), "32 GB".into()));
}
