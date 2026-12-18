//! Library snapshots publish authored settings and keep local values on this node.
use super::*;
use std::sync::LazyLock;

pub(super) fn document(
    bytes: &[u8],
    prefix: &str,
    bindings: &mut BTreeMap<String, String>,
) -> Result<String, Failure> {
    const INVALID: Failure = (400, "invalid snapshot document");
    let mut tree: Value = toml_edit::de::from_slice(bytes).map_err(|_| INVALID)?;
    let count = bindings.len();
    redact(&mut tree, prefix, true, bindings);
    if bindings.len() == count {
        return std::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|_| INVALID);
    }
    toml_edit::ser::to_string(&tree).map_err(|_| INVALID)
}

pub(super) fn restore(
    bytes: &str,
    prefix: &str,
    bindings: &BTreeMap<String, String>,
) -> Result<String, Failure> {
    const INVALID: Failure = (400, "revision needs local configuration on this machine");
    let mut expected = BTreeMap::new();
    let mut original: Value = toml_edit::de::from_str(bytes).map_err(|_| INVALID)?;
    redact(&mut original, prefix, true, &mut expected);
    let mut tree: Value = toml_edit::de::from_str(bytes).map_err(|_| INVALID)?;
    let mut changed = false;
    for (key, value) in bindings {
        let Some(path) = key.strip_prefix(prefix) else {
            continue;
        };
        if !expected.contains_key(key) {
            return Err(INVALID);
        }
        let target = tree
            .pointer_mut(path)
            .and_then(|v| v.as_str().map(str::to_owned))
            .ok_or(INVALID)?;
        if !matches!(target.as_str(), "" | "<local>") {
            return Err(INVALID);
        }
        *tree.pointer_mut(path).ok_or(INVALID)? = Value::String(value.clone());
        changed = true;
    }
    if expected.keys().any(|key| !bindings.contains_key(key)) {
        return Err(INVALID);
    }
    if !changed {
        return Ok(bytes.into());
    }
    let mut check = tree.clone();
    redact(&mut check, prefix, true, &mut BTreeMap::new());
    if check != original {
        return Err(INVALID);
    }
    toml_edit::ser::to_string(&tree).map_err(|_| INVALID)
}

fn pointer(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

fn shaped(value: &str) -> bool {
    let shown = crate::state::obs::redact_text(value);
    shown == "[redacted]" && shown != value
}

pub(super) fn metadata(value: &str) -> String {
    if shaped(value) {
        "<local>".into()
    } else {
        value.into()
    }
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

pub(super) fn redact(value: &mut Value, path: &str, root: bool, bindings: &mut BTreeMap<String, String>) {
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
