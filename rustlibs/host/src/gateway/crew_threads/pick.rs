use super::*;
use chrono::{DateTime, Utc};
use credentials::{agent_login::AgentAccountRow, harnesses::HarnessKind};
use std::{io::Read, path::Path, sync::Mutex};
use zeroize::Zeroizing;

const PREFERENCE: [(HarnessKind, &str); 7] = [
    (HarnessKind::Claude, "Claude Code"),
    (HarnessKind::Codex, "Codex"),
    (HarnessKind::OpenCode, "OpenCode"),
    (HarnessKind::Cursor, "Cursor"),
    (HarnessKind::Grok, "Grok"),
    (HarnessKind::Omp, "Oh My Pi"),
    (HarnessKind::Agy, "Antigravity"),
];

pub(super) fn harness(
    db: &mut Handle,
    home: &Path,
    accounts: &Mutex<Vec<AgentAccountRow>>,
    agent: &agents::Agent,
    thread: &Thread,
) -> (Result<String, &'static str>, String, String) {
    let (harness, model, reason) = if !thread.harness.is_empty() {
        (&thread.harness, &thread.model, "Thread override")
    } else if !thread.model.is_empty() {
        (&agent.harness, &thread.model, "Thread override")
    } else {
        (&agent.harness, &agent.model, "Agent setting")
    };
    if !harness.is_empty() {
        let target = HarnessKind::from_name(harness)
            .map(|kind| kind.target_name().to_owned())
            .ok_or("unknown crew harness");
        return (target, model.clone(), reason.into());
    }
    match automatic(db, home, accounts, model) {
        Ok((name, reason)) => (Ok(name.to_owned()), model.clone(), reason),
        Err(reason) => (Err(reason), String::new(), String::new()),
    }
}

fn automatic(
    db: &mut Handle,
    home: &Path,
    accounts: &Mutex<Vec<AgentAccountRow>>,
    model: &str,
) -> Result<(&'static str, String), &'static str> {
    #[derive(Default, Deserialize)]
    struct Snapshot {
        harness: String,
        windows: Option<Vec<Window>>,
    }
    #[derive(Deserialize)]
    struct Window {
        used_percent: Option<f64>,
        remaining_percent: Option<f64>,
        reset_at: Option<DateTime<Utc>>,
    }
    let snapshots: Vec<Snapshot> = rows(
        db,
        "SELECT snapshot FROM limits WHERE node_id=(SELECT node_id FROM local_node WHERE id=1)",
        &[],
        1,
        |row| decode(&db_string(row)?),
    )
    .map_err(|_| "read cached crew limits")?;
    let now = DateTime::<Utc>::from(std::time::SystemTime::now());
    let signed_in: Vec<_> = accounts
        .lock()
        .map_err(|_| "read cached crew sign-ins")?
        .iter()
        .filter(|row| row.account.installed && row.account.signed_in)
        .map(|row| row.harness.clone())
        .collect();
    let mut best = -1.0;
    let mut choice = None;
    for (kind, label) in PREFERENCE {
        let target = kind.target_name();
        let installed = mesh::machine::AGENTS.iter().any(|&(name, env, program)| {
            name == target && mesh::machine::executable(env, program).is_some()
        }) || cfg!(windows) && kind == HarnessKind::Cursor && kind.resolve_executable().is_some();
        if !installed || !signed_in.iter().any(|name| name == target) && !credential(home, kind) {
            continue;
        }
        let remaining = snapshots
            .iter()
            .filter(|snapshot| snapshot.harness == target)
            .flat_map(|snapshot| snapshot.windows.as_deref().unwrap_or_default())
            .filter(|window| window.reset_at.is_none_or(|reset| reset > now))
            .filter_map(|window| {
                window
                    .used_percent
                    .map(|percent| 100.0 - percent)
                    .or(window.remaining_percent)
            })
            .map(|percent| percent.clamp(0.0, 100.0))
            .reduce(f64::min);
        let headroom = remaining.unwrap_or(50.0) / 100.0;
        if headroom < 0.05 {
            continue;
        }
        let tier = match model {
            "" if kind == HarnessKind::Codex => 1.0,
            "opus" | "claude-opus-4-6" | "gpt-5.4" | "grok-4.7" => 1.0,
            "haiku"
            | "claude-haiku-4-5"
            | "gpt-5.4-mini"
            | "gpt-5.4-nano"
            | "grok-4.7-build-fast" => 0.5,
            _ => 0.8,
        };
        let score = tier * (0.25 + 0.75 * headroom);
        if score > best + 1e-12 {
            best = score;
            let reason = match remaining {
                Some(percent) => format!("{label} · {}% left", percent.round()),
                None => format!("{label} · limits unknown"),
            };
            choice = Some((target, reason));
        }
    }
    choice.ok_or("no signed-in crew harness has enough capacity on this machine")
}

fn credential(home: &Path, kind: HarnessKind) -> bool {
    const MAX_CREDENTIAL_BYTES: u64 = 1 << 20;
    kind.credential_file(home)
        .filter(|path| !sessions::paths::requires_user_access(path) && path.is_file())
        .and_then(|path| std::fs::File::open(path).ok())
        .is_some_and(|file| {
            let mut data = Zeroizing::new(Vec::new());
            file.take(MAX_CREDENTIAL_BYTES + 1)
                .read_to_end(&mut data)
                .is_ok()
                && data.len() as u64 <= MAX_CREDENTIAL_BYTES
                && kind.valid_credential(&data)
        })
}
