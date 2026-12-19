//! Per-harness login, account probing, credential validation, freshness, token
//! refresh, lending, and borrowing for all seven harnesses, driven by the pinned
//! libap_harness_* cdylibs and libap_secrets.

use super::secrets::{SecretsCodec, AGENT_CREDENTIAL_LIMIT};
use crate::libraries;
use crate::state::{
    bound_rows, db_string, execute, integer, take_integer, text_param, DB_EXEC, DB_PREPARE,
};
use base64::Engine;
use chrono::{DateTime, NaiveDateTime, TimeZone, Utc};
use regex_lite::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum HarnessKind {
    Claude,
    Cursor,
    Codex,
    OpenCode,
    Grok,
    Agy,
    Omp,
}

pub(crate) const ALL_HARNESSES: [HarnessKind; 7] = [
    HarnessKind::Claude,
    HarnessKind::Cursor,
    HarnessKind::Codex,
    HarnessKind::OpenCode,
    HarnessKind::Grok,
    HarnessKind::Agy,
    HarnessKind::Omp,
];

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct LoginMethod {
    pub(crate) id: String,
    pub(crate) label: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct AccountInfo {
    pub(crate) installed: bool,
    pub(crate) signed_in: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) label: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) methods: Vec<LoginMethod>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(crate) sign_out: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) error: String,
}

#[derive(Clone, Debug)]
pub(crate) struct BorrowedToken {
    pub(crate) access: Zeroizing<String>,
    pub(crate) expires: DateTime<Utc>,
    pub(crate) account_id: String,
    pub(crate) email: String,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct AgentLoans {
    pub(crate) by_provider: BTreeMap<String, BorrowedToken>,
}

#[derive(Clone, Debug)]
pub(crate) struct LoginAnswer {
    pub(crate) screen: String,
    pub(crate) keys: String,
}

pub(crate) struct LoginFlow {
    pub(crate) executable: PathBuf,
    pub(crate) args: Vec<String>,
    pub(crate) env: Vec<(String, String)>,
    pub(crate) cwd: Option<PathBuf>,
    pub(crate) answers: Vec<LoginAnswer>,
    pub(crate) code_pattern: Option<Regex>,
    pub(crate) input: String,
    pub(crate) private_output: bool,
    pub(crate) isolated_home: Option<PathBuf>,
    pub(crate) harness: HarnessKind,
}

pub(crate) enum RefreshOutcome {
    NotDue,
    Renewed(Zeroizing<Vec<u8>>),
    Refused(u16),
    Transient(String),
}

impl HarnessKind {
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        match name {
            "claude" => Some(Self::Claude),
            "cursor" | "agent" | "cursor-agent" => Some(Self::Cursor),
            "codex" => Some(Self::Codex),
            "opencode" => Some(Self::OpenCode),
            "grok" => Some(Self::Grok),
            "agy" => Some(Self::Agy),
            "omp" => Some(Self::Omp),
            _ => None,
        }
    }

