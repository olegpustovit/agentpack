use super::{catalog, Command, Failure, Flag, FlagKind};
use std::ffi::OsString;

pub(super) struct Invocation {
    pub command: &'static Command,
    pub positionals: Vec<OsString>,
    pub dash: Option<usize>,
    values: Vec<(&'static Flag, String)>,
}

impl Invocation {
    pub fn flag(&self, name: &str) -> &str {
        self.values
            .iter()
            .rev()
            .find(|(flag, _)| flag.name == name)
            .map_or_else(
                || {
                    self.command
                        .flag(name, false)
                        .map_or("", |flag| flag.default)
                },
                |(_, v)| v,
            )
    }

    pub fn global(&self, name: &str) -> &str {
        self.values
            .iter()
            .rev()
            .find(|(flag, _)| flag.name == name && is_global(flag))
            .map_or("", |(_, v)| v)
    }

    pub fn changed(&self, name: &str) -> bool {
        self.values.iter().any(|(flag, _)| flag.name == name)
    }

    pub fn values<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> {
        self.values
            .iter()
            .filter(move |(flag, _)| flag.name == name)
            .map(|(_, v)| v.as_str())
    }

    pub fn args(&self) -> Result<Vec<&str>, Failure> {
        self.positionals
            .iter()
            .map(|arg| {
                arg.to_str()
                    .ok_or_else(|| Failure::invalid("invalid argument encoding"))
            })
            .collect()
    }

