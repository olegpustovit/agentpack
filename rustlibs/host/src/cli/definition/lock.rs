use super::{Handle, LOCK, Value, atomic, document, quoted, read};
use ap_abi::{ERR_OK, ERR_UNSUPPORTED, OP_PM_DECODE_PROJECT_LOCK, OP_PM_LOCK_CHECK};
use serde::Deserialize;
use std::{fmt::Write, path::Path};

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Lock {
    pub meta: Meta,
    pub config: Value,
    pub packages: Vec<Package>,
    pub mcp_servers: Vec<Value>,
    pub legacy_content_hashes: usize,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct Meta {
    pub name: String,
    pub version: String,
}

#[derive(Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Package {
    pub module: String,
    pub direct: bool,
    pub kind: String,
    pub url: String,
    pub owner: String,
    pub repo: String,
    pub path: String,
    pub commit: String,
    #[serde(alias = "cache_key")]
    pub cache_key: String,
    #[serde(alias = "content_hash")]
    pub content_hash: String,
    pub name: String,
}

pub(crate) struct Error {
    pub message: String,
    pub hash: bool,
    malformed: Option<(String, String)>,
}

impl Error {
    pub(super) fn command_message(self) -> String {
        if let Some((details, summary)) = self.malformed {
            eprint!("{details}");
            return summary;
        }
        self.message
    }
}

impl From<String> for Error {
    fn from(message: String) -> Self {
        Self {
            message,
            hash: false,
            malformed: None,
        }
    }
}

pub(super) fn empty(name: &str, version: &str) -> Lock {
    Lock {
        meta: Meta {
            name: name.into(),
            version: version.into(),
        },
        ..Lock::default()
    }
}

pub(super) fn load(pm: &mut Handle, root: &Path) -> Result<Option<Lock>, Error> {
    let path = root.join(LOCK);
    let Some(text) = read(&path).map_err(|message| Error {
        message,
        hash: true,
        malformed: None,
    })?
    else {
        return Ok(None);
    };
    load_text(pm, &path, &text).map(Some)
}

pub(crate) fn load_text(pm: &mut Handle, path: &Path, text: &str) -> Result<Lock, Error> {
    let (status, [data]) = pm.invoke(OP_PM_DECODE_PROJECT_LOCK, &[text.as_bytes()], 32 << 20)?;
    let mut value: Value = if status == ERR_UNSUPPORTED {
        document::decode_lock(text, path)?
    } else {
        serde_json::from_slice(&data).map_err(|error| format!("parse lockfile: {error}"))?
    };
    let malformed = |module: &Value, value: &Value| {
        let module = module.as_str().unwrap_or_default();
        let path = path.display();
        let fix = "restore pack.lock from version control, or upgrade agentpack if a newer version wrote it";
        Error {
            message: format!("invalid content hash in lockfile: package {module} has content_hash {value} in {path}, but a content hash must be sha256-tree-v2: followed by 64 lowercase hex digits; nothing was fetched or staged; {fix}"),
            hash: true,
            malformed: Some((
                format!("invalid content_hash in pack.lock: {module}\n  found     {value}\n  expected  sha256-tree-v2:<64 lowercase hex digits>\n  lockfile  {path}\n  fix       {fix}\n"),
                format!("invalid content_hash for {module} in pack.lock: nothing was fetched or staged"),
            )),
        }
    };
    if status != ERR_OK && status != ERR_UNSUPPORTED {
        let error = match value["error"].as_str() {
            Some("malformedHash") => return Err(malformed(&value["module"], &value["value"])),
            Some("invalidKind") => format!("unknown package kind {}", value["value"]),
            Some("versionConflict") => {
                format!("conflicting lockfile_version values in {}", path.display())
            }
            Some("unsupportedVersion") => format!(
                "unsupported lockfile_version {} (expected 2 to 4); run \x60agentpack lock\x60 to regenerate {}",
                value["value"],
                path.display()
            ),
            _ => "decode project lock".to_owned(),
        };
        return Err(format!("parse lockfile: {error}").into());
    }
    if status == ERR_UNSUPPORTED {
        validate_fallback(&mut value, path, malformed)?;
    }
    let lock: Lock =
        serde_json::from_value(value).map_err(|error| format!("parse lockfile: {error}"))?;
    if !lock.packages.is_empty() {
        let clean = lock.encode();
        let (status, _) = pm.invoke::<0>(OP_PM_LOCK_CHECK, &[clean.as_bytes()], 0)?;
        if status != ERR_OK {
            return Err(Error { hash: true, malformed: None, message: "pack.lock package pins are invalid; nothing was fetched or staged; restore pack.lock from version control".into() });
        }
    }
    Ok(lock)
}