    pub(crate) fn target_name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Cursor => "cursor",
            Self::Codex => "codex",
            Self::OpenCode => "opencode",
            Self::Grok => "grok",
            Self::Agy => "agy",
            Self::Omp => "omp",
        }
    }

    pub(crate) fn lib_name(self) -> &'static str {
        match self {
            Self::Claude => "harness_claude",
            Self::Cursor => "harness_cursor",
            Self::Codex => "harness_codex",
            Self::OpenCode => "harness_opencode",
            Self::Grok => "harness_grok",
            Self::Agy => "harness_agy",
            Self::Omp => "harness_omp",
        }
    }

    pub(crate) fn cli_names(self) -> &'static [&'static str] {
        match self {
            Self::Claude => &["claude"],
            Self::Cursor => &["cursor-agent", "agent"],
            Self::Codex => &["codex"],
            Self::OpenCode => &["opencode"],
            Self::Grok => &["grok"],
            Self::Agy => &["agy"],
            Self::Omp => &["omp"],
        }
    }

    pub(crate) fn has_logout(self) -> bool {
        matches!(self, Self::Claude | Self::Cursor | Self::Codex | Self::Grok)
    }

    pub(crate) fn has_refresh(self) -> bool {
        matches!(self, Self::Claude | Self::Codex | Self::Grok)
    }

    pub(crate) fn freshness_expires(self) -> bool {
        matches!(self, Self::Claude | Self::Cursor | Self::Grok)
    }

    pub(crate) fn methods(self) -> Vec<LoginMethod> {
        let pairs: &[(&str, &str)] = match self {
            Self::Claude => &[
                ("claudeai", "Claude account"),
                ("console", "Anthropic Console"),
            ],
            Self::Cursor => &[("cursor", "Cursor account")],
            Self::Codex => &[("chatgpt", "ChatGPT account")],
            Self::OpenCode => &[
                ("openai", "ChatGPT Plus/Pro"),
                ("github-copilot", "GitHub Copilot"),
                ("xai", "Grok (xAI)"),
            ],
            Self::Grok => &[("grok.com", "Grok account")],
            Self::Agy => &[("google", "Google account")],
            Self::Omp => &[
                ("anthropic", "Claude Pro/Max"),
                ("openai-codex", "ChatGPT Plus/Pro"),
                ("google-gemini-cli", "Gemini CLI"),
                ("openrouter", "OpenRouter"),
            ],
        };
        pairs
            .iter()
            .map(|(id, label)| LoginMethod {
                id: (*id).into(),
                label: (*label).into(),
            })
            .collect()
    }

    pub(crate) fn credential_file(self, agentpack_home: &Path) -> Option<PathBuf> {
        let user_home = user_home_dir()?;
        match self {
            Self::Claude => Some(user_home.join(".claude/.credentials.json")),
            Self::Cursor => {
                if std::env::var("AGENT_CLI_CREDENTIAL_STORE").as_deref() == Ok("memory") {
                    return None;
                }
                if cfg!(target_os = "macos") {
                    Some(user_home.join(".cursor/auth.json"))
                } else if cfg!(windows) {
                    let appdata = std::env::var_os("APPDATA")
                        .filter(|v| !v.is_empty())
                        .map(PathBuf::from)
                        .unwrap_or_else(|| user_home.join("AppData/Roaming"));
                    Some(appdata.join("Cursor/auth.json"))
                } else {
                    let cfg = std::env::var_os("XDG_CONFIG_HOME")
                        .filter(|v| !v.is_empty())
                        .map(PathBuf::from)
                        .unwrap_or_else(|| user_home.join(".config"));
                    Some(cfg.join("cursor/auth.json"))
                }
            }
            Self::Codex => {
                let codex_home = std::env::var_os("CODEX_HOME")
                    .filter(|v| !v.is_empty())
                    .map(PathBuf::from)
                    .unwrap_or_else(|| user_home.join(".codex"));
                Some(codex_home.join("auth.json"))
            }
            Self::OpenCode => {
                let data = std::env::var_os("XDG_DATA_HOME")
                    .filter(|v| !v.is_empty())
                    .map(PathBuf::from)
                    .unwrap_or_else(|| user_home.join(".local/share"));
                Some(data.join("opencode/auth.json"))
            }
            Self::Grok => Some(agentpack_home.join("shared/grok/auth.json")),
            Self::Agy => Some(user_home.join(".gemini/antigravity-cli/antigravity-oauth-token")),
            Self::Omp => None,
        }
    }

    pub(crate) fn credential_key(self, path: &Path) -> String {
        let base = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        format!("{}/{base}", self.target_name())
    }

    pub(crate) fn valid_credential(self, data: &[u8]) -> bool {
        match self {
            Self::Claude => claude_oauth(data).is_some_and(|(tok, _)| !tok.is_empty()),
            Self::Codex => {
                let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(data) else {
                    return false;
                };
                for field in [
                    "OPENAI_API_KEY",
                    "tokens",
                    "agent_identity",
                    "personal_access_token",
                    "bedrock_api_key",
                    "bedrock_access_keys",
                ] {
                    if map.get(field).is_some_and(|v| !v.is_null()) {
                        return true;
                    }
                }
                false
            }
            Self::Cursor => {
                let Ok(val) = serde_json::from_slice::<Value>(data) else {
                    return false;
                };
                if val
                    .get("apiKey")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
                {
                    return true;
                }
                let Some(tok) = val.get("accessToken").and_then(Value::as_str) else {
                    return false;
                };
                if tok.is_empty() {
                    return false;
                }
                match jwt_exp(tok) {
                    Some(exp) => DateTime::<Utc>::from(SystemTime::now()) < exp,
                    None => true,
                }
            }
            Self::Grok => {
                let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(data) else {
                    return false;
                };
                for (_, v) in map {
                    let Some(obj) = v.as_object() else {
                        continue;
                    };
                    let key_ok = obj
                        .get("key")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty());
                    let refresh_ok = obj
                        .get("refresh_token")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty());
                    let no_expiry = obj.get("expires_at").is_none_or(Value::is_null);
                    if key_ok && (refresh_ok || no_expiry) {
                        return true;
                    }
                }
                false
            }
            Self::OpenCode | Self::Agy => !data.is_empty() && serde_json::from_slice::<Value>(data).is_ok(),
            Self::Omp => false,
        }
    }

    pub(crate) fn freshness(self, data: &[u8]) -> Option<DateTime<Utc>> {
        match self {
            Self::Claude => {
                let (_, exp_ms) = claude_oauth(data)?;
                (exp_ms > 0).then(|| DateTime::from_timestamp_millis(exp_ms)).flatten()
            }
            Self::Codex => {
                let val: Value = serde_json::from_slice(data).ok()?;
                let raw = val.get("last_refresh")?.as_str()?;
                DateTime::parse_from_rfc3339(raw)
                    .ok()
                    .map(|dt| dt.with_timezone(&Utc))
            }
            Self::Cursor => {
                let val: Value = serde_json::from_slice(data).ok()?;
                let tok = val.get("accessToken")?.as_str()?;
                jwt_exp(tok)
            }
            Self::Grok => {
                let Value::Object(map) = serde_json::from_slice::<Value>(data).ok()? else {
                    return None;
                };
                let mut latest: Option<DateTime<Utc>> = None;
                for (_, entry) in map {
                    let Some(obj) = entry.as_object() else {
                        continue;
                    };
                    let has_key = obj.get("key").and_then(Value::as_str).is_some_and(|s| !s.is_empty());
                    let has_ref = obj
                        .get("refresh_token")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty());
                    if !has_key || !has_ref {
                        continue;
                    }
                    if let Some(ts) = obj
                        .get("expires_at")
                        .and_then(Value::as_str)
                        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                        .map(|d| d.with_timezone(&Utc))
                    {
                        if latest.is_none_or(|cur| ts > cur) {
                            latest = Some(ts);
                        }
                    }
                }
                latest
            }
            Self::OpenCode | Self::Agy | Self::Omp => None,
        }
    }

    /// Lend an access token (NEVER a refresh token) to borrowers (OpenCode, OMP).
    pub(crate) fn lend(self, data: &[u8]) -> Option<(String, BorrowedToken)> {
        match self {
            Self::Codex => {
                let val: Value = serde_json::from_slice(data).ok()?;
                let tokens = val.get("tokens")?.as_object()?;
                let access = tokens.get("access_token")?.as_str()?;
                let account_id = tokens
                    .get("account_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let claims = jwt_claims(access)?;
                let exp = claims.get("exp")?.as_i64()?;
                if exp == 0 {
                    return None;
                }
                let email = claims
                    .get("https://api.openai.com/profile")
                    .and_then(|p| p.get("email"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_ascii_lowercase();
                Some((
                    "openai".into(),
                    BorrowedToken {
                        access: Zeroizing::new(access.to_owned()),
                        expires: DateTime::from_timestamp(exp, 0)?,
                        account_id,
                        email,
                    },
                ))
            }
            Self::Grok => {
                let Value::Object(map) = serde_json::from_slice::<Value>(data).ok()? else {
                    return None;
                };
                let mut best: Option<BorrowedToken> = None;
                for (scope, entry) in map {
                    if !scope.starts_with("https://auth.x.ai::") {
                        continue;
                    }
                    let Some(obj) = entry.as_object() else {
                        continue;
                    };
                    let key = obj.get("key").and_then(Value::as_str).unwrap_or_default();
                    let expires = obj
                        .get("expires_at")
                        .and_then(Value::as_str)
                        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                        .map(|d| d.with_timezone(&Utc));
                    if key.is_empty() {
                        continue;
                    }
                    let Some(expires) = expires else {
                        continue;
                    };
                    if best.as_ref().is_some_and(|cur| expires <= cur.expires) {
                        continue;
                    }
                    best = Some(BorrowedToken {
                        access: Zeroizing::new(key.to_owned()),
                        expires,
                        account_id: obj
                            .get("user_id")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        email: obj
                            .get("email")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .trim()
                            .to_ascii_lowercase(),
                    });
                }
                best.map(|tok| ("xai".into(), tok))
            }
            _ => None,
        }
    }

    pub(crate) fn refresh_credential(
        self,
        data: &[u8],
        late: Duration,
    ) -> RefreshOutcome {
        match self {
            Self::Claude => refresh_claude(data, late),
            Self::Codex => refresh_codex(data, late),
            Self::Grok => refresh_grok(data, late),
            _ => RefreshOutcome::NotDue,
        }
    }

    pub(crate) fn resolve_executable(self) -> Option<PathBuf> {
        let path_env = std::env::var_os("PATH")?;
        for name in self.cli_names() {
            for dir in std::env::split_paths(&path_env) {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
                #[cfg(windows)]
                for ext in [".exe", ".cmd", ".bat"] {
                    let cand = dir.join(format!("{name}{ext}"));
                    if cand.is_file() {
                        return Some(cand);
                    }
                }
            }
        }
        None
    }

    pub(crate) fn call_plan(self, op: u32, inputs: &[&[u8]]) -> Option<Vec<String>> {
        let lib = libraries::load_pinned(self.lib_name()).ok()?;
        let mut handle = lib.allocate().ok()?;
        let (status, [out]) = handle.invoke(op, inputs, 64 * 1024).ok()?;
        if status != ap_abi::ERR_OK || out.is_empty() {
            return None;
        }
        let parts: Vec<String> = out
            .split(|&b| b == 0)
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect();
        Some(parts)
    }

    pub(crate) fn login_flow(self, method: &str, agentpack_home: &Path) -> Result<LoginFlow, String> {
        let exe = self
            .resolve_executable()
            .ok_or_else(|| format!("{} is not installed", self.target_name()))?;
        match self {
            Self::Claude => {
                let fields = self.call_plan(5, &[method.as_bytes()]).filter(|f| f.len() == 5).unwrap_or_else(|| {
                    let flag = if method == "console" { "--console" } else { "--claudeai" };
                    vec![
                        "auth".into(),
                        "login".into(),
                        flag.into(),
                        "code".into(),
                        "BROWSER=true".into(),
                    ]
                });
                let env = parse_env_pair(&fields[4]).into_iter().collect();
                Ok(LoginFlow {
                    executable: exe,
                    args: fields[..3].to_vec(),
                    env,
                    cwd: None,
                    answers: Vec::new(),
                    code_pattern: None,
                    input: fields[3].clone(),
                    private_output: false,
                    isolated_home: None,
                    harness: self,
                })
            }
            Self::Codex => {
                let shared_dir = agentpack_home.join("shared/codex");
                fs::create_dir_all(&shared_dir).map_err(|e| e.to_string())?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(&shared_dir, fs::Permissions::from_mode(0o700));
                }
                let isolated = tempfile::Builder::new()
                    .prefix(".codex-login-")
                    .tempdir_in(&shared_dir)
                    .map_err(|e| e.to_string())?
                    .keep();
                let fields = self.call_plan(5, &[b"device"]).filter(|f| f.len() == 4).unwrap_or_else(|| {
                    vec![
                        "login".into(),
                        "--device-auth".into(),
                        "CODEX_HOME=".into(),
                        "cli_auth_credentials_store = \"file\"\n".into(),
                    ]
                });
                fs::write(isolated.join("config.toml"), &fields[3]).map_err(|e| e.to_string())?;
                let env_key = fields[2].trim_end_matches('=').to_owned();
                Ok(LoginFlow {
                    executable: exe,
                    args: fields[..2].to_vec(),
                    env: vec![(env_key, isolated.to_string_lossy().into_owned())],
                    cwd: None,
                    answers: Vec::new(),
                    code_pattern: Some(Regex::new(r"\b[A-Z0-9]{4,5}-[A-Z0-9]{4,6}\b").unwrap()),
                    input: String::new(),
                    private_output: false,
                    isolated_home: Some(isolated),
                    harness: self,
                })
            }
            Self::Cursor => {
                let file_store = cfg!(target_os = "macos");
                let flag = if file_store { b"true".as_slice() } else { b"false".as_slice() };
                let plan = self
                    .call_plan(7, &[b"login", flag])
                    .filter(|p| !p.is_empty())
                    .unwrap_or_else(|| {
                        let mut v = vec!["login".into(), "NO_OPEN_BROWSER=1".into()];
                        if file_store {
                            v.push("AGENT_CLI_CREDENTIAL_STORE=file".into());
                        }
                        v
                    });
                let env = plan[1..].iter().filter_map(|s| parse_env_pair(s)).collect();
                Ok(LoginFlow {
                    executable: exe,
                    args: vec![plan[0].clone()],
                    env,
                    cwd: None,
                    answers: Vec::new(),
                    code_pattern: None,
                    input: String::new(),
                    private_output: false,
                    isolated_home: None,
                    harness: self,
                })
            }
            Self::Grok => {
                let shared_dir = agentpack_home.join("shared/grok");
                fs::create_dir_all(&shared_dir).map_err(|e| e.to_string())?;
                let parent = shared_dir.parent().unwrap_or(agentpack_home);
                let isolated = tempfile::Builder::new()
                    .prefix(".grok-login-")
                    .tempdir_in(parent)
                    .map_err(|e| e.to_string())?
                    .keep();
                let iso_str = isolated.to_string_lossy().into_owned();
                let args = vec!["login".into(), "--device-auth".into()];
                let env = vec![
                    ("GROK_HOME".into(), iso_str),
                    ("GROK_LOGIN_DEVICE_FLOW".into(), "true".into()),
                ];
                Ok(LoginFlow {
                    executable: exe,
                    args,
                    env,
                    cwd: None,
                    answers: Vec::new(),
                    code_pattern: None,
                    input: String::new(),
                    private_output: false,
                    isolated_home: Some(isolated),
                    harness: self,
                })
            }
            Self::OpenCode => {
                if !self.methods().iter().any(|m| m.id == method) {
                    return Err("choose a provider to sign OpenCode in to".into());
                }
                let fields = self
                    .call_plan(6, &[b"1", method.as_bytes()])
                    .filter(|f| f.len() >= 5)
                    .unwrap_or_else(|| {
                        let mode = if method == "openai" { "url" } else { "device" };
                        let second = if method == "github-copilot" {
                            "GitHub deployment type"
                        } else {
                            ""
                        };
                        vec![
                            mode.into(),
                            "ogin method".into(),
                            second.into(),
                            "auth".into(),
                            "login".into(),
                            "--provider".into(),
                        ]
                    });
                let mut args = fields[3..].to_vec();
                args.push(method.to_owned());
                let mut answers = vec![LoginAnswer {
                    screen: fields[1].clone(),
                    keys: "\r".into(),
                }];
                if !fields[2].is_empty() {
                    answers.push(LoginAnswer {
                        screen: fields[2].clone(),
                        keys: "\r".into(),
                    });
                }
                let is_url = fields[0] == "url";
                Ok(LoginFlow {
                    executable: exe,
                    args,
                    env: Vec::new(),
                    cwd: None,
                    answers,
                    code_pattern: (!is_url)
                        .then(|| Regex::new(r"\b[A-Z0-9]{4}-[A-Z0-9]{4}\b").unwrap()),
                    input: if is_url { "url".into() } else { String::new() },
                    private_output: false,
                    isolated_home: None,
                    harness: self,
                })
            }
            Self::Omp => {
                let fields = self
                    .call_plan(8, &[method.as_bytes()])
                    .filter(|f| f.len() == 3)
                    .or_else(|| {
                        self.methods()
                            .iter()
                            .any(|m| m.id == method)
                            .then(|| vec!["url".into(), "login".into(), method.into()])
                    })
                    .ok_or_else(|| "choose a provider to sign Oh My Pi in to".to_owned())?;
                Ok(LoginFlow {
                    executable: exe,
                    args: fields[1..].to_vec(),
                    env: Vec::new(),
                    cwd: None,
                    answers: Vec::new(),
                    code_pattern: None,
                    input: fields[0].clone(),
                    private_output: false,
                    isolated_home: None,
                    harness: self,
                })
            }
            Self::Agy => {
                let fields = self.call_plan(10, &[]).filter(|f| f.len() == 9).unwrap_or_else(|| {
                    vec![
                        "agentpack-agy-login-".into(),
                        "Select login method".into(),
                        "\r".into(),
                        "url".into(),
                        "12s".into(),
                        "-p".into(),
                        "/usage".into(),
                        "--output-format".into(),
                        "json".into(),
                    ]
                });
                let dir = tempfile::Builder::new()
                    .prefix(&fields[0])
                    .tempdir()
                    .map_err(|e| e.to_string())?
                    .keep();
                Ok(LoginFlow {
                    executable: exe,
                    args: Vec::new(),
                    env: Vec::new(),
                    cwd: Some(dir.clone()),
                    answers: vec![LoginAnswer {
                        screen: fields[1].clone(),
                        keys: fields[2].clone(),
                    }],
                    code_pattern: None,
                    input: fields[3].clone(),
                    private_output: false,
                    isolated_home: Some(dir),
                    harness: self,
                })
            }
        }
    }

    pub(crate) fn finish_login(
        self,
        isolated_home: Option<&Path>,
        agentpack_home: &Path,
    ) -> Result<(), String> {
        match self {
            Self::Codex => {
                let Some(home) = isolated_home else {
                    return Ok(());
                };
                let data = fs::read(home.join("auth.json"))
                    .map_err(|_| "Codex finished without saving a login")?;
                if !self.valid_credential(&data) {
                    return Err("Codex finished without saving a login".into());
                }
                let dest = self
                    .credential_file(agentpack_home)
                    .ok_or("cannot find the native Codex home")?;
                atomic_write_private(&dest, &data)?;
                let marker = agentpack_home.join("shared/codex/logged-out");
                let _ = fs::remove_file(marker);
                Ok(())
            }
            Self::Grok => {
                let Some(home) = isolated_home else {
                    return Ok(());
                };
                let src = home.join("auth.json");
                let data = fs::read(&src).map_err(|_| "Grok finished without saving a login")?;
                let dest = agentpack_home.join("shared/grok/auth.json");
                atomic_write_private(&dest, &data)
            }
            _ => Ok(()),
        }
    }

    pub(crate) fn logout(self, agentpack_home: &Path) -> Result<(), String> {
        match self {
            Self::Claude => {
                let exe = self
                    .resolve_executable()
                    .ok_or("claude is not installed")?;
                let status = Command::new(exe)
                    .args(["auth", "logout"])
                    .status()
                    .map_err(|e| e.to_string())?;
                if !status.success() {
                    return Err(format!("claude auth logout exited with {status}"));
                }
                Ok(())
            }
            Self::Codex => {
                if let Some(native) = self.credential_file(agentpack_home) {
                    let _ = fs::remove_file(native);
                }
                let shared = agentpack_home.join("shared/codex/auth.json");
                let _ = fs::remove_file(&shared);
                atomic_write_private(
                    &agentpack_home.join("shared/codex/logged-out"),
                    b"logout\n",
                )
            }
            Self::Cursor => {
                let exe = self
                    .resolve_executable()
                    .ok_or("cursor-agent is not installed")?;
                let mut cmd = Command::new(exe);
                cmd.arg("logout");
                if cfg!(target_os = "macos")
                    && self
                        .credential_file(agentpack_home)
                        .is_some_and(|p| p.exists())
                {
                    cmd.env("AGENT_CLI_CREDENTIAL_STORE", "file");
                }
                let status = cmd.status().map_err(|e| e.to_string())?;
                if !status.success() {
                    return Err("sign out of Cursor's shared login failed".into());
                }
                Ok(())
            }
            Self::Grok => {
                let shared = agentpack_home.join("shared/grok/auth.json");
                let _ = fs::remove_file(&shared);
                atomic_write_private(
                    &agentpack_home.join("shared/grok/auth.json.initialized"),
                    b"",
                )
            }
            _ => Err("this agent can't be signed out from here".into()),
        }
    }

    pub(crate) fn probe_account(
        self,
        agentpack_home: &Path,
        passive: bool,
        codec: &mut Option<SecretsCodec>,
    ) -> AccountInfo {
        let Some(exe) = self.resolve_executable() else {
            return AccountInfo::default();
        };
        let mut info = AccountInfo {
            installed: true,
            methods: self.methods(),
            ..AccountInfo::default()
        };
        if passive {
            return info;
        }
        match self {
            Self::Claude => {
                let fallback = claude_shell_env(agentpack_home, codec);
                let run = |extra: Option<&(String, String)>| -> Option<(bool, String)> {
                    let mut cmd = Command::new(&exe);
                    cmd.args(["auth", "status", "--json"]);
                    if let Some((k, v)) = extra {
                        cmd.env(k, v);
                    }
                    let out = cmd.output().ok()?;
                    let code = out.status.code().unwrap_or(-1);
                    if code != 0 && code != 1 {
                        return None;
                    }
                    let v: Value = serde_json::from_slice(&out.stdout).ok()?;
                    let logged = v.get("loggedIn")?.as_bool()?;
                    let email = v
                        .get("email")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    Some((logged, email))
                };
                match run(None) {
                    Some((true, email)) => {
                        info.signed_in = true;
                        info.label = email;
                    }
                    Some((false, _)) => {
                        if let Some(pair) = fallback.as_ref() {
                            if let Some((true, email)) = run(Some(pair)) {
                                info.signed_in = true;
                                info.label = email;
                            }
                        }
                    }
                    None => info.error = "claude auth status printed no status".into(),
                }
            }
            Self::Codex => {
                let mut sources = Vec::new();
                if let Some(p) = self.credential_file(agentpack_home) {
                    sources.push(p);
                }
                sources.push(agentpack_home.join("shared/codex/auth.json"));
                for p in sources {
                    if let Ok(data) = fs::read(&p) {
                        if self.valid_credential(&data) {
                            info.signed_in = true;
                            info.label = codex_auth_email(&data);
                            info.sign_out = self.has_logout();
                            return info;
                        }
                    }
                }
                if let Ok(out) = Command::new(&exe).args(["login", "status"]).output() {
                    info.signed_in = out.status.success();
                }
            }
            Self::Cursor => {
                if let Some(p) = self.credential_file(agentpack_home) {
                    if let Ok(data) = fs::read(&p) {
                        info.signed_in = self.valid_credential(&data);
                    }
                }
            }
            Self::Grok => {
                let shared = agentpack_home.join("shared/grok/auth.json");
                if is_nonempty_regular(&shared) {
                    info.signed_in = true;
                } else if !agentpack_home
                    .join("shared/grok/auth.json.initialized")
                    .exists()
                {
                    if let Some(home) = user_home_dir() {
                        info.signed_in = is_nonempty_regular(&home.join(".grok/auth.json"));
                    }
                }
            }
            Self::OpenCode => {
                if let Some(p) = self.credential_file(agentpack_home) {
                    if let Ok(data) = fs::read(&p) {
                        if let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(&data) {
                            let mut providers: Vec<String> = map.keys().cloned().collect();
                            providers.sort();
                            info.signed_in = !providers.is_empty();
                            info.label = providers.join(", ");
                        }
                    }
                }
            }
            Self::Agy => {
                if let Ok(out) = Command::new(&exe)
                    .args(["-p", "/usage", "--output-format", "json"])
                    .output()
                {
                    if out.status.success() {
                        if let Ok(v) = serde_json::from_slice::<Value>(&out.stdout) {
                            info.signed_in =
                                v.get("status").and_then(Value::as_str) == Some("SUCCESS");
                        }
                    }
                }
            }
            Self::Omp => {
                if let Ok(out) = Command::new(&exe)
                    .args(["models", "--json", "--no-extensions"])
                    .output()
                {
                    if let Ok(v) = serde_json::from_slice::<Value>(&out.stdout) {
                        if let Some(models) = v.get("models").and_then(Value::as_array) {
                            let mut providers = Vec::new();
                            for m in models {
                                if let Some(p) = m.get("provider").and_then(Value::as_str) {
                                    if !providers.iter().any(|x| x == p) {
                                        providers.push(p.to_owned());
                                    }
                                }
                            }
                            info.signed_in = !providers.is_empty();
                            info.label = providers.join(", ");
                        }
                    }
                }
            }
        }
        info.sign_out = info.signed_in && self.has_logout();
        info
    }
}

/// macOS Claude synced-file fallback.
/// AGENTS.md rule: NEVER read another program's macOS keychain secret.
/// Only reads item attributes (\`security find-generic-password -s <service>\`, no \`-w\`)
/// and passes them to \`libap_secrets\` op 5 to extract \`mdat\`. Deletes the entry ONLY when
/// older than the synced credential file.
pub(crate) fn claude_shell_env(
    agentpack_home: &Path,
    codec: &mut Option<SecretsCodec>,
) -> Option<(String, String)> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    if std::env::var_os("CLAUDE_CONFIG_DIR").is_some()
        || std::env::var_os("CLAUDE_SECURESTORAGE_CONFIG_DIR").is_some()
    {
        return None;
    }
    let path = HarnessKind::Claude.credential_file(agentpack_home)?;
    let meta = fs::metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > AGENT_CREDENTIAL_LIMIT as u64 {
        return None;
    }
    let data = fs::read(&path).ok()?;
    if !HarnessKind::Claude.valid_credential(&data) {
        return None;
    }
    let fresh = HarnessKind::Claude.freshness(&data)?;
    if fresh <= DateTime::<Utc>::from(SystemTime::now()) {
        return None;
    }
    let dir = format!("{}/.", path.parent()?.to_string_lossy());
    // A test or fixture home never deletes the user's Keychain entries.
    let owned = super::owns_agent_credentials(agentpack_home);
    if let Some(mtime) = meta.modified().ok().filter(|_| owned) {
        clear_stale_synced_claude_keychain(&dir, mtime, codec);
    }
    Some(("CLAUDE_SECURESTORAGE_CONFIG_DIR".into(), dir))
}

