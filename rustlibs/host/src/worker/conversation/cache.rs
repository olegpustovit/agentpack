use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

const PACKAGE: &str = "@agentclientprotocol/claude-agent-acp";
const TREE_PREFIX: &str = "sha256-npm-tree-v1:";
const MARKER: &str = ".agentpack-tree-complete";

#[derive(Deserialize, Serialize)]
struct AdapterSpec {
    server: String,
    package: String,
    version: String,
    registry: String,
    bin: String,
    tree_digest: String,
    tree: Vec<Package>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
struct Package {
    path: String,
    version: String,
    integrity: String,
}

fn adapter_pin(pin: &str) -> Result<(&str, &str), String> {
    let (name, version) = pin.rsplit_once('@').ok_or("invalid Claude adapter pin")?;
    if !matches!(name, PACKAGE | "@agentclientprotocol/codex-acp")
        || semver::Version::parse(version).is_err()
    {
        return Err("invalid Claude adapter pin".into());
    }
    Ok((name, version))
}
pub(crate) fn verified_adapter(home: &Path, pin: &str) -> Result<(PathBuf, File), String> {
    let (name, version) = adapter_pin(pin)?;
    verify_cache(home, name, version, pin)
        .map_err(|error| format!("verify cached Claude adapter {pin}: {error}"))
}

fn verify_cache(home: &Path, name: &str, version: &str, pin: &str) -> io::Result<(PathBuf, File)> {
    let home = home.canonicalize()?;
    let destination = home
        .join("adapters")
        .join(format!("{}@{version}", name.replace(['/', '@'], "_")));
    let slot = destination.canonicalize()?;
    if slot != destination {
        return Err(invalid("adapter slot must be in the local cache"));
    }
    let mut spec: AdapterSpec =
        serde_json::from_slice(&small_file(&slot.join("adapter.json"), 1 << 20)?)?;
    if spec.server != pin
        || spec.package != name
        || spec.version != version
        || spec.registry != "https://registry.npmjs.org"
    {
        return Err(invalid("adapter spec does not match the pinned package"));
    }
    let package_dir = format!("node_modules/{name}");
    if !spec
        .tree
        .iter()
        .any(|entry| entry.path == package_dir && entry.version == version)
    {
        return Err(invalid("adapter spec is missing the pinned root package"));
    }
    let bin = Path::new(&spec.bin);
    if spec.bin.is_empty()
        || spec.bin.contains(['\\', ':'])
        || !bin
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err(invalid("invalid cached adapter executable path"));
    }
    let key = tree_key(&mut spec.tree);
    if spec.tree_digest != format!("{TREE_PREFIX}{key}") {
        return Err(invalid("adapter package tree digest differs"));
    }
    let lock_path = slot.join(format!("{key}.lock"));
    if !lock_path.symlink_metadata()?.is_file() {
        return Err(invalid("adapter lock is not a regular file"));
    }
    let lock = OpenOptions::new().read(true).write(true).open(lock_path)?;
    lock.lock_shared()?;
    let root = slot.join(key);
    if !root.symlink_metadata()?.is_dir() {
        return Err(invalid("adapter tree is not a cache directory"));
    }
    let marker = small_file(&root.join(MARKER), 256)?;
    let mut files_hash = Sha256::new();
    hash_installed_files(&root, &root, &mut files_hash)?;
    let expected = format!(
        "{}\nfiles-sha256:{}",
        spec.tree_digest,
        digest_hex(files_hash)
    );
    if !std::str::from_utf8(&marker).is_ok_and(|marker| marker.trim() == expected) {
        return Err(invalid(
            "cached adapter files differ from their completion marker",
        ));
    }
    let executable = root.join(package_dir).join(bin);
    if !executable.symlink_metadata()?.is_file() {
        return Err(invalid("cached adapter executable is not a regular file"));
    }
    Ok((executable, lock))
}

