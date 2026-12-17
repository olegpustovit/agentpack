use super::*;
use std::ffi::OsString;
use std::io::{self, Write};

const SHARING_HELP: &str = "Manage personal Tailscale access

USAGE
  ap gateway sharing [command] [--flags]

COMMANDS
  allow ID_OR_TAG    Tailnet sharing allow ID_OR_TAG
  off                Tailnet sharing off
  on                 Tailnet sharing on
  revoke ID_OR_TAG   Tailnet sharing revoke ID_OR_TAG
  status             Tailnet sharing status

FLAGS
  --debug            Print launch diagnostics
  --definition-root  External directory holding agentpack.toml and pack.lock
  --env              External environment name or path (fails if missing; no fallthrough)
  -h --help          Help for sharing
  --mode             Project-Local mode to stage
  --no-progress      Disable progress output
  --project-root     Legacy single root (definition+workspace when no split flags)
  --proxy            Route Claude through the agentpack proxy
  -q --quiet         Suppress status output
  --strict-external  Refuse workspace overlay writes (Cursor/Agy)
  -v --version       Print the agentpack version
  --workspace        Checkout / agent cwd for .agents and overlays
  --yolo             Enable unattended harness execution
";

pub(crate) enum Action<'a> {
    Help,
    Join(&'a str),
    Status,
    Enable(bool),
    Allow(&'a str),
    Revoke(&'a str),
}

pub(crate) fn command<'a>(
    action: &std::ffi::OsStr,
    arguments: &'a [OsString],
) -> Result<Action<'a>, &'static str> {
    let args: Vec<_> = arguments
        .iter()
        .map(|s| s.to_str().unwrap_or_default())
        .collect();
    if action == "join" {
        return match args.as_slice() {
            [peer] if valid(peer) => Ok(Action::Join(peer)),
            [_] => Err("invalid peer identity"),
            _ => Err("expected gateway join NODE"),
        };
    }
    match args.as_slice() {
        [] | ["-h" | "--help"] => Ok(Action::Help),
        ["status"] => Ok(Action::Status),
        ["on"] => Ok(Action::Enable(true)),
        ["off"] => Ok(Action::Enable(false)),
        ["allow", value] => Ok(Action::Allow(value)),
        ["revoke", value] => Ok(Action::Revoke(value)),
        ["allow" | "revoke", ..] => Err("provide exactly one stable Tailscale node ID or tag:name"),
        _ => Err("expected gateway sharing on, off, status, allow <node-id|tag:name>, or revoke <node-id|tag:name>"),
    }
}

impl Action<'_> {
    pub(crate) fn run(self) -> Result<(), String> {
        if matches!(self, Self::Help) {
            print!("{SHARING_HELP}");
            return Ok(());
        }
        if let Self::Join(peer) = self {
            eprint!("Trust {peer} with account password hashes, chat history and shared state? Type trust to join: ");
            io::stderr().flush().map_err(|e| e.to_string())?;
            let mut answer = String::new();
            io::stdin()
                .read_line(&mut answer)
                .map_err(|e| e.to_string())?;
            if !answer.ends_with('\n') || answer.trim() != "trust" {
                return Err("mesh join cancelled".into());
            }
        }
        let home = lifecycle::home()?;
        let library = libraries::load_pinned("db")?;
        let mut db = crate::state::bootstrap::open(&home, &library)?;
        if let Self::Join(peer) = self {
            enroll(&mut db, peer, Mode::Join).map_err(|e| e.1)?;
            println!("Joining {peer}. Owner claiming is disabled while accounts sync.\nRun agentpack gateway start, then approve this machine in the existing gateway's Replication settings.");
            return Ok(());
        }
        let mut config = Sharing::read(&mut db).map_err(|e| e.1)?;
        match self {
            Self::Status => {
                println!(
                    "{}",
                    serde_json::to_string(&config).map_err(|e| e.to_string())?
                );
                return Ok(());
            }
            Self::Enable(enabled) => {
                config.toggle(&mut db, enabled).map_err(|e| e.1)?;
                if enabled {
                    lifecycle::set_enabled(&home, true)?;
                    entrypoint::ensure_gateway(&home)?;
                }
            }
            Self::Allow(value) | Self::Revoke(value) => {
                if matches!(self, Self::Revoke(_)) {
                    config.allow.retain(|v| v != value);
                } else if !config.allow.iter().any(|v| v == value) {
                    config.allow.push(value.to_owned());
                }
                config.save(&mut db).map_err(|e| e.1)?;
            }
            Self::Help | Self::Join(_) => unreachable!(),
        }
        println!("Tailnet sharing configuration saved. The running gateway applies it within five seconds; CLI sessions keep running.");
        Ok(())
    }
}