pub(crate) fn claude_keychain_service(dir: &str) -> String {
    let sum = Sha256::digest(dir.as_bytes());
    let hex: String = sum[..4].iter().map(|b| format!("{b:02x}")).collect();
    format!("Claude Code-credentials-{hex}")
}

/// Attributes-only Keychain inspection using \`ap_secrets\` op 5. Never passes \`-w\`.
pub(crate) fn parse_keychain_modified_utc(
    attributes: &[u8],
    codec: &mut Option<SecretsCodec>,
) -> Option<SystemTime> {
    let digits = codec.as_mut()?.keychain_modified(attributes).ok()??;
    let naive = NaiveDateTime::parse_from_str(&digits, "%Y%m%d%H%M%S").ok()?;
    let dt = Utc.from_utc_datetime(&naive);
    let secs = u64::try_from(dt.timestamp()).ok()?;
    Some(UNIX_EPOCH + Duration::from_secs(secs))
}

fn clear_stale_synced_claude_keychain(
    dir: &str,
    file_modified: SystemTime,
    codec: &mut Option<SecretsCodec>,
) {
    let service = claude_keychain_service(dir);
    let Ok(out) = Command::new("/usr/bin/security")
        .args(["find-generic-password", "-s", &service])
        .output()
    else {
        return;
    };
    if !out.status.success() {
        return;
    }
    if let Some(modified) = parse_keychain_modified_utc(&out.stdout, codec) {
        let truncated_secs = file_modified
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let file_trunc = UNIX_EPOCH + Duration::from_secs(truncated_secs);
        if modified < file_trunc {
            let _ = Command::new("/usr/bin/security")
                .args(["delete-generic-password", "-s", &service])
                .status();
        }
    }
}

