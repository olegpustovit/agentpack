use super::{checkout, *};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    path::{Component, PathBuf},
};

const BAD_CONFIG: Failure = (400, "Invalid stored app configuration");
const BAD_MANIFEST: Failure = (400, "Invalid project app manifest");

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Spec {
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
pub(super) struct Entry {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub secret: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub optional: bool,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct Config {
    #[serde(deserialize_with = "null_default")]
    pub(super) apps: BTreeMap<String, Spec>,
    #[serde(deserialize_with = "null_default")]
    pub(super) env: BTreeMap<String, Entry>,
}

fn null_default<'de, D: serde::Deserializer<'de>, T: Deserialize<'de> + Default>(
    d: D,
) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

pub(super) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 63
        && name
            .bytes()
            .enumerate()
            .all(|(i, b)| b.is_ascii_lowercase() || b.is_ascii_digit() || i != 0 && b == b'-')
}

pub(super) fn valid_env(name: &str) -> bool {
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
    pub(super) fn validate(&self) -> Result<(), &'static str> {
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

fn manifest_apps<'de, D: serde::Deserializer<'de>>(d: D) -> Result<BTreeMap<String, Spec>, D::Error> {
    let apps = BTreeMap::<String, serde_json::Map<String, serde_json::Value>>::deserialize(d)?;
    apps.into_iter().map(|(name, mut fields)| {
        fields.retain(|key, _| matches!(key.as_str(), "run" | "prepare" | "cwd" | "url_path" | "ready_path" | "port" | "env" | "git_identity"));
        serde_json::from_value(serde_json::Value::Object(fields))
            .map(|spec| (name, spec))
            .map_err(serde::de::Error::custom)
    }).collect()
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
                    ManifestEntry::Invalid(value) => return Err(if value.is_object() {
                        "invalid Vault declaration in [env]"
                    } else {
                        "invalid entry in [env]"
                    }),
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

pub(super) fn replace_config(
    document: &mut toml_edit::DocumentMut,
    config: Config,
) -> Result<(), Failure> {
    const REFUSED: Failure = (409, "Cannot update project app manifest");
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

pub(crate) fn parse_manifest_config(bytes: &[u8]) -> Result<Config, &'static str> {
    toml_edit::de::from_slice::<Manifest>(bytes)
        .map_err(|_| "invalid app definition")?
        .try_into()
}

pub(super) fn parse_config(bytes: &[u8]) -> Result<Config, Failure> {
    parse_manifest_config(bytes).map_err(|_| BAD_MANIFEST)
}

pub(super) fn stored_config(db: &mut Handle, key: &str) -> Result<Config, Failure> {
    let config = scalar(
        db,
        b"SELECT spec FROM project_app_configs WHERE project_key=?",
        &[&text_param(key)],
    )?
    .map(|body| serde_json::from_str::<Config>(&body).map_err(|_| BAD_CONFIG))
    .transpose()?
    .unwrap_or_default();
    config.validate().map_err(|_| BAD_CONFIG)?;
    Ok(config)
}

#[derive(Default)]
pub(super) struct AppProject {
    pub key: String,
    pub checkout: PathBuf,
    pub folder_id: String,
    pub manifest: Option<PathBuf>,
}

impl AppProject {
    pub(super) fn resolve(directory: &str, node: &str) -> Result<Self, Failure> {
        if directory.len() > 4096 || !Path::new(directory).is_absolute() {
            return Err((400, "An absolute checkout path is required"));
        }
        let directory =
            checkout::canonical(Path::new(directory)).map_err(|_| (400, "Checkout unavailable"))?;
        if !directory.is_dir() {
            return Err((400, "Checkout unavailable"));
        }
        let key = checkout::key(&directory, node).ok_or((400, "Cannot identify project"))?;
        let (root, definition) = checkout::definition(&directory);
        let checkout = root.unwrap_or(&directory).to_owned();
        // Outside Git the folder's own definition holds the manifest (Go's PackIdentity).
        let manifest = root
            .map_or(definition, |root| checkout::definition(root).1)
            .map(|p| p.join("agentpack.toml"))
            .filter(|p| p.symlink_metadata().is_ok_and(|m| m.is_file()));
        let folder_id = folder_identity(&checkout).ok_or((400, "Cannot verify app checkout"))?;
        Ok(Self {
            key,
            checkout,
            folder_id,
            manifest,
        })
    }

    pub(super) fn config(&self, db: &mut Handle) -> Result<(&'static str, Config), Failure> {
        if let Some(path) = &self.manifest {
            let data = checkout::metadata(path, 8 << 20).map_err(|_| BAD_MANIFEST)?;
            return Ok(("repo", parse_config(&data)?));
        }
        let param = text_param(&self.key);
        let source = if scalar(
            db,
            b"SELECT location FROM project_packs WHERE key=?",
            &[&param],
        )
        .map_err(|_| (500, "Cannot read project pack"))?
        .as_deref()
            == Some("repo")
        {
            "snapshot"
        } else {
            "folded"
        };
        Ok((source, stored_config(db, &self.key)?))
    }

    pub(super) fn edit(
        &self,
        db: &mut Handle,
        home: &Path,
        change: impl FnOnce(&mut Config),
    ) -> Result<(), Failure> {
        let folded = checkout::folded_root(home, &self.key);
        let _folded_lock = checkout::mutation_lock(home, &folded)
            .map_err(|_| (409, "Cannot lock project app settings"))?;
        let _checkout_lock = checkout::mutation_lock(home, &self.checkout)
            .map_err(|_| (409, "Cannot lock checkout app settings"))?;
        let node = mesh::node_id(db)?;
        let current = Self::resolve(&self.checkout.to_string_lossy(), &node)?;
        if current.folder_id != self.folder_id || current.key != self.key {
            return Err((409, "App checkout changed"));
        }
        if let Some(path) = &current.manifest {
            return current.edit_manifest(home, path, change);
        }
        transaction(db, true, |db| {
            let (source, mut config) = current.config(db)?;
            if source == "snapshot" {
                return Err((409, "This branch has no pack files to edit"));
            }
            change(&mut config);
            config.validate().map_err(|error| (409, error))?;
            let payload = serde_json::to_string(&config).map_err(|_| UNAVAILABLE)?;
            exec(db, &[b"INSERT INTO project_app_configs(project_key,spec) VALUES (?,?) ON CONFLICT(project_key) DO UPDATE SET spec=excluded.spec WHERE spec<>excluded.spec", &text_param(&self.key), &text_param(&payload)])
        })
    }

    fn edit_manifest(
        &self,
        home: &Path,
        path: &Path,
        change: impl FnOnce(&mut Config),
    ) -> Result<(), Failure> {
        use std::{fs, io::Write};
        use toml_edit::DocumentMut;
        const REFUSED: Failure = (409, "Cannot update project app manifest");
        let root = path.parent().ok_or(REFUSED)?;
        let _lock = (root != self.checkout)
            .then(|| checkout::mutation_lock(home, root))
            .transpose()
            .map_err(|_| REFUSED)?;
        let data = checkout::metadata(path, 8 << 20).map_err(|_| REFUSED)?;
        let raw = std::str::from_utf8(&data).map_err(|_| BAD_MANIFEST)?;
        let mut document = raw.parse::<DocumentMut>().map_err(|_| BAD_MANIFEST)?;
        let manifest =
            toml_edit::de::from_document::<Manifest>(document.clone()).map_err(|_| BAD_MANIFEST)?;
        let mut config = Config::try_from(manifest).map_err(|_| BAD_MANIFEST)?;
        let before = serde_json::to_vec(&config).map_err(|_| REFUSED)?;
        change(&mut config);
        config.validate().map_err(|error| (409, error))?;
        if serde_json::to_vec(&config).map_err(|_| REFUSED)? == before {
            return Ok(());
        }
        replace_config(&mut document, config)?;
        let mut temporary = tempfile::NamedTempFile::new_in(root).map_err(|_| REFUSED)?;
        let permissions = fs::symlink_metadata(path)
            .map_err(|_| REFUSED)?
            .permissions();
        temporary
            .as_file()
            .set_permissions(permissions)
            .map_err(|_| REFUSED)?;
        temporary
            .write_all(document.to_string().as_bytes())
            .and_then(|_| temporary.as_file().sync_all())
            .map_err(|_| REFUSED)?;
        temporary.persist(path).map_err(|_| REFUSED)?;
        Ok(())
    }
}
