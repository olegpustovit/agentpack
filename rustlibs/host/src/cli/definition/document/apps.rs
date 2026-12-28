//! The project manifest format used by package commands and app settings.

use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Component, Path},
};

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Spec {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub git_identity: String,
    pub run: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub prepare: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cwd: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub url_path: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub ready_path: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub port: u16,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}

fn is_zero(number: &u16) -> bool {
    *number == 0
}
fn is_false(value: &bool) -> bool {
    !value
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Entry {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub secret: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub optional: bool,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Config {
    #[serde(deserialize_with = "null_default")]
    pub apps: BTreeMap<String, Spec>,
    #[serde(deserialize_with = "null_default")]
    pub env: BTreeMap<String, Entry>,
}

fn null_default<'de, D: serde::Deserializer<'de>, T: Deserialize<'de> + Default>(
    d: D,
) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 63
        && name
            .bytes()
            .enumerate()
            .all(|(i, b)| b.is_ascii_lowercase() || b.is_ascii_digit() || i != 0 && b == b'-')
}

pub fn valid_env(name: &str) -> bool {
    if name.is_empty()
        || name.len() > 128
        || !name
            .bytes()
            .enumerate()
            .all(|(i, b)| b.is_ascii_alphabetic() || b == b'_' || i != 0 && b.is_ascii_digit())
    {
        return false;
    }
    let upper = name.to_ascii_uppercase();
    !matches!(
        upper.as_str(),
        "PORT"
            | "PATH"
            | "HOME"
            | "SHELL"
            | "COMSPEC"
            | "PATHEXT"
            | "SYSTEMROOT"
            | "WINDIR"
            | "USERPROFILE"
    ) && !["AGENTPACK_", "LD_", "DYLD_", "GIT_"]
        .into_iter()
        .any(|prefix| upper.starts_with(prefix))
}

fn valid_env_value(s: &str) -> bool {
    s.len() <= 8192 && !s.contains(char::from(0))
}

fn valid_cwd(raw: &str) -> bool {
    if raw.len() > 1024 || raw.contains(['\\', ':', char::from(0)]) {
        return false;
    }
    let mut depth = 0;
    for component in Path::new(raw).components() {
        match component {
            Component::CurDir => (),
            Component::Normal(_) => depth += 1,
            Component::ParentDir if depth > 0 => depth -= 1,
            _ => return false,
        }
    }
    true
}

fn valid_url(raw: &str) -> bool {
    if raw.is_empty() {
        return true;
    }
    if raw.len() > 1024
        || raw.split('%').skip(1).any(|s| {
            !s.as_bytes()
                .get(..2)
                .is_some_and(|digits| digits.iter().all(u8::is_ascii_hexdigit))
        })
    {
        return false;
    }
    let Ok(decoded) = percent_encoding::percent_decode_str(raw).decode_utf8() else {
        return false;
    };
    decoded.starts_with('/')
        && !decoded.starts_with("//")
        && !decoded.contains(['?', '#', '\\', '%', char::from(0), '\r', '\n', '\t'])
        && !decoded
            .split('/')
            .any(|segment| matches!(segment, "." | ".."))
}