/// Borrow access tokens into OpenCode's \`auth.json\`. Keeps own unexpired sign-in or API key.
pub(crate) fn borrow_opencode(loans: &AgentLoans, agentpack_home: &Path) -> Result<bool, String> {
    let Some(path) = HarnessKind::OpenCode.credential_file(agentpack_home) else {
        return Ok(false);
    };
    borrow_opencode_into(loans, &path, DateTime::<Utc>::from(SystemTime::now()))
}

pub(crate) fn borrow_opencode_into(
    loans: &AgentLoans,
    path: &Path,
    now: DateTime<Utc>,
) -> Result<bool, String> {
    let mut borrowed = BTreeMap::new();
    for provider in ["openai", "xai"] {
        if let Some(tok) = loans.by_provider.get(provider) {
            let mut obj = serde_json::Map::new();
            obj.insert("type".into(), json!("oauth"));
            obj.insert("refresh".into(), json!(""));
            obj.insert("access".into(), json!(tok.access.as_str()));
            obj.insert("expires".into(), json!(tok.expires.timestamp_millis()));
            if provider == "openai" && !tok.account_id.is_empty() {
                obj.insert("accountId".into(), json!(tok.account_id));
            }
            borrowed.insert(provider.to_owned(), Value::Object(obj));
        }
    }
    if borrowed.is_empty() {
        return Ok(false);
    }
    let mut stored: serde_json::Map<String, Value> = match fs::read(path) {
        Ok(data) => serde_json::from_slice(&data).unwrap_or_default(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => serde_json::Map::new(),
        Err(e) => return Err(e.to_string()),
    };
    let mut changed = false;
    for (provider, entry) in borrowed {
        if let Some(existing) = stored.get(&provider) {
            if let Some(obj) = existing.as_object() {
                let kind = obj.get("type").and_then(Value::as_str).unwrap_or("");
                if kind == "api" {
                    continue;
                }
                let has_refresh = obj
                    .get("refresh")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty());
                let exp = obj.get("expires").and_then(Value::as_i64).unwrap_or(0);
                if has_refresh && exp > now.timestamp_millis() {
                    continue;
                }
            }
            if existing == &entry {
                continue;
            }
        }
        stored.insert(provider, entry);
        changed = true;
    }
    if !changed {
        return Ok(false);
    }
    let encoded = serde_json::to_vec_pretty(&Value::Object(stored)).map_err(|e| e.to_string())?;
    atomic_write_private(path, &encoded)?;
    Ok(true)
}