fn hash_installed_files(root: &Path, directory: &Path, digest: &mut Sha256) -> io::Result<()> {
    let mut entries = fs::read_dir(directory)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let path = entry.path();
        let relative = path.strip_prefix(root).unwrap();
        if relative == Path::new(MARKER) {
            continue;
        }
        let info = entry.metadata()?;
        if info.is_dir() {
            hash_installed_files(root, &path, digest)?;
        } else if info.is_file() {
            let mut file_digest = Sha256::new();
            let mut file = File::open(&path)?;
            let mut buffer = [0; 32 * 1024];
            loop {
                let count = file.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                file_digest.update(&buffer[..count]);
            }
            let relative = relative
                .to_str()
                .ok_or_else(|| invalid("non-Unicode adapter cache path"))?;
            #[cfg(windows)]
            let relative = relative.replace('\\', "/");
            #[cfg(unix)]
            let executable = {
                use std::os::unix::fs::PermissionsExt;
                info.permissions().mode() & 0o111 != 0
            };
            #[cfg(windows)]
            let executable = false;
            digest.update(format!(
                "{relative}\0{executable}\0{}\n",
                digest_hex(file_digest)
            ));
        } else {
            return Err(invalid("adapter tree contains a nonregular file"));
        }
    }
    Ok(())
}

fn digest_hex(digest: Sha256) -> String {
    use std::fmt::Write;
    let mut hex = String::with_capacity(64);
    for byte in digest.finalize() {
        write!(hex, "{byte:02x}").unwrap();
    }
    hex
}

