use super::dispatch::{self, Result as HookResult};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    env, fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct Spec {
    pub event: String,
    pub matcher: String,
    pub working_dir: PathBuf,
    pub handler: Handler,
}

#[derive(Default, Deserialize)]
pub(super) enum Handler {
    #[default]
    #[serde(skip)]
    Missing,
    Command {
        #[serde(default)]
        command: String,
        #[serde(default)]
        args: Option<Vec<String>>,
    },
    Http {
        #[serde(default)]
        url: String,
        #[serde(default)]
        method: String,
        #[serde(default)]
        headers: Option<BTreeMap<String, String>>,
        #[serde(default)]
        body: Value,
    },
    Prompt {
        #[serde(default)]
        prompt: String,
        #[serde(default)]
        model: String,
    },
    Agent {
        #[serde(default)]
        prompt: String,
        #[serde(default)]
        agent: String,
        #[serde(default)]
        model: String,
    },
}

impl Handler {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Missing => "",
            Self::Command { .. } => "command",
            Self::Http { .. } => "http",
            Self::Prompt { .. } => "prompt",
            Self::Agent { .. } => "agent",
        }
    }
}

impl Spec {
    pub fn load(path: &Path) -> Result<Self, String> {
        let data = fs::read(path).map_err(|error| error.to_string())?;
        serde_json::from_slice(&data).map_err(|error| format!("parse hook execution spec: {error}"))
    }

    pub fn process(&self, managed: bool) -> Result<(&str, Command), String> {
        let Handler::Command { command, args } = &self.handler else {
            return Err("command executor received non-command hook".into());
        };
        let root = self.working_dir.to_string_lossy();
        let expand = |text: &str| {
            [
                "${CLAUDE_PLUGIN_ROOT}",
                "${CURSOR_PLUGIN_ROOT}",
                "${PLUGIN_ROOT}",
            ]
            .iter()
            .fold(text.to_owned(), |text, variable| {
                text.replace(variable, &root)
            })
        };
        let mut process = if let Some(args) = args.as_ref().filter(|args| !args.is_empty()) {
            let mut process = Command::new(expand(command));
            process.args(args.iter().map(|arg| expand(arg)));
            process
        } else {
            #[cfg(unix)]
            let process = {
                let mut process = Command::new("/bin/sh");
                process.args(["-c", command]);
                process
            };
            #[cfg(windows)]
            let process = {
                use std::os::windows::process::CommandExt;
                let mut process = Command::new("cmd");
                process.raw_arg(format!("/S /C \"{}\"", expand(command)));
                process
            };
            process
        };
        if managed {
            process.env_clear();
        }
        for name in [
            "CLAUDE_PLUGIN_ROOT",
            "CURSOR_PLUGIN_ROOT",
            "PLUGIN_ROOT",
            "AGENTPACK_PLUGIN_ROOT",
        ] {
            process.env(name, &self.working_dir);
        }
        Ok((command, process))
    }