/// Borrow access tokens into OMP's \`~/.omp/agent/agent.db\` via libap_db.
pub(crate) fn borrow_omp(loans: &AgentLoans) -> Result<bool, String> {
    let Some(home) = user_home_dir() else {
        return Ok(false);
    };
    let path = home.join(".omp/agent/agent.db");
    borrow_omp_into(loans, &path, DateTime::<Utc>::from(SystemTime::now()))
}

pub(crate) fn borrow_omp_into(
    loans: &AgentLoans,
    path: &Path,
    now: DateTime<Utc>,
) -> Result<bool, String> {
    let mut borrowed = BTreeMap::new();
    for (lent, provider) in [("openai", "openai-codex"), ("xai", "xai-oauth")] {
        if let Some(tok) = loans.by_provider.get(lent) {
            let mut obj = serde_json::Map::new();
            obj.insert("access".into(), json!(tok.access.as_str()));
            obj.insert("refresh".into(), json!(""));
            obj.insert("expires".into(), json!(tok.expires.timestamp_millis()));
            if !tok.account_id.is_empty() {
                obj.insert("accountId".into(), json!(tok.account_id));
                if lent == "openai" {
                    obj.insert("orgId".into(), json!(tok.account_id));
                }
            }
            if !tok.email.is_empty() {
                obj.insert("email".into(), json!(tok.email));
            }
            borrowed.insert(provider.to_owned(), Value::Object(obj));
        }
    }
    if borrowed.is_empty() || !path.is_file() {
        return Ok(false);
    }
    let db_lib = libraries::load_pinned("db")?;
    let mut db = db_lib.allocate()?;
    execute(&mut db, 1, &[path.as_os_str().as_encoded_bytes()])?;
    execute(&mut db, DB_EXEC, &[b"PRAGMA busy_timeout(5000); BEGIN IMMEDIATE"])?;
    let mut wrote = false;
    let res: Result<(), String> = (|| {
        for (provider, cred) in borrowed {
            let mut target: i64 = 0;
            let mut current = String::new();
            let mut disabled = false;
            let mut own_working = false;
            bound_rows(
                &mut db,
                DB_PREPARE,
                b"SELECT id, data, disabled_cause IS NOT NULL FROM auth_credentials WHERE provider = ? AND credential_type = 'oauth' ORDER BY id",
                &[&text_param(&provider)],
                3,
                |row| {
                    let id = take_integer(row)?;
                    let data = db_string(row)?;
                    let off = take_integer(row)? != 0;
                    let parsed: Value = serde_json::from_str(&data).unwrap_or(Value::Null);
                    let has_refresh = parsed
                        .get("refresh")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty());
                    let exp = parsed.get("expires").and_then(Value::as_i64).unwrap_or(0);
                    if has_refresh && !off && exp > now.timestamp_millis() {
                        own_working = true;
                    } else if target == 0 || !has_refresh {
                        target = id;
                        current = data;
                        disabled = off;
                    }
                    Ok(())
                },
            )?;
            if own_working {
                continue;
            }
            let encoded = serde_json::to_string(&cred).map_err(|e| e.to_string())?;
            if target == 0 {
                execute(
                    &mut db,
                    DB_EXEC,
                    &[
                        b"INSERT INTO auth_credentials (provider, credential_type, data, created_at, updated_at) VALUES (?, 'oauth', ?, CAST(strftime('%s','now') AS INTEGER), CAST(strftime('%s','now') AS INTEGER))",
                        &text_param(&provider),
                        &text_param(&encoded),
                    ],
                )?;
                wrote = true;
            } else if current != encoded || disabled {
                execute(
                    &mut db,
                    DB_EXEC,
                    &[
                        b"UPDATE auth_credentials SET data = ?, identity_key = NULL, disabled_cause = NULL, updated_at = CAST(strftime('%s','now') AS INTEGER) WHERE id = ?",
                        &text_param(&encoded),
                        &integer(target),
                    ],
                )?;
                wrote = true;
            }
        }
        Ok(())
    })();
    match res {
        Ok(()) if wrote => {
            execute(&mut db, DB_EXEC, &[b"COMMIT"])?;
            Ok(true)
        }
        Ok(()) => {
            let _ = execute(&mut db, DB_EXEC, &[b"ROLLBACK"]);
            Ok(false)
        }
        Err(e) => {
            let _ = execute(&mut db, DB_EXEC, &[b"ROLLBACK"]);
            Err(e)
        }
    }
}