fn validate_fallback(
    value: &mut Value,
    path: &Path,
    malformed: impl Fn(&Value, &Value) -> Error,
) -> Result<(), Error> {
    let version = value["lockfileVersion"].as_u64().unwrap_or(0);
    let legacy = value["lockfile-version"].as_u64().unwrap_or(0);
    if version != 0 && legacy != 0 && legacy != version {
        return Err(format!(
            "parse lockfile: conflicting lockfile_version values in {}",
            path.display()
        )
        .into());
    }
    let version = if version != 0 { version } else { legacy };
    if !(2..=4).contains(&version) {
        return Err(format!("parse lockfile: unsupported lockfile_version {version} (expected 2 to 4); run \x60agentpack lock\x60 to regenerate {}", path.display()).into());
    }
    let mut legacy_hashes = 0;
    if let Some(packages) = value.get_mut("packages").and_then(Value::as_array_mut) {
        for package in packages {
            if package["kind"]
                .as_str()
                .is_some_and(|kind| !matches!(kind, "" | "plugin" | "skill"))
            {
                return Err(
                    format!("parse lockfile: unknown package kind {}", package["kind"]).into(),
                );
            }
            if let Some(hash) = package.get("contentHash") {
                let hash_text = hash.as_str().unwrap_or_default();
                let valid = ["sha256-tree-v2:", "sha256-tree-v1:"].iter().any(|prefix| {
                    hash_text.strip_prefix(prefix).is_some_and(|hex| {
                        hex.len() == 64
                            && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                    })
                });
                if !valid {
                    return Err(malformed(&package["module"], hash));
                }
                if hash_text.starts_with("sha256-tree-v1:") {
                    legacy_hashes += 1;
                    package.as_object_mut().unwrap().remove("contentHash");
                }
            }
        }
    }
    value["legacyContentHashes"] = serde_json::json!(legacy_hashes);
    Ok(())
}

impl Lock {
    pub fn save(&self, root: &Path) -> Result<(), String> {
        let path = root.join(LOCK);
        let output = self.encode();
        if read(&path)?.as_deref() != Some(&output) {
            atomic(&path, &output)?;
        }
        Ok(())
    }

    pub(crate) fn encode(&self) -> String {
        let version = if self.mcp_servers.iter().any(|server| {
            server["tree"]
                .as_array()
                .is_some_and(|tree| !tree.is_empty())
        }) {
            4
        } else if !self.mcp_servers.is_empty()
            || self.packages.iter().any(|p| !p.content_hash.is_empty())
        {
            3
        } else {
            2
        };
        let mut out = format!("lockfile_version = {version}\n\n[meta]\n");
        field(&mut out, "name", &self.meta.name);
        field(&mut out, "version", &self.meta.version);
        if let Some(disabled) = self.config["disabledPlugins"]
            .as_array()
            .filter(|values| !values.is_empty())
        {
            out.push_str("\n[config]\n");
            strings(&mut out, "disabled_plugins", disabled);
        }
        let mut packages: Vec<_> = self.packages.iter().collect();
        packages.sort_by_key(|package| &package.module);
        for p in packages {
            out.push_str("\n[[packages]]\n");
            field(&mut out, "module", &p.module);
            if p.direct {
                out.push_str("direct = true\n");
            }
            for (key, value, required) in [
                ("kind", &p.kind, true),
                ("url", &p.url, true),
                ("owner", &p.owner, true),
                ("repo", &p.repo, true),
                ("path", &p.path, false),
                ("commit", &p.commit, true),
                ("cache_key", &p.cache_key, true),
                ("content_hash", &p.content_hash, false),
                ("name", &p.name, false),
            ] {
                if required || !value.is_empty() {
                    field(&mut out, key, value);
                }
            }
        }
        let mut servers: Vec<_> = self.mcp_servers.iter().collect();
        servers.sort_by_key(|server| server["name"].as_str().unwrap_or_default());
        for server in servers {
            out.push_str("\n[[mcp_servers]]\n");
            record(
                &mut out,
                server,
                &[
                    ("name", "name"),
                    ("source", "source"),
                    ("launcher", "launcher"),
                    ("status", "status"),
                    ("definition", "definition"),
                ],
                true,
            );
            record(
                &mut out,
                server,
                &[
                    ("requested", "requested"),
                    ("package", "package"),
                    ("version", "version"),
                    ("integrity", "integrity"),
                    ("registry", "registry"),
                    ("host", "host"),
                    ("command", "command"),
                    ("allow_unpinned", "allowUnpinned"),
                    ("reason", "reason"),
                    ("bin", "bin"),
                    ("tree_digest", "treeDigest"),
                ],
                false,
            );
            for item in server["tree"].as_array().into_iter().flatten() {
                out.push_str("\n[[mcp_servers.tree]]\n");
                record(
                    &mut out,
                    item,
                    &[
                        ("path", "path"),
                        ("version", "version"),
                        ("integrity", "integrity"),
                    ],
                    true,
                );
                record(
                    &mut out,
                    item,
                    &[
                        ("resolved", "resolved"),
                        ("optional", "optional"),
                        ("os", "os"),
                        ("cpu", "cpu"),
                    ],
                    false,
                );
            }
        }
        out
    }
}

pub(super) fn literal(value: &str) -> String {
    if value.contains('\'') || value.chars().any(|c| c.is_control() && c != '\t') {
        quoted(value)
    } else {
        format!("'{value}'")
    }
}

fn field(out: &mut String, key: &str, value: &str) {
    writeln!(out, "{key} = {}", literal(value)).unwrap();
}

fn strings(out: &mut String, key: &str, value: &[Value]) {
    let items = value
        .iter()
        .filter_map(Value::as_str)
        .map(literal)
        .collect::<Vec<_>>();
    writeln!(out, "{key} = [{}]", items.join(", ")).unwrap();
}

fn record(out: &mut String, value: &Value, keys: &[(&str, &str)], required: bool) {
    for (key, name) in keys {
        if let Some(s) = value[*name].as_str().filter(|s| required || !s.is_empty()) {
            field(out, key, s);
        } else if required {
            field(out, key, "");
        } else if value[*name] == true {
            writeln!(out, "{key} = true").unwrap();
        } else if let Some(items) = value[*name].as_array().filter(|items| !items.is_empty()) {
            strings(out, key, items);
        }
    }
}