    pub fn command(&self, input: &[u8], cwd: Option<&Path>) -> Result<Output, String> {
        let (command, mut process) = self.process(false)?;
        if let Some(cwd) = cwd {
            process.current_dir(cwd);
        }
        let mut child = process
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("spawn hook command {command:?}: {error}"))?;
        let mut pipe = child.stdin.take().expect("hook stdin is piped");
        std::thread::scope(|scope| {
            scope.spawn(move || {
                let _ = pipe.write_all(input);
            });
            child.wait_with_output().map_err(|error| error.to_string())
        })
    }

    pub fn result(&self, input: &[u8], cwd: Option<&Path>) -> Result<HookResult, String> {
        match &self.handler {
            Handler::Missing => Err("unknown handler kind \"\"".into()),
            Handler::Command { .. } => {
                let output = self.command(input, cwd)?;
                let mut result = dispatch::extract(&output.stdout)
                    .map(HookResult::normalize)
                    .unwrap_or_default();
                if exit_code(&output) == 2 {
                    result.decision = "deny";
                    if result.message.is_empty() {
                        result.message = String::from_utf8_lossy(&output.stderr).into_owned();
                    }
                }
                Ok(result)
            }
            Handler::Http {
                url,
                method,
                headers,
                body,
            } => http(url, method, headers.as_ref(), body, input),
            Handler::Prompt { prompt, model } => self.codex(prompt, model, input, None),
            Handler::Agent {
                prompt,
                model,
                agent,
            } => self.codex(prompt, model, input, Some(agent)),
        }
    }

    fn codex(
        &self,
        instructions: &str,
        model: &str,
        input: &[u8],
        agent: Option<&str>,
    ) -> Result<HookResult, String> {
        let input: Value = serde_json::from_slice(input).unwrap_or_default();
        let input =
            crate::pm::go_json_escapes(&serde_json::to_string_pretty(&input).expect("JSON value"));
        let keys = "Return ONLY JSON with keys decision, message, additional_context, updated_input, updated_tool_output.";
        let prompt = if let Some(agent) = agent {
            let name = if agent.is_empty() {
                String::new()
            } else {
                format!(" for agent {0}{agent}{0}", char::from(96))
            };
            format!("You are executing an agentpack agent hook{name}.\n{keys}\n\nHook instructions:\n{instructions}\n\nHook input JSON:\n{input}")
        } else {
            format!("You are executing an agentpack prompt hook. {keys}\n\nAuthor prompt:\n{instructions}\n\nHook input JSON:\n{input}")
        };
        let program = env::var_os("CODEX_PATH")
            .filter(|path| !path.is_empty())
            .unwrap_or_else(|| "codex".into());
        let mut command = Command::new(program);
        command
            .args(["exec", "--ephemeral", "-C"])
            .arg(&self.working_dir);
        if !model.is_empty() {
            command.args(["--model", model]);
        }
        let output = command
            .arg(prompt)
            .output()
            .map_err(|error| format!("spawn codex exec for hook prompt: {error}"))?;
        if !output.status.success() {
            return Err(format!(
                "codex exec failed: {}",
                String::from_utf8_lossy(&output.stderr)
            ));
        }
        dispatch::extract(&output.stdout).map(HookResult::normalize)
    }
}

fn http(
    url: &str,
    method: &str,
    headers: Option<&BTreeMap<String, String>>,
    body: &Value,
    input: &[u8],
) -> Result<HookResult, String> {
    let method = if method.is_empty() { "POST" } else { method };
    let json = if body.is_null() {
        None
    } else {
        let body = serde_json::to_string(body).map_err(|error| error.to_string())?;
        Some(crate::pm::go_json_escapes(&body))
    };
    let body = json
        .as_deref()
        .map(str::as_bytes)
        .or_else(|| (method != "GET" && !input.is_empty()).then_some(input));
    let agent = crate::launch::http_agent(None);
    let mut request = ureq::http::Request::builder().method(method).uri(url);
    for (key, value) in headers.into_iter().flatten() {
        if !key.eq_ignore_ascii_case("content-type") || body.is_none() {
            request = request.header(key, value);
        }
    }
    if body.is_some() {
        request = request.header("content-type", "application/json");
    }
    let request = request
        .body(body.unwrap_or_default())
        .map_err(|error| format!("invalid HTTP method: {error}"))?;
    let mut response = agent
        .run(request)
        .map_err(|error| format!("send hook HTTP request: {error}"))?;
    let status = response.status();
    let mut data = String::new();
    response
        .body_mut()
        .as_reader()
        .read_to_string(&mut data)
        .map_err(|error| error.to_string())?;
    if data.trim().is_empty() {
        return Ok(HookResult::default());
    }
    let value =
        serde_json::from_str(&data).map_err(|error| format!("not JSON response: {error}"))?;
    let mut result = HookResult::normalize(value);
    if !status.is_success() && result.message.is_empty() {
        result.message = format!("hook HTTP request failed with status {status}");
    }
    Ok(result)
}

pub(super) fn exit_code(output: &Output) -> u8 {
    output.status.code().unwrap_or(1) as u8
}