    pub fn legacy_args(&self) -> Vec<OsString> {
        let mut args: Vec<OsString> = self
            .command
            .path
            .split_whitespace()
            .map(Into::into)
            .collect();
        for (flag, value) in self.values.iter().filter(|(flag, _)| !is_global(flag)) {
            if flag.kind == FlagKind::Bool && !self.command.path.starts_with("logs ") {
                let argument: OsString = format!("--{}", flag.name).into();
                if self.flag(flag.name) == "true" && !args.contains(&argument) {
                    args.push(argument);
                }
            } else {
                args.push(format!("--{}={value}", flag.name).into());
            }
        }
        let dash = if self.command.path.starts_with("logs ") && !self.positionals.is_empty() {
            Some(0)
        } else if matches!(self.command.path, "hook-exec" | "mcp-exec" | "mcp-bridge") {
            self.dash
        } else {
            None
        };
        if let Some(dash) = dash {
            args.extend_from_slice(&self.positionals[..dash]);
            args.push("--".into());
            args.extend_from_slice(&self.positionals[dash..]);
        } else {
            args.extend_from_slice(&self.positionals);
        }
        args
    }
}

fn is_global(flag: &Flag) -> bool {
    catalog::GLOBAL
        .iter()
        .any(|global| std::ptr::eq(global, flag))
}

pub(super) fn find(mut command: &'static Command, args: &[OsString]) -> &'static Command {
    let mut args = args.iter();
    while let Some(arg) = args.next().and_then(|arg| arg.to_str()) {
        if arg == "--" || command.raw {
            break;
        }
        if let Some(flag) = arg.strip_prefix("--") {
            if !flag.contains('=')
                && command
                    .flag(flag, false)
                    .is_some_and(|f| f.kind != FlagKind::Bool)
            {
                args.next();
            }
        } else if let Some(shorts) = arg.strip_prefix('-').filter(|s| !s.is_empty()) {
            for (index, _) in shorts.char_indices() {
                let (name, tail) = shorthand(&shorts[index..]);
                if tail.starts_with('=') {
                    break;
                }
                if command
                    .flag(name, true)
                    .is_some_and(|f| f.kind != FlagKind::Bool)
                {
                    if tail.is_empty() {
                        args.next();
                    }
                    break;
                }
            }
        } else if let Some(child) = command.child(arg) {
            command = child;
        } else {
            break;
        }
    }
    command
}

pub(super) fn parse(command: &'static Command, args: &[OsString]) -> Result<Invocation, Failure> {
    let mut invocation = Invocation {
        command,
        positionals: Vec::new(),
        dash: None,
        values: Vec::new(),
    };
    if command.raw {
        return launcher(invocation, args);
    }
    let mut words = command.path.split_whitespace().peekable();
    let mut args = args.iter();
    while let Some(argument) = args.next() {
        let arg = argument.to_str().unwrap_or_default();
        if arg == "--" {
            invocation.dash = Some(invocation.positionals.len());
            invocation.positionals.extend(args.cloned());
            break;
        }
        if let Some(long) = arg.strip_prefix("--") {
            let (name, provided) = long
                .split_once('=')
                .map_or((long, None), |(n, v)| (n, Some(v)));
            let flag = command
                .flag(name, false)
                .ok_or_else(|| Failure::invalid(format!("unknown flag: --{name}")))?;
            invocation.take_flag(flag, provided, &mut args, &format!("--{name}"))?;
        } else if let Some(mut shorts) = arg.strip_prefix('-').filter(|s| !s.is_empty()) {
            while !shorts.is_empty() {
                let (name, tail) = shorthand(shorts);
                let flag = command.flag(name, true).ok_or_else(|| {
                    Failure::invalid(format!("unknown shorthand flag: {name:?} in {arg}"))
                })?;
                let attached = tail.strip_prefix('=');
                if attached.is_some() || flag.kind != FlagKind::Bool {
                    invocation.take_flag(
                        flag,
                        attached.or_else(|| (!tail.is_empty()).then_some(tail)),
                        &mut args,
                        &format!("-{name}"),
                    )?;
                    break;
                }
                invocation.take_flag(flag, None, &mut args, &format!("-{name}"))?;
                shorts = tail;
            }
        } else if words
            .peek()
            .is_some_and(|word| arg == *word || command.aliases.contains(&arg))
        {
            words.next();
        } else {
            invocation.positionals.push(argument.clone());
        }
    }
    Ok(invocation)
}

impl Invocation {
    fn take_flag<'a>(
        &mut self,
        flag: &'static Flag,
        provided: Option<&str>,
        args: &mut impl Iterator<Item = &'a OsString>,
        display: &str,
    ) -> Result<(), Failure> {
        let value = match provided {
            Some(value) => value,
            None if flag.kind == FlagKind::Bool => "true",
            None => args
                .next()
                .ok_or_else(|| Failure::invalid(format!("flag needs an argument: {display}")))?
                .to_str()
                .ok_or_else(|| {
                    Failure::invalid(format!("invalid argument encoding for {display}"))
                })?,
        };
        let label = if flag.short.is_empty() {
            format!("--{}", flag.name)
        } else {
            format!("-{}, --{}", flag.short, flag.name)
        };
        let bad_value = |kind, error| {
            Failure::invalid(format!("invalid argument {value:?} for {label:?} flag: strconv.Parse{kind}: parsing {value:?}: {error}"))
        };
        let value = match flag.kind {
            FlagKind::Bool => match value {
                "1" | "true" | "TRUE" | "True" | "t" | "T" => "true".to_owned(),
                "0" | "false" | "FALSE" | "False" | "f" | "F" => "false".to_owned(),
                _ => return Err(bad_value("Bool", "invalid syntax")),
            },
            FlagKind::Int => parse_int(value)
                .map_err(|e| bad_value("Int", e))?
                .to_string(),
            FlagKind::String | FlagKind::Array => value.to_owned(),
        };
        self.values.push((flag, value));
        Ok(())
    }
}

fn parse_int(value: &str) -> Result<i64, &'static str> {
    let (digits, sign) = value
        .strip_prefix('-')
        .map_or((value.trim_start_matches('+'), ""), |s| (s, "-"));
    let (radix, digits) = match digits.as_bytes() {
        [b'0', b'x' | b'X', ..] => (16, &digits[2..]),
        [b'0', b'o' | b'O', ..] => (8, &digits[2..]),
        [b'0', b'b' | b'B', ..] => (2, &digits[2..]),
        [b'0', _, ..] => (8, digits),
        _ => (10, digits),
    };
    i64::from_str_radix(&format!("{sign}{digits}"), radix).map_err(|error| match error.kind() {
        std::num::IntErrorKind::PosOverflow | std::num::IntErrorKind::NegOverflow => {
            "value out of range"
        }
        _ => "invalid syntax",
    })
}

