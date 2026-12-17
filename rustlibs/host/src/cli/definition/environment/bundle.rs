use super::super::{
    base, decode_manifest, document, fs, hex, io, io_detail, libraries, lock, Path, Sha256, Value,
    LOCK, MANIFEST,
};
use super::{private_file, publication_lock, publish};
use flate2::{read::GzDecoder, write::GzEncoder, Compression};
use serde::{Deserialize, Serialize};
use sha2::Digest;
use std::{collections::BTreeMap, io::Read};

const MAX_FILE: u64 = 4 << 20;
const BUNDLE: &str = "bundle.json";
const FILES: [&str; 3] = [MANIFEST, LOCK, "contract.json"];

#[derive(Deserialize, Serialize)]
struct Metadata {
    schema_version: u32,
    algorithm: String,
    files: BTreeMap<String, String>,
}

type Files = BTreeMap<String, Vec<u8>>;

pub(super) fn read_input(root: &Path) -> Result<Files, String> {
    let mut files = Files::new();
    for name in FILES {
        let path = root.join(name);
        let info = match path.symlink_metadata() {
            Ok(info) => info,
            Err(error) if name == "contract.json" && error.kind() == io::ErrorKind::NotFound => {
                continue
            }
            Err(error) => return Err(format!("read {}: {}", path.display(), io_detail(&error))),
        };
        if !info.is_file() {
            return Err(format!(
                "bundle input {name} must be a regular file, not a symlink"
            ));
        }
        if info.len() > MAX_FILE {
            return Err(format!("bundle file {name} exceeds 4 MiB"));
        }
        let mut data = Vec::new();
        fs::File::open(&path)
            .and_then(|file| file.take(MAX_FILE + 1).read_to_end(&mut data))
            .map_err(|error| io_detail(&error))?;
        if data.len() as u64 > MAX_FILE {
            return Err(format!("bundle file {name} exceeds 4 MiB"));
        }
        files.insert(name.to_owned(), data);
    }
    Ok(files)
}

pub(super) fn export(root: &Path, destination: &Path) -> Result<(), String> {
    let files = read_input(root)?;
    portable(root, &files)?;
    let metadata = Metadata {
        schema_version: 1,
        algorithm: "sha256-file-v1".into(),
        files: files
            .iter()
            .map(|(name, data)| (name.clone(), hex(&Sha256::digest(data))))
            .collect(),
    };
    let metadata = serde_json::to_vec(&metadata).map_err(|error| error.to_string())?;
    let parent = destination
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent).map_err(|error| io_detail(&error))?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".agentpack-export-")
        .tempfile_in(parent)
        .map_err(|error| io_detail(&error))?;
    let mut archive = tar::Builder::new(GzEncoder::new(tmp.as_file_mut(), Compression::default()));
    for name in FILES.into_iter().chain([BUNDLE]) {
        let Some(data) = (if name == BUNDLE {
            Some(&metadata)
        } else {
            files.get(name)
        }) else {
            continue;
        };
        let mut header = tar::Header::new_ustar();
        header.set_mode(0o600);
        header.set_size(data.len() as u64);
        header.set_entry_type(tar::EntryType::Regular);
        header.set_cksum();
        archive
            .append_data(&mut header, name, data.as_slice())
            .map_err(|error| format!("write bundle entry {name}: {}", io_detail(&error)))?;
    }
    archive
        .into_inner()
        .and_then(GzEncoder::finish)
        .map_err(|error| format!("close bundle: {}", io_detail(&error)))?;
    tmp.persist_noclobber(destination).map_err(|error| {
        format!(
            "publish bundle (destination must not exist): {}",
            io_detail(&error.error)
        )
    })?;
    Ok(())
}

pub(super) fn import(path: &Path, dir: &Path) -> Result<(), String> {
    let _guard = publication_lock(dir, ".import.lock")?;
    if !matches!(dir.symlink_metadata(), Err(error) if error.kind() == io::ErrorKind::NotFound) {
        return Err(format!(
            "import destination must not exist: {}",
            dir.display()
        ));
    }
    let input = fs::File::open(path)
        .map_err(|error| format!("open {}: {}", path.display(), io_detail(&error)))?;
    let mut archive = tar::Archive::new(GzDecoder::new(input));
    let mut files = Files::new();
    for entry in archive
        .entries()
        .map_err(|error| io_detail(&error))?
        .raw(true)
    {
        let mut entry =
            entry.map_err(|error| format!("read bundle archive: {}", io_detail(&error)))?;
        let name = String::from_utf8_lossy(&entry.path_bytes()).into_owned();
        if !FILES.contains(&name.as_str()) && name != BUNDLE {
            return Err(format!("unsupported or unsafe bundle entry {name:?}"));
        }
        if files.contains_key(&name) {
            return Err(format!("duplicate bundle entry {name:?}"));
        }
        let size = entry.size();
        if !entry.header().entry_type().is_file() || size > MAX_FILE {
            return Err(format!(
                "bundle entry {name:?} must be a regular file of at most 4 MiB"
            ));
        }
        let mut data = Vec::new();
        entry
            .read_to_end(&mut data)
            .map_err(|error| io_detail(&error))?;
        if data.len() as u64 != size {
            return Err(format!("truncated bundle entry {name:?}"));
        }
        files.insert(name, data);
    }
    if io::copy(&mut archive.into_inner().take(1025), &mut io::sink())
        .map_err(|error| io_detail(&error))?
        > 1024
    {
        return Err("unexpected data after bundle entries".into());
    }
    let incomplete =
        "bundle missing agentpack.toml, pack.lock, or bundle.json; re-export with this version";
    let metadata: Metadata = serde_json::from_slice(&files.remove(BUNDLE).ok_or(incomplete)?)
        .map_err(|error| format!("decode bundle metadata: {error}"))?;
    if !files.contains_key(MANIFEST) || !files.contains_key(LOCK) {
        return Err(incomplete.into());
    }
    if metadata.schema_version != 1 || metadata.algorithm != "sha256-file-v1" {
        return Err("unsupported bundle schema or digest algorithm".into());
    }
    if files.len() != metadata.files.len() {
        return Err("bundle digest manifest does not match entries".into());
    }
    let tmp = tempfile::Builder::new()
        .prefix(".agentpack-import-")
        .tempdir_in(dir.parent().unwrap())
        .map_err(|error| io_detail(&error))?;
    for (name, data) in &files {
        if metadata.files.get(name) != Some(&hex(&Sha256::digest(data))) {
            return Err(format!("bundle digest mismatch for {name}"));
        }
        private_file(&tmp.path().join(name), data)?;
    }
    portable(tmp.path(), &files)?;
    publish(tmp.path(), dir)
}