pub(crate) fn small_file(path: &Path, max: u64) -> io::Result<Vec<u8>> {
    if !path.symlink_metadata()?.is_file() {
        return Err(invalid("expected a regular file"));
    }
    let mut bytes = Vec::new();
    File::open(path)?.take(max + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(invalid("file exceeds the size limit"));
    }
    Ok(bytes)
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn tree_key(tree: &mut [Package]) -> String {
    tree.sort_by(|l, r| l.path.cmp(&r.path));
    let mut digest = Sha256::new();
    for package in tree {
        digest.update(format!(
            "{}\0{}\0{}\n",
            package.path, package.version, package.integrity
        ));
    }
    digest_hex(digest)
}

// npm verifies registry integrity and selects native optional packages for the current host.
pub(super) fn ensure_adapter(home: &Path, pin: &str) -> super::Result<(PathBuf, File)> {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    let (name, version) = adapter_pin(pin)?;
    let home = home.canonicalize()?;
    let slot = home
        .join("adapters")
        .join(format!("{}@{version}", name.replace(['/', '@'], "_")));
    let spec = slot.join("adapter.json");
    if spec.try_exists()? {
        return Ok(verified_adapter(&home, pin)?);
    }
    fs::create_dir_all(&slot)?;
    if slot.canonicalize()? != slot {
        return Err("invalid adapter cache directory".into());
    }
    let lock = crate::gateway::lifecycle::open_lock(&slot.join("install.lock"), true)?;
    lock.lock()?;
    if !spec.try_exists()? {
        let tmp = tempfile::tempdir_in(&slot)?;
        fs::write(tmp.path().join("package.json"), b"{\"private\":true}")?;
        let mut npm = Command::new(if cfg!(windows) { "npm.cmd" } else { "npm" });
        npm.current_dir(tmp.path())
            .args([
                "install",
                "--ignore-scripts",
                "--no-audit",
                "--no-fund",
                "--no-bin-links",
                "--package-lock=true",
                "--save-exact",
                "--registry=https://registry.npmjs.org",
                pin,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let (group, mut child) = super::terminal::Group::spawn(&mut npm)?;
        let started = Instant::now();
        loop {
            if let Some(status) = child.try_wait()? {
                if !status.success() {
                    return Err("npm adapter install failed".into());
                }
                break;
            }
            if started.elapsed() > Duration::from_secs(120) {
                group.kill()?;
                child.wait()?;
                return Err("npm adapter install timed out".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        publish_tree(tmp.path(), &slot, name, version, pin)?;
    }
    Ok(verify_cache(&home, name, version, pin)?)
}
fn publish_tree(
    tmp: &Path,
    slot: &Path,
    name: &str,
    version: &str,
    pin: &str,
) -> super::Result<()> {
    use serde_json::Value;
    let lock: Value =
        serde_json::from_slice(&small_file(&tmp.join("package-lock.json"), 8 << 20)?)?;
    let mut tree = vec![];
    for (path, item) in lock["packages"].as_object().ok_or("invalid npm lock")? {
        if path.is_empty() {
            continue;
        }
        if !path.starts_with("node_modules/")
            || path.contains(['\\', ':'])
            || !Path::new(path)
                .components()
                .all(|c| matches!(c, Component::Normal(_)))
        {
            return Err("invalid npm path".into());
        }
        if !tmp.join(path).try_exists()? && item["optional"] == true {
            continue;
        }
        let integrity = super::field(item, "integrity");
        let v = super::field(item, "version");
        if !super::field(item, "resolved").starts_with("https://registry.npmjs.org/")
            || !integrity.starts_with("sha512-")
            || v.is_empty()
            || !tmp.join(path).symlink_metadata()?.is_dir()
        {
            return Err("unverified npm dependency".into());
        }
        tree.push(Package {
            path: path.clone(),
            version: v.into(),
            integrity: integrity.into(),
        });
    }
    let package = format!("node_modules/{name}");
    if !tree
        .iter()
        .any(|entry| entry.path == package && entry.version == version)
    {
        return Err("missing pinned adapter".into());
    }
    let manifest: Value = serde_json::from_slice(&small_file(
        &tmp.join(&package).join("package.json"),
        1 << 20,
    )?)?;
    if manifest["name"] != name || manifest["version"] != version {
        return Err("adapter version mismatch".into());
    }
    let bin = &manifest["bin"];
    let bin = bin
        .as_str()
        .or_else(|| bin.as_object()?.values().next()?.as_str())
        .ok_or("missing adapter executable")?
        .trim_start_matches("./");
    if bin.is_empty()
        || bin.contains(['\\', ':'])
        || !Path::new(bin)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
        || !tmp.join(&package).join(bin).symlink_metadata()?.is_file()
    {
        return Err("invalid adapter executable".into());
    }
    let key = tree_key(&mut tree);
    let digest = format!("{TREE_PREFIX}{key}");
    let spec = AdapterSpec {
        server: pin.into(),
        package: name.into(),
        version: version.into(),
        registry: "https://registry.npmjs.org".into(),
        bin: bin.into(),
        tree_digest: digest.clone(),
        tree,
    };
    let data = serde_json::to_vec(&spec)?;
    if data.len() > 1 << 20 {
        return Err("oversized adapter spec".into());
    }
    let tree_lock = crate::gateway::lifecycle::open_lock(&slot.join(format!("{key}.lock")), true)?;
    tree_lock.lock()?;
    let root = tmp.join("tree");
    fs::create_dir(&root)?;
    fs::rename(tmp.join("node_modules"), root.join("node_modules"))?;
    let mut hash = Sha256::new();
    hash_installed_files(&root, &root, &mut hash)?;
    fs::write(
        root.join(MARKER),
        format!("{digest}\nfiles-sha256:{}\n", digest_hex(hash)),
    )?;
    if !slot.join(&key).try_exists()? {
        fs::rename(root, slot.join(&key))?;
    }
    super::publish_private(&slot.join("adapter.json"), &data)?;
    Ok(())
}

#[test]
fn install_verified_tree_and_reject_tampering() -> super::Result<()> {
    let home = tempfile::tempdir()?;
    let name = "@agentclientprotocol/codex-acp";
    let pin = format!("{name}@2.8.0");
    let slot = home
        .path()
        .join("adapters/_agentclientprotocol_codex-acp@2.8.0");
    fs::create_dir_all(&slot)?;
    let tmp = tempfile::tempdir_in(&slot)?;
    let pkg = tmp.path().join("node_modules").join(name);
    fs::create_dir_all(&pkg)?;
    fs::write(pkg.join("main.js"), b"fixture")?;
    fs::write(pkg.join("package.json"),br#"{"name":"@agentclientprotocol/codex-acp","version":"2.8.0","bin":{"codex-acp":"./main.js"}}"#)?;
    fs::write(tmp.path().join("package-lock.json"),br#"{"packages":{"node_modules/@agentclientprotocol/codex-acp":{"version":"2.8.0","resolved":"https://registry.npmjs.org/codex-acp.tgz","integrity":"sha512-fixture"}}}"#)?;
    publish_tree(tmp.path(), &slot, name, "2.8.0", &pin)?;
    let (path, lease) = ensure_adapter(home.path(), &pin)?;
    drop(lease);
    assert_eq!(fs::read(&path)?, b"fixture");
    fs::write(path, b"changed")?;
    assert!(ensure_adapter(home.path(), &pin).is_err());
    Ok(())
}
