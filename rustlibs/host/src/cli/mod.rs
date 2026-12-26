mod catalog;
mod completion;
pub(crate) mod definition;
mod help;
mod parse;

use std::{
    ffi::OsString,
    io::{self, IsTerminal},
    path::Path,
    process::ExitCode,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum FlagKind {
    Bool,
    String,
    Int,
    Array,
}

struct Flag {
    name: &'static str,
    short: &'static str,
    kind: FlagKind,
    default: &'static str,
    usage: &'static str,
    hidden: bool,
}

static HELP: Flag = Flag {
    name: "help",
    short: "h",
    kind: FlagKind::Bool,
    default: "false",
    usage: "",
    hidden: false,
};

struct Command {
    path: &'static str,
    usage: &'static str,
    short: &'static str,
    long: &'static str,
    examples: &'static str,
    run: bool,
    raw: bool,
    hidden: bool,
    aliases: &'static [&'static str],
    flags: &'static [Flag],
    persistent: &'static [Flag],
}

impl Command {
    const DEFAULT: Self = Self {
        path: "",
        usage: "",
        short: "",
        long: "",
        examples: "",
        run: false,
        raw: false,
        hidden: false,
        aliases: &[],
        flags: &[],
        persistent: &[],
    };

    fn name(&self) -> &str {
        self.path
            .rsplit(' ')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or("ap")
    }

    fn parent(&self) -> &str {
        self.path.rsplit_once(' ').map_or("", |(parent, _)| parent)
    }

    fn children(&self) -> impl Iterator<Item = &'static Self> {
        let path = self.path;
        catalog::COMMANDS
            .iter()
            .skip(1)
            .filter(move |child| child.parent() == path)
    }

    fn child(&self, name: &str) -> Option<&'static Self> {
        self.children()
            .find(|child| child.name() == name || child.aliases.contains(&name))
    }

    fn flag(&self, name: &str, short: bool) -> Option<&'static Flag> {
        self.all_flags().find(|flag| {
            if short {
                flag.short == name
            } else {
                flag.name == name
            }
        })
    }

    fn all_flags(&self) -> impl Iterator<Item = &'static Flag> {
        self.flags
            .iter()
            .chain(self.persistent.iter())
            .chain(std::iter::once(&HELP))
            .chain(
                catalog::COMMANDS
                    .iter()
                    .skip(1)
                    .filter(|c| ancestor(c.path, self.path))
                    .flat_map(|c| c.persistent.iter()),
            )
            .chain(catalog::GLOBAL.iter())
    }
}

fn ancestor(parent: &str, child: &str) -> bool {
    child
        .strip_prefix(parent)
        .is_some_and(|rest| rest.starts_with(' '))
}

struct Failure {
    code: u8,
    message: String,
    usage: bool,
}

impl Failure {
    fn invalid(message: impl Into<String>) -> Self {
        Self {
            code: 2,
            message: message.into(),
            usage: true,
        }
    }

    fn command(code: u8, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            usage: false,
        }
    }
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self::command(1, message)
    }
}

impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        Self::command(1, message)
    }
}

pub(crate) fn run(args: &[OsString]) -> ExitCode {
    if let Some(first) = args.first() {
        if matches!(
            first.to_str(),
            Some(
                "verify-installed"
                    | "verify-upgrade"
                    | "serve-browser"
                    | "serve-agent-defaults"
                    | "state"
                    | "pm"
                    | "claude-acp"
            )
        ) || args.len() == 1
            && first.to_str().is_none_or(|value| {
                !value.starts_with('-') && catalog::COMMANDS[0].child(value).is_none()
            })
            && Path::new(first).is_dir()
        {
            return crate::legacy(args);
        }
    }
    match dispatch(args) {
        Ok(code) => code,
        Err((command, failure)) => {
            crate::state::obs::command_failure(&[command
                .split(' ')
                .next()
                .unwrap_or_default()
                .into()]);
            help::error(&failure);
            ExitCode::from(failure.code)
        }
    }
}

