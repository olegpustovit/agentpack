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

pub(crate) fn command(action: &std::ffi::OsStr, arguments: &[OsString]) -> Result<(), String> {
    let args: Vec<_> = arguments
        .iter()
        .map(|s| s.to_str().unwrap_or_default())
        .collect();
    let join = action == "join";
    if !join && matches!(args.as_slice(), [] | ["-h" | "--help"]) {
        print!("{SHARING_HELP}");
        return Ok(());
    }
    if join {
        let [peer] = args.as_slice() else {
            return Err("expected gateway join NODE".into());
        };
        if !valid(peer) {
            return Err("invalid peer identity".into());
        }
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
    if join {
        let peer = args[0];
        enroll(&mut db, peer, Mode::Join).map_err(|e| e.1)?;
        println!("Joining {peer}. Owner claiming is disabled while accounts sync.\nRun agentpack gateway start, then approve this machine in the existing gateway's Replication settings.");
        return Ok(());
    }
    let mut config = Sharing::read(&mut db).map_err(|e| e.1)?;
    match args.as_slice() {
        ["status"] => {
            println!("{}", serde_json::to_string(&config).map_err(|e| e.to_string())?);
            return Ok(());
        }
        ["on" | "off"] => {
            config.toggle(&mut db, args[0] == "on").map_err(|e| e.1)?;
            if config.enabled {
                lifecycle::set_enabled(&home, true)?;
                entrypoint::ensure_gateway(&home)?;
            }
        }
        ["allow" | "revoke", value] => {
            if args[0] == "revoke" {
                config.allow.retain(|v| v != value);
            } else if !config.allow.iter().any(|v| v == value) {
                config.allow.push(value.to_string());
            }
            config.save(&mut db).map_err(|e| e.1)?;
        }
        ["allow" | "revoke", ..] => return Err("provide exactly one stable Tailscale node ID or tag:name".into()),
        _ => return Err("expected gateway sharing on, off, status, allow <node-id|tag:name>, or revoke <node-id|tag:name>".into()),
    }
    println!("Tailnet sharing configuration saved. The running gateway applies it within five seconds; CLI sessions keep running.");
    Ok(())
}