/// Propagate renewed shared Grok sign-in to per-project Grok homes holding an older token.
pub(crate) fn sync_local_grok_sign_in(agentpack_home: &Path) -> Result<bool, String> {
    let shared = agentpack_home.join("shared/grok/auth.json");
    let Ok(data) = fs::read(&shared) else {
        return Ok(false);
    };
    let Some(newest) = HarnessKind::Grok.freshness(&data) else {
        return Ok(false);
    };
    let projects_dir = agentpack_home.join("projects");
    let Ok(projects) = fs::read_dir(&projects_dir) else {
        return Ok(false);
    };
    let mut wrote = false;
    for proj in projects.flatten() {
        let homes = proj.path().join("grok-homes");
        let Ok(modes) = fs::read_dir(&homes) else {
            continue;
        };
        for mode in modes.flatten() {
            let mut dirs = vec![mode.path()];
            if let Ok(gens) = fs::read_dir(mode.path()) {
                for g in gens.flatten() {
                    if g.path().is_dir() {
                        dirs.push(g.path());
                    }
                }
            }
            for dir in dirs {
                let local = dir.join("auth.json");
                let Ok(cur) = fs::read(&local) else {
                    continue;
                };
                if HarnessKind::Grok.freshness(&cur).is_some_and(|f| f < newest) {
                    atomic_write_private(&local, &data)?;
                    wrote = true;
                }
            }
        }
    }
    Ok(wrote)
}

