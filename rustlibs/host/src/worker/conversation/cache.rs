use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

const PACKAGE: &str = "@agentclientprotocol/claude-agent-acp";
const TREE_PREFIX: &str = "sha256-npm-tree-v1:";
const MARKER: &str = ".agentpack-tree-complete";

#[derive(Deserialize)]
struct AdapterSpec {
    server: String,
    package: String,
    version: String,
    registry: String,
    bin: String,
    tree_digest: String,
    tree: Vec<Package>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Package {
    path: String,
    version: String,
    integrity: String,
}

pub(crate) fn verified_adapter(home: &Path, pin: &str) -> Result<(PathBuf, File), String> {
    let (name, version) = pin.rsplit_once('@').ok_or("invalid Claude adapter pin")?;
    if !matches!(name, PACKAGE | "@agentclientprotocol/codex-acp")
        || semver::Version::parse(version).is_err()
    {
        return Err("invalid Claude adapter pin".into());
    }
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
    spec.tree.sort_by(|left, right| left.path.cmp(&right.path));
    let mut tree_hash = Sha256::new();
    for package in spec.tree {
        tree_hash.update(format!(
            "{}\0{}\0{}\n",
            package.path, package.version, package.integrity
        ));
    }
    let key = digest_hex(tree_hash);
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