fn shorthand(value: &str) -> (&str, &str) {
    value.split_at(value.chars().next().unwrap().len_utf8())
}

// Launcher flags and native positional arguments retain their order and original OS bytes.
fn launcher(mut invoke: Invocation, args: &[OsString]) -> Result<Invocation, Failure> {
    let mut args = args.iter().peekable();
    let mut found = false;
    let help = args
        .clone()
        .take_while(|arg| arg.as_os_str() != "--")
        .any(|arg| arg == "-h" || arg == "--help");
    if help {
        invoke.values.push((&super::HELP, "true".to_owned()));
        return Ok(invoke);
    }
    while let Some(arg) = args.next() {
        if arg == "--" {
            invoke.positionals.push(arg.clone());
            invoke.positionals.extend(args.cloned());
            break;
        }
        let word = arg.to_str().unwrap_or_default();
        if !found && (word == invoke.command.name() || invoke.command.aliases.contains(&word)) {
            found = true;
            continue;
        }
        let (name, equals) = word
            .split_once('=')
            .map_or((word, None), |(name, value)| (name, Some(value)));
        let global = match (name, equals) {
            (
                "-q" | "--quiet" | "--no-progress" | "--yolo" | "--proxy" | "--strict-external",
                None,
            ) => Some("true"),
            ("--debug", None) if !found => Some("true"),
            (
                "--project-root" | "--definition-root" | "--workspace" | "--env" | "--mode",
                value,
            ) => {
                let value = match value {
                    Some(value) => value,
                    None => args
                        .peek()
                        .and_then(|s| s.to_str())
                        .ok_or_else(|| Failure::command(2, format!("{name} requires a value")))?,
                };
                if name == "--env" && value.contains('=') {
                    None
                } else {
                    if equals.is_none() {
                        args.next();
                    }
                    Some(value)
                }
            }
            _ => None,
        };
        if let Some(value) = global {
            let key = if name == "-q" { "quiet" } else { &name[2..] };
            let flag = catalog::GLOBAL.iter().find(|f| f.name == key).unwrap();
            invoke.values.push((flag, value.to_owned()));
        } else {
            invoke.positionals.push(arg.clone());
        }
    }
    if !found {
        return Err(Failure::command(2, "a command is required"));
    }
    Ok(invoke)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_handlers_receive_switches_and_literal_arguments() {
        let cases = [
            (
                &["gateway", "main", "archive-ready", "--empty=true"][..],
                &["gateway", "main", "archive-ready", "--empty"][..],
            ),
            (
                &["mcp-bridge", "fixture", "--", "server", "--help"][..],
                &["mcp-bridge", "fixture", "--", "server", "--help"][..],
            ),
        ];
        for (input, expected) in cases {
            let args: Vec<OsString> = input.iter().map(OsString::from).collect();
            let selected = find(&catalog::COMMANDS[0], &args);
            let invocation = parse(selected, &args).map_err(|error| error.message).unwrap();
            assert_eq!(invocation.legacy_args(), expected);
        }
    }

    #[test]
    fn launcher_options_keep_harness_arguments() {
        let args = [
            "--debug",
            "--mode=one",
            "cursor-agent",
            "--debug",
            "--env",
            "A=B",
            "--env=A=C",
            "--mode",
            "two",
            "-q",
            "--",
            "--help",
            "--mode",
            "native",
        ]
        .map(OsString::from);
        let command = find(&catalog::COMMANDS[0], &args);
        let invocation = parse(command, &args).unwrap_or_else(|error| panic!("{}", error.message));
        assert_eq!(command.path, "agent");
        assert_eq!(invocation.global("debug"), "true");
        assert_eq!(invocation.global("mode"), "two");
        assert_eq!(invocation.global("quiet"), "true");
        assert_eq!(invocation.global("env"), "");
        assert_eq!(
            invocation.positionals,
            [
                "--debug",
                "--env",
                "A=B",
                "--env=A=C",
                "--",
                "--help",
                "--mode",
                "native"
            ]
            .map(std::ffi::OsStr::new)
        );
    }
}
