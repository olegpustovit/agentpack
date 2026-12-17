use super::*;
use regex_lite::Regex;
use std::sync::LazyLock;

// Keep these patterns in sync with internal/obs/redact.go.
fn pattern(s: &str) -> Regex {
    Regex::new(s).expect("diagnostic regex")
}
static KEY: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?i)(?:^|[^a-z0-9])(?:tokens?|secrets?|password|passwd|(?:api|private|client)[_-]?key|authorization|credentials?|auth|signature|sig)(?:$|[^a-z0-9])",
    )
});
static ACRONYM: LazyLock<Regex> = LazyLock::new(|| pattern(r"([A-Z])([A-Z][a-z])"));
static CAMEL: LazyLock<Regex> = LazyLock::new(|| pattern(r"([a-z0-9])([A-Z])"));
static VALUE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?i)(<local>|bearer\s+[^\s,;]+|basic\s+[^\s,;]+|(?:token|api[_-]?key|access[_-]?token|refresh[_-]?token|password|secret|authorization)\s*[=:]\s*[^\s,;]+|://[^/@\s]+:[^/@\s]+@|\b(?:gh[pousr]_[A-Za-z0-9_]{20,}|github_pat_[A-Za-z0-9_]{20,}|sk-ant-[A-Za-z0-9_-]+|sk-[A-Za-z0-9_-]{20,}|eyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+|xox[baprs]-[A-Za-z0-9-]{20,})\b)",
    )
});

pub(crate) fn credential_key(key: &str) -> bool {
    let key = key.replace('ſ', "s").replace('K', "K");
    let key = key.as_str();
    let split = ACRONYM.replace_all(key, "${1}_$2");
    KEY.is_match(key) || KEY.is_match(&CAMEL.replace_all(&split, "${1}_$2"))
}
fn secret(s: &str) -> bool {
    if s.starts_with("//")
        && s[2..]
            .split('/')
            .next()
            .is_some_and(|host| host.contains('@'))
    {
        return true;
    }
    if VALUE.is_match(&s.replace('ſ', "s").replace('K', "K")) {
        return true;
    }
    if s.contains('@')
        && url::Url::parse(s)
            .is_ok_and(|url| !url.username().is_empty() || url.password().is_some())
    {
        return true;
    }
    s.split_once('?').is_some_and(|(_, query)| {
        url::form_urlencoded::parse(query.as_bytes()).any(|(key, _)| {
            key.eq_ignore_ascii_case("key") || credential_key(&key.replace('.', "_"))
        })
    })
}
pub(super) fn clean(s: &str, limit: usize) -> String {
    let s = if secret(s) { "[redacted]" } else { s };
    s[..s.floor_char_boundary(limit.min(4096))].to_owned()
}
pub(super) fn redact(value: &mut Value, depth: usize, budget: &mut usize) {
    if depth >= 6 || *budget == 0 {
        *value = json!("[truncated]");
        return;
    }
    *budget = budget.saturating_sub(8);
    match value {
        Value::String(s) => {
            *s = clean(s, *budget);
            *budget -= s.len()
        }
        Value::Array(a) => {
            let mut n = 0;
            for child in a.iter_mut() {
                if *budget == 0 {
                    break;
                }
                redact(child, depth + 1, budget);
                n += 1
            }
            a.truncate(n)
        }
        Value::Object(m) => {
            for (mut key, mut child) in std::mem::take(m) {
                if *budget == 0 {
                    m.insert("truncated".into(), json!(true));
                    break;
                }
                let lower = key.to_ascii_lowercase();
                if credential_key(&key)
                    || secret(&key)
                    || matches!(
                        lower.as_str(),
                        "cookie"
                            | "set-cookie"
                            | "env"
                            | "environment"
                            | "prompt"
                            | "reply"
                            | "body"
                            | "request_body"
                            | "response_body"
                            | "args"
                            | "arguments"
                            | "output"
                            | "result"
                            | "text"
                            | "content"
                    )
                {
                    continue;
                }
                if lower == "headers" {
                    let Some(headers) = child.as_object_mut() else {
                        continue;
                    };
                    for (k, v) in std::mem::take(headers) {
                        if let Some(name) = [
                            "Content-Type",
                            "Content-Length",
                            "Accept",
                            "Traceparent",
                            "X-Agentpack-Trace",
                        ]
                        .into_iter()
                        .find(|n| k.eq_ignore_ascii_case(n))
                        {
                            if v.is_string() {
                                headers.insert(name.into(), json!([v]));
                            }
                        }
                    }
                }
                key.truncate(key.floor_char_boundary(128));
                *budget = budget.saturating_sub(key.len());
                redact(&mut child, depth + 1, budget);
                m.insert(key, child);
            }
        }
        _ => {}
    }
}

fn normalize(v: &Value) -> String {
    static RULES: LazyLock<[Regex; 5]> = LazyLock::new(|| {
        [
            r#""[^"]*"|'[^']*'|`[^`]*`"#,
            r"(?:[A-Za-z]:[\\/]|/)[^\s,;]+",
            r"\b(?:session|node|trace|request|worker|operation)[_-][A-Za-z0-9_-]+\b",
            r"(?i)\b[0-9a-f]{8,}(?:-[0-9a-f]+)*\b",
            r"\b\d+(?:\.\d+)?\b",
        ]
        .map(pattern)
    });
    RULES
        .iter()
        .fold(v.as_str().unwrap_or("<nil>").into(), |s: String, r| {
            r.replace_all(&s, "<value>").into_owned()
        })
}
pub(super) fn fingerprint(e: &Event) -> String {
    let a = &e.attrs;
    let mut key = e.kind.clone();
    if e.kind == "ui.error" {
        key += &format!(
            "\n{}\n{}\n{}",
            a["error_name"].as_str().unwrap_or("<nil>"),
            normalize(&a["message"]),
            a["route"].as_str().unwrap_or("<nil>")
        );
    } else {
        if let Some(errors) = a["errors"].as_array() {
            for error in errors.iter().filter(|v| v.is_object()) {
                key += &format!(
                    "\n{}\n{}",
                    error["type"].as_str().unwrap_or("<nil>"),
                    normalize(&error["message"])
                );
            }
        } else {
            key += &normalize(&a["message"])
        }
        for frame in e
            .stack
            .lines()
            .filter(|s| {
                s.starts_with("github.com/olegpustovit/agentpack/") && !s.contains("/internal/obs.")
            })
            .take(5)
        {
            key.push('\n');
            key += frame;
        }
    }
    digest(&key)
}