fn claude_oauth(data: &[u8]) -> Option<(String, i64)> {
    let val: Value = serde_json::from_slice(data).ok()?;
    let oauth = val.get("claudeAiOauth")?.as_object()?;
    let tok = oauth
        .get("accessToken")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let exp = oauth
        .get("expiresAt")
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
        .unwrap_or(0);
    Some((tok, exp))
}

fn codex_auth_email(data: &[u8]) -> String {
    let Ok(val) = serde_json::from_slice::<Value>(data) else {
        return String::new();
    };
    let Some(id_tok) = val
        .get("tokens")
        .and_then(|t| t.get("id_token"))
        .and_then(Value::as_str)
    else {
        return String::new();
    };
    jwt_claims(id_tok)
        .and_then(|c| c.get("email").and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_default()
}

pub(crate) fn jwt_claims(token: &str) -> Option<Value> {
    let payload = token.split('.').nth(1)?;
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.as_bytes())
        .ok()?;
    serde_json::from_slice(&decoded).ok()
}

fn jwt_exp(token: &str) -> Option<DateTime<Utc>> {
    let exp = jwt_claims(token)?.get("exp")?.as_i64()?;
    (exp > 0).then(|| DateTime::from_timestamp(exp, 0)).flatten()
}

fn refresh_claude(data: &[u8], late: Duration) -> RefreshOutcome {
    let Ok(mut file) = serde_json::from_slice::<Value>(data) else {
        return RefreshOutcome::Transient("invalid Claude credential JSON".into());
    };
    let Some(oauth) = file.get("claudeAiOauth").and_then(Value::as_object) else {
        return RefreshOutcome::NotDue;
    };
    let refresh = oauth
        .get("refreshToken")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let expires_ms = oauth
        .get("expiresAt")
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
        .unwrap_or(0);
    if refresh.is_empty() {
        return RefreshOutcome::NotDue;
    }
    let refresh_ahead = Duration::from_secs(3600);
    let remaining = expires_ms - DateTime::<Utc>::from(SystemTime::now()).timestamp_millis();
    let threshold = refresh_ahead
        .saturating_sub(late)
        .as_millis() as i64;
    if remaining > threshold {
        return RefreshOutcome::NotDue;
    }
    let scopes: String = oauth
        .get("scopes")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default();
    let token_url = std::env::var("AGENTPACK_CLAUDE_TOKEN_URL")
        .unwrap_or_else(|_| "https://platform.claude.com/v1/oauth/token".into());
    let body = json!({
        "grant_type": "refresh_token",
        "refresh_token": refresh,
        "client_id": "9d1c250a-e61b-44d9-88ed-5944d1962f5e",
        "scope": scopes,
    });
    let reply = match post_json_refresh(&token_url, &body) {
        Ok(v) => v,
        Err(outcome) => return outcome,
    };
    let access = reply
        .get("access_token")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let expires_in = reply.get("expires_in").and_then(Value::as_i64).unwrap_or(0);
    if access.is_empty() || expires_in <= 0 {
        return RefreshOutcome::Transient("token refresh answered without a token".into());
    }
    let oauth_mut = file
        .get_mut("claudeAiOauth")
        .and_then(Value::as_object_mut)
        .unwrap();
    oauth_mut.insert("accessToken".into(), json!(access));
    oauth_mut.insert(
        "expiresAt".into(),
        json!(DateTime::<Utc>::from(SystemTime::now()).timestamp_millis() + expires_in * 1000),
    );
    if let Some(rt) = reply
        .get("refresh_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        oauth_mut.insert("refreshToken".into(), json!(rt));
    }
    if let Some(sc) = reply
        .get("scope")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        let fields: Vec<&str> = sc.split_whitespace().collect();
        oauth_mut.insert("scopes".into(), json!(fields));
    }
    match serde_json::to_vec(&file) {
        Ok(bytes) => RefreshOutcome::Renewed(Zeroizing::new(bytes)),
        Err(e) => RefreshOutcome::Transient(e.to_string()),
    }
}