fn dispatch(args: &[OsString]) -> Result<ExitCode, (&'static str, Failure)> {
    let root = &catalog::COMMANDS[0];
    if args.len() == 1 && args[0] == "-V" {
        println!("agentpack {}", crate::VERSION);
        return Ok(ExitCode::SUCCESS);
    }
    if args
        .first()
        .is_some_and(|arg| arg == "__complete" || arg == "__completeNoDesc")
    {
        completion::complete(args);
        return Ok(ExitCode::SUCCESS);
    }
    let command = parse::find(root, args);
    let invoke = parse::parse(command, args).map_err(|error| (command.path, error))?;
    if invoke.flag("help") == "true" || command.path == "help" {
        let requested = if command.path == "help" && invoke.flag("help") != "true" {
            parse::find(root, &invoke.positionals)
        } else {
            command
        };
        help::show(requested);
        return Ok(ExitCode::SUCCESS);
    }
    if !command.raw
        && invoke.global("version") == "true"
        && (command.run || command.path.is_empty())
    {
        println!("agentpack {}", crate::VERSION);
        return Ok(ExitCode::SUCCESS);
    }
    let unsupported = || {
        Failure::command(
            2,
            format!("{} is not available in the Rust host yet", command.path),
        )
    };
    if command.raw {
        if invoke.global("proxy") == "true" && command.path != "claude" {
            return Err((
                command.path,
                Failure::command(2, "--proxy is only supported with \x60agentpack claude\x60"),
            ));
        }
        let roots = definition::Roots::resolve(&invoke).map_err(|error| (command.path, error))?;
        let strict_external = invoke.global("strict-external") == "true";
        if strict_external && matches!(command.path, "agent" | "agy") {
            let target = if command.path == "agent" { "cursor" } else { "agy" };
            return Err((command.path, format!("{target} requires a workspace overlay write; refuse under --strict-external (use claude/opencode, or omit --strict-external)").into()));
        }
        let launch = crate::launch::Invocation {
            target: command.path,
            definition: roots.definition,
            workspace: roots.workspace,
            mode: invoke.global("mode").to_owned(),
            yolo: invoke.global("yolo") == "true",
            debug: invoke.global("debug") == "true",
            proxy: invoke.global("proxy") == "true",
            strict_external,
            arguments: invoke.positionals,
        };
        if let Some(code) = crate::launch::dispatch(launch) {
            return Ok(code);
        }
        return Err((command.path, unsupported()));
    }
    if command.path.starts_with("completion ") {
        if let Some(extra) = invoke.positionals.first() {
            return Err((
                command.path,
                Failure::invalid(format!(
                    "unknown command {:?} for \"ap {}\"",
                    extra.to_string_lossy(),
                    command.path
                )),
            ));
        }
        completion::script(command.name(), invoke.flag("no-descriptions") != "true");
        return Ok(ExitCode::SUCCESS);
    }
    if command.path.is_empty() || command.path == "ap" {
        if let Some(argument) = invoke
            .positionals
            .first()
            .filter(|_| command.path.is_empty())
        {
            return Err((
                command.path,
                help::unknown(root, &argument.to_string_lossy()),
            ));
        }
        if invoke.positionals.is_empty() && io::stdin().is_terminal() && io::stdout().is_terminal()
        {
            crate::gateway::entrypoint::open().map_err(|error| (command.path, error.into()))?;
        } else {
            help::show(command);
        }
        return Ok(ExitCode::SUCCESS);
    }
    if !command.run
        || matches!(command.path, "gateway" | "gateway user") && invoke.positionals.is_empty()
    {
        help::show(command);
        return Ok(ExitCode::SUCCESS);
    }
    if invoke.global("proxy") == "true"
        && !ancestor("logs", command.path)
        && command.path != "lib upgrade"
    {
        return Err((
            command.path,
            Failure::command(2, "--proxy is only supported with \x60agentpack claude\x60"),
        ));
    }
    if definition::owns(command.path) {
        definition::run(&invoke).map_err(|error| (command.path, error))?;
        return Ok(ExitCode::SUCCESS);
    }
    if matches!(command.path, "gateway" | "gateway user") {
        return Err((
            command.path,
            Failure::command(
                2,
                if command.path == "gateway" {
                    "unknown gateway command"
                } else {
                    "unknown gateway user command"
                },
            ),
        ));
    }
    let legacy = matches!(
        command.path,
        "gateway start"
            | "gateway claim"
            | "gateway compact"
            | "gateway storage"
            | "gateway push apns-key"
            | "gateway join"
            | "gateway main"
            | "gateway main set"
            | "gateway main archive-ready"
            | "gateway sharing on"
            | "gateway sharing off"
            | "gateway sharing status"
            | "gateway sharing allow"
            | "gateway sharing revoke"
            | "gateway stop"
            | "gateway serve"
            | "gateway status"
            | "gateway stop-agents"
            | "gateway restart"
            | "gateway restart-after-update"
            | "gateway install"
            | "gateway uninstall"
            | "gateway desktop-enable"
            | "gateway desktop-url"
            | "gateway whoami"
            | "gateway reset-owner"
            | "gateway user list"
            | "gateway user add"
            | "gateway user disable"
            | "gateway passwd"
            | "gateway vault-init"
            | "gateway vault-finish-login"
            | "gateway vault-finish-rotation"
            | "gateway vault-seal-mcp"
            | "service run"
            | "session-worker"
            | "session-signal"
            | "hook-exec"
            | "mcp-exec"
            | "mcp-bridge"
            | "mcp approve"
            | "mcp connections"
            | "mcp login"
            | "mcp logout"
            | "lib upgrade"
            | "state-selfcheck"
            | "state-cutover-status"
    ) || ancestor("logs", command.path) || ancestor("git", command.path);
    if legacy {
        return Ok(crate::legacy(&invoke.legacy_args()));
    }
    Err((command.path, unsupported()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_command_describes_the_native_client() {
        let command = catalog::COMMANDS[0].child("ap").unwrap();
        assert_eq!(command.short, "Open the Agentpack app");
    }

    #[test]
    fn go_command_inventory() {
        let mut lines = Vec::new();
        for c in catalog::COMMANDS
            .iter()
            .filter(|c| c.path != "help" && !c.path.starts_with("completion"))
        {
            let path = if c.path.is_empty() {
                "ap".to_owned()
            } else {
                format!("ap {}", c.path)
            };
            lines.push(format!("{path}{}", if c.hidden { " (hidden)" } else { "" }));
            for alias in c.aliases {
                let parent = c.parent();
                let prefix = if parent.is_empty() {
                    "ap".to_owned()
                } else {
                    format!("ap {parent}")
                };
                lines.push(format!("{prefix} {alias} (alias)"));
            }
            for f in c.flags.iter().chain(if c.path.is_empty() {
                catalog::GLOBAL
            } else {
                c.persistent
            }) {
                lines.push(format!("{path} --{}", f.name));
            }
        }
        lines.sort_unstable();
        assert_eq!(
            lines.join("\n") + "\n",
            include_str!("../../tests/commands.txt")
        );
    }
}
