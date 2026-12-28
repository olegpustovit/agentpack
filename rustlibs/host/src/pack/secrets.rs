use serde_json::Value;
use std::{collections::BTreeMap, sync::LazyLock};

pub(super) fn validate(manifest: &[u8], lock: &[u8]) -> Result<(), super::Failure> {
    for bytes in [manifest, lock] {
        let mut tree: Value =
            toml_edit::de::from_slice(bytes).map_err(|_| (400, "invalid pack document"))?;
        let mut local = BTreeMap::new();
        redact(&mut tree, "", true, &mut local);
        if !local.is_empty() {
            return Err((
                422,
                "Move local values to an MCP connection or other local configuration before ejecting",
            ));
        }
    }
    Ok(())
}

fn pointer(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

fn shaped(value: &str) -> bool {
    let shown = crate::state::obs::redact_text(value);
    shown == "[redacted]" && shown != value
}

fn inline_value(
    value: &mut Value,
    path: String,
    substitute: &str,
    bindings: &mut BTreeMap<String, String>,
) -> bool {
    let Value::String(secret) = value else {
        return false;
    };
    bindings.insert(path, std::mem::replace(secret, substitute.into()));
    true
}

pub(super) fn redact(
    value: &mut Value,
    path: &str,
    root: bool,
    bindings: &mut BTreeMap<String, String>,
) {
    static FLAG: LazyLock<regex_lite::Regex> = LazyLock::new(|| {
        regex_lite::Regex::new(
        r"(?i)^--?(?:api[_-]?key|token|access[_-]?token|refresh[_-]?token|password|passwd|secret|client[_-]?secret|authorization|credential)$"
    ).unwrap()
    });
    match value {
        Value::Object(object) => {
            for (key, child) in object {
                if root && matches!(key.as_str(), "apps" | "env") {
                    continue;
                }
                let path = format!("{path}/{}", pointer(key));
                if matches!(key.as_str(), "env" | "headers") {
                    if let Some(fields) = child.as_object_mut() {
                        for (name, value) in fields {
                            let path = format!("{path}/{}", pointer(name));
                            if !inline_value(value, path.clone(), "", bindings) {
                                redact(value, &path, false, bindings);
                            }
                        }
                        continue;
                    }
                }
                if child.as_str().is_some_and(|text| {
                    shaped(text)
                        || text == "<local>"
                        || (!text.is_empty() && crate::state::obs::credential_key(key))
                }) {
                    inline_value(child, path, "<local>", bindings);
                } else {
                    redact(child, &path, false, bindings);
                }
            }
        }
        Value::Array(values) => {
            let mut secret_arg = false;
            for (i, child) in values.iter_mut().enumerate() {
                let path = format!("{path}/{i}");
                if let Some(raw) = child.as_str() {
                    if (secret_arg && !raw.starts_with('-')) || raw == "<local>" || shaped(raw) {
                        inline_value(child, path, "<local>", bindings);
                        secret_arg = false;
                    } else {
                        secret_arg = FLAG.is_match(raw);
                    }
                } else {
                    redact(child, &path, false, bindings);
                    secret_arg = false;
                }
            }
        }
        _ => {}
    }
}
