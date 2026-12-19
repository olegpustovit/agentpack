//! Host diagnostics. Day files and state are separate libap_db handles.
use super::*;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::PathBuf,
};
mod redact;
pub(crate) use redact::credential_key;
// obs.Redact for one string shown to a person: secrets become [redacted].
pub(crate) fn redact_text(s: &str) -> String {
    redact::clean(s, 4096)
}
use redact::clean;

fn err(error: impl std::fmt::Display) -> String {
    error.to_string()
}
fn digest(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
fn now() -> DateTime<Utc> {
    SystemTime::now().into()
}
fn stamp(t: DateTime<Utc>) -> String {
    let mut s = t.format("%Y-%m-%dT%H:%M:%S%.f").to_string();
    if s.contains('.') {
        s.truncate(s.trim_end_matches('0').len());
    }
    s.push('Z');
    s
}
fn timestamp<S: serde::Serializer>(t: &DateTime<Utc>, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&stamp(*t))
}
fn hex(s: &str, n: usize) -> bool {
    s.len() == n && s.bytes().all(|b| b.is_ascii_hexdigit())
}
fn valid_id(s: &str, n: usize) -> bool {
    hex(s, n) && s.bytes().all(|b| !b.is_ascii_uppercase()) && s.bytes().any(|b| b != b'0')
}
pub(crate) fn trace_parent(s: &str) -> Option<&str> {
    let mut parts = s.split('-');
    let (Some("00"), Some(id), Some(span), Some("00" | "01"), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return None;
    };
    (valid_id(id, 32) && valid_id(span, 16)).then_some(id)
}
fn random_id<const N: usize>() -> String {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).expect("OS randomness");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
#[derive(Default, Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Event {
    #[serde(serialize_with = "timestamp")]
    pub ts: DateTime<Utc>,
    pub duration_us: i64,
    pub trace_id: String,
    pub span_id: String,
    pub node_id: String,
    pub proc: String,
    pub kind: String,
    pub name: String,
    pub level: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub error_trace: bool,
    pub status: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub session_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub user: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub fingerprint: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub stack: String,
    pub attrs: Value,
    #[serde(skip)]
    source: Option<(String, i64)>,
    #[serde(skip)]
    position: i64,
}
impl Event {
    pub(crate) fn new(node: &str, proc: &str, kind: &str, name: &str, parent: &str) -> Self {
        let arch = match std::env::consts::ARCH {
            "aarch64" => "arm64",
            "x86_64" => "amd64",
            v => v,
        };
        let os = if cfg!(target_os = "macos") {
            "darwin"
        } else {
            std::env::consts::OS
        };
        Self {
            ts: now(),
            trace_id: trace_parent(parent)
                .map(str::to_owned)
                .unwrap_or_else(random_id::<16>),
            span_id: random_id::<8>(),
            node_id: node.into(),
            proc: proc.into(),
            kind: kind.into(),
            name: name.into(),
            level: "info".into(),
            attrs: json!({"pid":std::process::id(),"version":crate::VERSION,"commit":option_env!("AGENTPACK_COMMIT").unwrap_or(""),"schema_version":SUPPORTED_SCHEMA,"os":os,"arch":arch}),
            ..Self::default()
        }
    }
    pub(crate) fn fail(&mut self, message: &str) {
        self.level = "error".into();
        self.attrs["errors"] = json!([{"type":"*errors.errorString","message":message}]);
    }
    pub(crate) fn valid(&self) -> bool {
        self.ts.timestamp() > 0 && valid_id(&self.trace_id, 32) && valid_id(&self.span_id, 16)
    }
    fn order(&self) -> (i64, &str, &str, &str) {
        (
            self.ts.timestamp_micros(),
            &self.node_id,
            &self.trace_id,
            &self.span_id,
        )
    }
    fn sanitized(mut self, limit: usize) -> Self {
        if !valid_id(&self.trace_id, 32) || !valid_id(&self.span_id, 16) {
            self.trace_id = random_id::<16>();
            self.span_id = random_id::<8>()
        }
        if self.level == "error" {
            if !hex(&self.fingerprint, 64) {
                self.fingerprint = redact::fingerprint(&self)
            }
        } else {
            self.level = "info".into();
            self.fingerprint.clear()
        }
        for field in [
            &mut self.kind,
            &mut self.name,
            &mut self.node_id,
            &mut self.proc,
            &mut self.session_id,
            &mut self.user,
        ] {
            *field = clean(field, 256)
        }
        self.stack = clean(&self.stack, 4096);
        if !self.attrs.is_object() {
            self.attrs = json!({});
        }
        let mut essential = json!({});
        for k in ["version", "commit", "os", "arch", "schema_version", "pid"] {
            essential[k] = if matches!(k, "schema_version" | "pid") {
                json!(self.attrs[k].as_i64().unwrap_or_default())
            } else {
                json!(clean(self.attrs[k].as_str().unwrap_or_default(), 256))
            };
        }
        let mut budget = 16384;
        redact::redact(&mut self.attrs, 0, &mut budget);
        for (k, v) in essential.as_object().unwrap() {
            if self.attrs.get(k).is_none() {
                self.attrs[k] = v.clone()
            }
        }
        if self.to_string_len() > limit {
            essential["truncated"] = json!(true);
            if let Some(first) = self.attrs["errors"][0].as_object() {
                essential["errors"] = json!([{"type":clean(first.get("type").and_then(Value::as_str).unwrap_or_default(),128),"message":clean(first.get("message").and_then(Value::as_str).unwrap_or_default(),512)}]);
            }
            self.attrs = essential;
            self.stack.truncate(self.stack.floor_char_boundary(2048));
            if self.to_string_len() > limit {
                self.stack.clear();
                for field in [
                    &mut self.kind,
                    &mut self.name,
                    &mut self.node_id,
                    &mut self.proc,
                    &mut self.session_id,
                    &mut self.user,
                ] {
                    field.truncate(field.floor_char_boundary(128))
                }
                for k in ["version", "commit", "os", "arch"] {
                    if let Value::String(s) = &mut self.attrs[k] {
                        s.truncate(s.floor_char_boundary(128))
                    }
                }
            }
        }
        self
    }
    fn to_string_len(&self) -> usize {
        serde_json::to_vec(self).map_or(usize::MAX, |v| v.len())
    }
    fn title(&self) -> String {
        self.attrs["errors"][0]["message"]
            .as_str()
            .or_else(|| self.attrs["message"].as_str())
            .map(|s| clean(s, 256))
            .unwrap_or_else(|| clean(&format!("{} failed", self.name), 256))
    }
}