impl Config {
    pub fn validate(&self) -> Result<(), &'static str> {
        for (name, entry) in &self.env {
            if !valid_env(name)
                || entry.secret == entry.value.is_some()
                || entry.optional && !entry.secret
                || entry.value.as_deref().is_some_and(|s| !valid_env_value(s))
            {
                return Err("invalid project environment entry");
            }
        }
        for (name, app) in &self.apps {
            if !valid_name(name)
                || !valid_env_value(&app.run)
                || app.run.trim().is_empty()
                || app.prepare.len() > 16
                || app.env.len() > 64
                || app.port > 65526
            {
                return Err("invalid app definition");
            }
            if app.git_identity.len() > 128
                || app.git_identity.contains(['\n', '\r', char::from(0)])
            {
                return Err("invalid app Git identity ID");
            }
            if app
                .prepare
                .iter()
                .any(|command| !valid_env_value(command) || command.trim().is_empty())
            {
                return Err("invalid app prepare command");
            }
            if !valid_cwd(&app.cwd) || !valid_url(&app.url_path) || !valid_url(&app.ready_path) {
                return Err("invalid app working directory or URL path");
            }
            for (name, value) in &app.env {
                let collides = self.env.iter().any(|(key, entry)| {
                    entry.secret
                        && if cfg!(windows) {
                            name.eq_ignore_ascii_case(key)
                        } else {
                            name == key
                        }
                });
                if !valid_env(name) || !valid_env_value(value) || collides {
                    return Err("invalid app environment override");
                }
            }
        }
        Ok(())
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Manifest {
    #[serde(deserialize_with = "manifest_apps")]
    apps: BTreeMap<String, Spec>,
    env: BTreeMap<String, ManifestEntry>,
}

fn manifest_apps<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<BTreeMap<String, Spec>, D::Error> {
    let apps = BTreeMap::<String, serde_json::Map<String, serde_json::Value>>::deserialize(d)?;
    apps.into_iter()
        .map(|(name, mut fields)| {
            fields.retain(|key, _| {
                matches!(
                    key.as_str(),
                    "run"
                        | "prepare"
                        | "cwd"
                        | "url_path"
                        | "ready_path"
                        | "port"
                        | "env"
                        | "git_identity"
                )
            });
            serde_json::from_value(serde_json::Value::Object(fields))
                .map(|spec| (name, spec))
                .map_err(serde::de::Error::custom)
        })
        .collect()
}

#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum ManifestEntry {
    Plain(String),
    Vault(VaultEntry),
    Invalid(serde_json::Value),
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct VaultEntry {
    secret: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    optional: bool,
}

impl TryFrom<Manifest> for Config {
    type Error = &'static str;
    fn try_from(manifest: Manifest) -> Result<Self, Self::Error> {
        let env = manifest
            .env
            .into_iter()
            .map(|(name, entry)| {
                let entry = match entry {
                    ManifestEntry::Plain(value) => Entry {
                        value: Some(value),
                        ..Entry::default()
                    },
                    ManifestEntry::Vault(vault) if vault.secret => Entry {
                        value: None,
                        secret: vault.secret,
                        optional: vault.optional,
                    },
                    ManifestEntry::Vault(_) => return Err("invalid Vault declaration in [env]"),
                    ManifestEntry::Invalid(value) => {
                        return Err(if value.is_object() {
                            "invalid Vault declaration in [env]"
                        } else {
                            "invalid entry in [env]"
                        })
                    }
                };
                Ok((name, entry))
            })
            .collect::<Result<_, _>>()?;
        let config = Self {
            apps: manifest.apps,
            env,
        };
        config.validate()?;
        Ok(config)
    }
}

pub fn replace_config(
    document: &mut toml_edit::DocumentMut,
    config: Config,
) -> Result<(), (u16, &'static str)> {
    const REFUSED: (u16, &'static str) = (409, "Cannot update project app manifest");
    let updated = Manifest {
        apps: config.apps,
        env: config
            .env
            .into_iter()
            .map(|(name, entry)| {
                let value = match entry.value {
                    Some(value) => ManifestEntry::Plain(value),
                    None => ManifestEntry::Vault(VaultEntry {
                        secret: true,
                        optional: entry.optional,
                    }),
                };
                (name, value)
            })
            .collect(),
    };
    let mut replacement = toml_edit::ser::to_document(&updated).map_err(|_| REFUSED)?;
    for (key, empty) in [
        ("env", updated.env.is_empty()),
        ("apps", updated.apps.is_empty()),
    ] {
        document.remove(key);
        if !empty {
            document.insert(key, replacement.remove(key).ok_or(REFUSED)?);
        }
    }
    Ok(())
}

pub fn parse_manifest_config(bytes: &[u8]) -> Result<Config, &'static str> {
    toml_edit::de::from_slice::<Manifest>(bytes)
        .map_err(|_| "invalid app definition")?
        .try_into()
}

#[cfg(test)]
#[test]
fn project_manifest_accepts_app_extensions_and_rejects_secret_overrides() {
    let config = b"
[env]
TOKEN = { secret = true, optional = true }
[apps.dev]
run = 'make dev'
ready_path = '/ready'
future_setting = true
";
    assert!(super::decode_manifest(std::str::from_utf8(config).unwrap(), "demo").is_ok());
    let mut invalid = config.to_vec();
    invalid.extend_from_slice(b"[apps.dev.env]\nTOKEN = 'literal'\n");
    assert_eq!(
        parse_manifest_config(&invalid).err(),
        Some("invalid app environment override")
    );
}