fn refresh_codex(data: &[u8], late: Duration) -> RefreshOutcome {
    let Ok(mut file) = serde_json::from_slice::<Value>(data) else {
        return RefreshOutcome::Transient("invalid Codex auth.json".into());
    };
    let refresh = file
        .get("tokens")
        .and_then(|t| t.get("refresh_token"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    if refresh.is_empty() {
        return RefreshOutcome::NotDue;
    }
    let last_refresh = file
        .get("last_refresh")
        .and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or(DateTime::UNIX_EPOCH);
    let refresh_after = Duration::from_secs(7 * 24 * 3600);
    let elapsed_secs = (DateTime::<Utc>::from(SystemTime::now()) - last_refresh).num_seconds().max(0) as u64;
    if elapsed_secs < refresh_after.as_secs().saturating_add(late.as_secs()) {
        return RefreshOutcome::NotDue;
    }
    let token_url = std::env::var("AGENTPACK_CODEX_TOKEN_URL")
        .unwrap_or_else(|_| "https://auth.openai.com/oauth/token".into());
    let body = json!({
        "grant_type": "refresh_token",
        "refresh_token": refresh,
        "client_id": "app_EMoamEEZ73f0CkXaXp7hrann",
        "scope": "openid profile email",
    });
    let reply = match post_json_refresh(&token_url, &body) {
        Ok(v) => v,
        Err(outcome) => return outcome,
    };
    let access = reply
        .get("access_token")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if access.is_empty() {
        return RefreshOutcome::Transient("token refresh answered without a token".into());
    }
    let tokens_mut = file
        .get_mut("tokens")
        .and_then(Value::as_object_mut)
        .unwrap();
    tokens_mut.insert("access_token".into(), json!(access));
    for k in ["id_token", "refresh_token"] {
        if let Some(v) = reply
            .get(k)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            tokens_mut.insert(k.into(), json!(v));
        }
    }
    file.as_object_mut()
        .unwrap()
        .insert("last_refresh".into(), json!(DateTime::<Utc>::from(SystemTime::now()).to_rfc3339()));
    match serde_json::to_vec_pretty(&file) {
        Ok(bytes) => RefreshOutcome::Renewed(Zeroizing::new(bytes)),
        Err(e) => RefreshOutcome::Transient(e.to_string()),
    }
}

fn refresh_grok(data: &[u8], late: Duration) -> RefreshOutcome {
    let Ok(mut file) = serde_json::from_slice::<Value>(data) else {
        return RefreshOutcome::Transient("invalid Grok auth.json".into());
    };
    let Some(map) = file.as_object_mut() else {
        return RefreshOutcome::NotDue;
    };
    let refresh_ahead = Duration::from_secs(3600);
    let threshold_ms = refresh_ahead.saturating_sub(late).as_millis() as i64;
    let mut renewed = false;
    let keys: Vec<String> = map.keys().cloned().collect();
    for name in keys {
        let Some(entry) = map.get(&name).and_then(Value::as_object) else {
            continue;
        };
        let key = entry.get("key").and_then(Value::as_str).unwrap_or_default();
        let refresh = entry
            .get("refresh_token")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if key.is_empty() || refresh.is_empty() {
            continue;
        }
        let exp = entry
            .get("expires_at")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or(DateTime::UNIX_EPOCH);
        if exp.timestamp_millis() - DateTime::<Utc>::from(SystemTime::now()).timestamp_millis() > threshold_ms {
            continue;
        }
        let issuer = entry
            .get("oidc_issuer")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let client_id = entry
            .get("oidc_client_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if issuer.is_empty() || client_id.is_empty() {
            continue;
        }
        let disc_url = format!("{}/.well-known/openid-configuration", issuer.trim_end_matches('/'));
        let agent = ureq::Agent::new_with_config(
            ureq::Agent::config_builder()
                .http_status_as_error(false)
                .timeout_global(Some(Duration::from_secs(30)))
                .build(),
        );
        let Ok(mut disc_res) = agent.get(&disc_url).call() else {
            return RefreshOutcome::Transient("OIDC discovery failed".into());
        };
        if disc_res.status().as_u16() != 200 {
            return RefreshOutcome::Transient(format!(
                "OIDC discovery answered {}",
                disc_res.status().as_u16()
            ));
        }
        let Ok(disc_val) = disc_res.body_mut().read_to_vec().ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).ok_or(()) else {
            return RefreshOutcome::Transient("OIDC discovery invalid JSON".into());
        };
        let Some(token_ep) = disc_val.get("token_endpoint").and_then(Value::as_str) else {
            return RefreshOutcome::Transient("OIDC discovery names no token endpoint".into());
        };
        let form = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("grant_type", "refresh_token")
            .append_pair("client_id", &client_id)
            .append_pair("refresh_token", &refresh)
            .finish();
        let Ok(mut tok_res) = agent
            .post(token_ep)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .send(form.as_bytes())
        else {
            return RefreshOutcome::Transient("token refresh request failed".into());
        };
        let code = tok_res.status().as_u16();
        if matches!(code, 400 | 401 | 403) {
            return RefreshOutcome::Refused(code);
        }
        if code != 200 {
            return RefreshOutcome::Transient(format!("token refresh answered {code}"));
        }
        let Ok(reply) = tok_res.body_mut().read_to_vec().ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).ok_or(()) else {
            return RefreshOutcome::Transient("token refresh answered invalid JSON".into());
        };
        let access = reply
            .get("access_token")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let expires_in = reply.get("expires_in").and_then(Value::as_i64).unwrap_or(0);
        if access.is_empty() || expires_in <= 0 {
            return RefreshOutcome::Transient("token refresh answered without a token".into());
        }
        let new_refresh = reply
            .get("refresh_token")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(&refresh);
        let new_exp = (DateTime::<Utc>::from(SystemTime::now()) + chrono::Duration::seconds(expires_in)).to_rfc3339();
        let entry_mut = map.get_mut(&name).and_then(Value::as_object_mut).unwrap();
        entry_mut.insert("key".into(), json!(access));
        entry_mut.insert("refresh_token".into(), json!(new_refresh));
        entry_mut.insert("expires_at".into(), json!(new_exp));
        renewed = true;
    }
    if !renewed {
        return RefreshOutcome::NotDue;
    }
    match serde_json::to_vec_pretty(&file) {
        Ok(bytes) => RefreshOutcome::Renewed(Zeroizing::new(bytes)),
        Err(e) => RefreshOutcome::Transient(e.to_string()),
    }
}

fn post_json_refresh(url: &str, body: &Value) -> Result<Value, RefreshOutcome> {
    let agent = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .http_status_as_error(false)
            .tls_config(crate::launch::native_tls_config())
            .timeout_global(Some(Duration::from_secs(30)))
            .build(),
    );
    let payload = serde_json::to_vec(body).map_err(|e| RefreshOutcome::Transient(e.to_string()))?;
    let mut res = agent
        .post(url)
        .header("Content-Type", "application/json")
        .send(&payload)
        .map_err(|e| RefreshOutcome::Transient(e.to_string()))?;
    let code = res.status().as_u16();
    // Never log response bodies from token endpoints; name status only.
    if matches!(code, 400 | 401 | 403) {
        return Err(RefreshOutcome::Refused(code));
    }
    if code != 200 {
        return Err(RefreshOutcome::Transient(format!(
            "token refresh answered {code}"
        )));
    }
    let bytes = res
        .body_mut()
        .read_to_vec()
        .map_err(|_| RefreshOutcome::Transient("token refresh read failed".into()))?;
    serde_json::from_slice::<Value>(&bytes)
        .map_err(|_| RefreshOutcome::Transient("token refresh answered invalid JSON".into()))
}

fn parse_env_pair(s: &str) -> Option<(String, String)> {
    let (k, v) = s.split_once('=')?;
    Some((k.to_owned(), v.to_owned()))
}

fn is_nonempty_regular(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() > 2)
}

pub(crate) fn user_home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }
}

pub(crate) fn atomic_write_private(path: &Path, data: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }
    let parent = path.parent().ok_or("missing parent directory")?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".ap-cred-")
        .tempfile_in(parent)
        .map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = tmp
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o600));
    }
    use std::io::Write;
    tmp.write_all(data).map_err(|e| e.to_string())?;
    tmp.as_file().sync_all().map_err(|e| e.to_string())?;
    tmp.persist(path).map_err(|e| e.error.to_string())?;
    Ok(())
}

/// Codex staged MCP OAuth file reconciliation helper (mirrors codex/mcp_auth.go).
pub(crate) fn codex_reconcile_mcp_credentials(
    durable_path: &Path,
    staged_path: &Path,
    baseline_path: &Path,
) -> Result<bool, String> {
    let baseline: serde_json::Map<String, Value> = fs::read(baseline_path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let staged: serde_json::Map<String, Value> = fs::read(staged_path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let mut durable: serde_json::Map<String, Value> = fs::read(durable_path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let mut changed = false;
    for (k, v) in &staged {
        if baseline.get(k) != Some(v) && durable.get(k) != Some(v) {
            durable.insert(k.clone(), v.clone());
            changed = true;
        }
    }
    for k in baseline.keys() {
        if !staged.contains_key(k) && durable.get(k) == baseline.get(k) {
            durable.remove(k);
            changed = true;
        }
    }
    if changed {
        let bytes = serde_json::to_vec_pretty(&Value::Object(durable)).map_err(|e| e.to_string())?;
        atomic_write_private(durable_path, &bytes)?;
        atomic_write_private(baseline_path, &bytes)?;
    }
    Ok(changed)
}
