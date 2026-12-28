//! Native credential formats and ownership shared by local launches and session workers.
use super::registry::HarnessKind;
use crate::libraries;
use base64::Engine;
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    time::SystemTime,
};

impl HarnessKind {
    pub fn has_logout(self) -> bool {
        matches!(self, Self::Claude | Self::Cursor | Self::Codex | Self::Grok)
    }

    pub fn has_refresh(self) -> bool {
        matches!(self, Self::Claude | Self::Codex | Self::Grok)
    }

    pub fn freshness_expires(self) -> bool {
        matches!(self, Self::Claude | Self::Cursor | Self::Grok)
    }

    pub fn credential_file(self, agentpack_home: &Path) -> Option<PathBuf> {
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

    pub fn credential_key(self, path: &Path) -> String {
        let base = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        format!("{}/{base}", self.target_name())
    }

    pub fn valid_credential(self, data: &[u8]) -> bool {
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
            Self::OpenCode | Self::Agy => {
                !data.is_empty() && serde_json::from_slice::<Value>(data).is_ok()
            }
            Self::Omp => false,
        }
    }

    pub fn freshness(self, data: &[u8]) -> Option<DateTime<Utc>> {
        match self {
            Self::Claude => {
                let (_, exp_ms) = claude_oauth(data)?;
                (exp_ms > 0)
                    .then(|| DateTime::from_timestamp_millis(exp_ms))
                    .flatten()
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
                    let has_key = obj
                        .get("key")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty());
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

    pub fn resolve_executable(self) -> Option<PathBuf> {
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

    pub fn call_plan(self, op: u32, inputs: &[&[u8]]) -> Option<Vec<String>> {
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

pub fn jwt_claims(token: &str) -> Option<Value> {
    let payload = token.split('.').nth(1)?;
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.as_bytes())
        .ok()?;
    serde_json::from_slice(&decoded).ok()
}

fn jwt_exp(token: &str) -> Option<DateTime<Utc>> {
    let exp = jwt_claims(token)?.get("exp")?.as_i64()?;
    (exp > 0)
        .then(|| DateTime::from_timestamp(exp, 0))
        .flatten()
}

pub fn user_home_dir() -> Option<PathBuf> {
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

/// A nondefault temporary home owns the native sign-ins only when the user home is also temporary.
pub fn owns_agent_credentials(home: &Path) -> bool {
    let resolved = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let temp = std::env::temp_dir();
    // Both spellings: macOS links /var, and the path need not exist yet.
    let inside =
        |path: &Path| path.starts_with(&temp) || resolved(path).starts_with(resolved(&temp));
    crate::libraries::default_agentpack_home()
        .is_some_and(|default| resolved(&default) == resolved(home))
        || !inside(home)
        || user_home_dir().is_some_and(|user| inside(&user))
}