fn portable(root: &Path, files: &Files) -> Result<(), String> {
    let mut pm = libraries::load_pinned("pm")?.allocate()?;
    let text =
        std::str::from_utf8(&files[MANIFEST]).map_err(|_| "agentpack.toml is not valid UTF-8")?;
    let project = decode_manifest(&mut pm, text, base(root))?;
    for (module, dependency) in document::table(&project["dependencies"]) {
        if dependency["table"]["path"].is_string() {
            return Err(format!("cannot export host-local dependency {module:?}; publish it as a pinned GitHub package first"));
        }
    }
    for (name, server) in document::table(&project["mcp"]["servers"]) {
        for (key, value) in document::table(&server["env"]) {
            if value.as_str().is_some_and(|s| !s.is_empty()) {
                return Err(format!("cannot export inline MCP environment value for {name}.{key}; supply it through the launching environment instead"));
            }
        }
    }
    let lock = lock::load(&mut pm, root)
        .map_err(|error| error.message)?
        .ok_or("export requires pack.lock")?;
    for package in lock.packages {
        if matches!(package.owner.as_str(), "path" | "local")
            || package.url.starts_with("agentpack-local:")
            || package.url.starts_with("file:")
        {
            return Err(format!("cannot export host-local locked package {:?}; publish it as a pinned GitHub package first", package.module));
        }
    }
    validate_contract(root)?;
    let checks = Checks::new();
    for (name, data) in files {
        let value: Value = if name == "contract.json" {
            serde_json::from_slice(data).map_err(|error| format!("parse contract: {error}"))?
        } else {
            document::decode_toml(
                std::str::from_utf8(data).map_err(|_| "TOML is not valid UTF-8")?,
            )?
        };
        checks
            .check(&value)
            .map_err(|error| format!("{name}: {error}"))?;
    }
    Ok(())
}

pub(super) fn validate_contract(root: &Path) -> Result<(), String> {
    let path = root.join("contract.json");
    if !path.exists() {
        return Ok(());
    }
    let bytes = fs::read(&path).map_err(|error| format!("read contract: {}", io_detail(&error)))?;
    let value: Value =
        serde_json::from_slice(&bytes).map_err(|error| format!("parse contract: {error}"))?;
    if value["schema_version"] != 1 {
        return Err("contract schema_version must be 1".into());
    }
    Ok(())
}

struct Checks {
    private: regex_lite::Regex,
    assignment: regex_lite::Regex,
    flag: regex_lite::Regex,
    query: regex_lite::Regex,
}

impl Checks {
    fn new() -> Self {
        let regex = |expr| regex_lite::Regex::new(expr).unwrap();
        Self {
            private: regex(r#"(^|[\s="'])(/[^\s"']+|[A-Za-z]:[\\/][^\s"']+|~[/\\][^\s"']+)"#),
            assignment: regex(
                r#"(?i)(api[_-]?key|(?:access[_-]?)?token|password|secret|authorization)\s*[=:]\s*[^\s"']+"#,
            ),
            flag: regex(
                r"(?i)^--?(?:api[_-]?key|token|access[_-]?token|password|secret|authorization)$",
            ),
            query: regex(r"(?i)(token|secret|password|api[_-]?key|authorization)"),
        }
    }

    fn check(&self, value: &Value) -> Result<(), &'static str> {
        match value {
            Value::Object(table) => {
                for (key, value) in table {
                    self.check_text(key)?;
                    self.check(value)?;
                }
            }
            Value::Array(values) => {
                for item in values {
                    if item.as_str().is_some_and(|item| self.flag.is_match(item)) {
                        return Err("inline credential argument cannot be exported");
                    }
                    self.check(item)?;
                }
            }
            Value::String(text) => self.check_text(text)?,
            _ => {}
        }
        Ok(())
    }

    fn check_text(&self, text: &str) -> Result<(), &'static str> {
        if text.starts_with("file:") || self.private.is_match(text) {
            return Err("host-private path cannot be exported");
        }
        if let Ok(url) = url::Url::parse(text) {
            if !url.username().is_empty() || url.password().is_some() {
                return Err("URL credentials cannot be exported");
            }
            if url.query_pairs().any(|(key, _)| self.query.is_match(&key)) {
                return Err("URL credential query cannot be exported");
            }
        }
        if self.assignment.is_match(text) {
            return Err("inline credential assignment cannot be exported");
        }
        Ok(())
    }
}