pub(crate) mod store;
use store::*;
pub(crate) mod issues;
pub(crate) mod spool;
pub(crate) mod trace;
use trace::Position;

mod bundle;
pub(crate) mod cli;
pub(crate) fn command_failure(args: &[std::ffi::OsString]) {
    let Some(home) = libraries::agentpack_home() else {
        return;
    };
    let name = match args.first().and_then(|s| s.to_str()) {
        Some(c @ ("logs" | "gateway" | "state" | "lib" | "pm" | "service")) => {
            format!("agentpack {c}")
        }
        _ => "agentpack".to_owned(),
    };
    let mut event = Event::new("local", "cli", "cli", &name, "");
    event.status = 1;
    event.fail("command exited with status 1");
    if let Err(e) = spool::write(&home, event) {
        use std::io::Write;
        let _ = writeln!(std::io::stderr().lock(), "diagnostic spool is not saved: {}", clean(&e, 256));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn go_redaction_fixture() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../../testdata/obs/redaction.json"
        ))
        .unwrap();
        let mut value = fixture["input"].clone();
        let mut budget = 16384;
        redact::redact(&mut value, 0, &mut budget);
        assert_eq!(value, fixture["want"]);
    }
    #[test]
    fn cursor_scope_and_event_bounds() {
        let mut e = Event::new("source", "gateway", "worker", "failure", "");
        e.fail(&"\0".repeat(8000));
        e.stack = "\0".repeat(4096);
        let event = e.sanitized(16384);
        assert!(event.to_string_len() <= 16384);
        assert_eq!(
            trace_parent(&format!("00-{}-{}-01", event.trace_id, event.span_id)),
            Some(event.trace_id.as_str())
        );
        assert!(trace_parent("00-00000000000000000000000000000000-5555555555555555-01").is_none());
    }
}

pub(crate) mod runtime;
