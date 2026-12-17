use super::{fs, io, io_detail, no_args, Failure, Invocation, Path, PathBuf, Sha256};
use sha2::Digest;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::SystemTime,
};

struct Skill {
    root: PathBuf,
    files: BTreeMap<PathBuf, [u8; 32]>,
    mtime: Option<SystemTime>,
}

pub(super) fn run(inv: &Invocation, args: &[&str], workspace: &Path) -> Result<(), Failure> {
    no_args(args, 1)?;
    let dry = inv.flag("dry-run") == "true";
    let quiet = inv.global("quiet") == "true";
    let dirs = [
        workspace.join(".agents/skills"),
        workspace.join(".claude/skills"),
    ];
    let [agents, claude] = dirs.each_ref().map(|dir| skills(dir));
    let (agents, claude) = (agents?, claude?);
    let names = agents.keys().chain(claude.keys()).collect::<BTreeSet<_>>();
    let mut copied = [Vec::new(), Vec::new()];
    let mut updated = Vec::new();
    let mut matched = 0;
    for name in names {
        let source = match (agents.get(name), claude.get(name)) {
            (Some(skill), None) => {
                copied[0].push(name);
                (0, skill)
            }
            (None, Some(skill)) => {
                copied[1].push(name);
                (1, skill)
            }
            (Some(agents), Some(claude)) if agents.files == claude.files => {
                matched += 1;
                continue;
            }
            (Some(agents), Some(claude)) => {
                let (side, skill) = if claude.mtime > agents.mtime {
                    (1, claude)
                } else {
                    (0, agents)
                };
                updated.push((name, side));
                (side, skill)
            }
            _ => unreachable!(),
        };
        if !dry {
            copy_skill(&source.1.root, &dirs[1 - source.0].join(name))?;
        }
    }
    if quiet {
        return Ok(());
    }
    let direction = [
        ".agents/skills -> .claude/skills",
        ".claude/skills -> .agents/skills",
    ];
    for (side, names) in copied.iter().enumerate() {
        let verb = if dry { "Would copy" } else { "Copied" };
        for name in names {
            println!("{verb} {name}: {}", direction[side]);
        }
    }
    for (name, side) in &updated {
        let verb = if dry { "Would reconcile" } else { "Reconciled" };
        let winner = ["agents", "claude"][*side];
        println!("{verb} {name} (newer: {winner}): {}", direction[*side]);
    }
    let total = copied[0].len() + copied[1].len() + updated.len();
    if total == 0 {
        println!(".claude/skills and .agents/skills already match ({matched} skill(s)).");
    } else {
        println!("Reconciled {total} skill(s); {matched} already matched.");
    }
    Ok(())
}

fn skills(root: &Path) -> Result<BTreeMap<String, Skill>, String> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(error) => return Err(format!("read {}: {}", root.display(), io_detail(&error))),
    };
    let mut skills = BTreeMap::new();
    for entry in entries {
        let entry = entry.map_err(|error| io_detail(&error))?;
        let path = entry.path();
        if !entry.file_type().is_ok_and(|info| info.is_dir()) || !path.join("SKILL.md").is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let mut files = BTreeMap::new();
        let mut mtime = None;
        for child in walk(&path) {
            let child = child.map_err(|error| format!("walk {}: {error}", path.display()))?;
            let meta = child
                .path()
                .symlink_metadata()
                .map_err(|error| io_detail(&error))?;
            if meta.is_dir() {
                continue;
            }
            let mut hash = Sha256::new();
            if meta.is_symlink() {
                hash.update(b"link:");
                hash.update(
                    fs::read_link(child.path())
                        .map_err(|error| io_detail(&error))?
                        .as_os_str()
                        .as_encoded_bytes(),
                );
            } else if meta.is_file() {
                use std::io::Read;
                let mut file = fs::File::open(child.path()).map_err(|error| io_detail(&error))?;
                let mut buffer = [0; 8192];
                loop {
                    let n = file.read(&mut buffer).map_err(|error| io_detail(&error))?;
                    if n == 0 {
                        break;
                    }
                    hash.update(&buffer[..n]);
                }
            } else {
                return Err(format!("unsupported skill file {}", child.path().display()));
            }
            mtime = mtime.max(meta.modified().ok());
            files.insert(
                child.path().strip_prefix(&path).unwrap().to_owned(),
                hash.finalize().into(),
            );
        }
        skills.insert(
            name,
            Skill {
                root: path,
                files,
                mtime,
            },
        );
    }
    Ok(skills)
}

fn walk(root: &Path) -> ignore::Walk {
    ignore::WalkBuilder::new(root)
        .standard_filters(false)
        .build()
}

fn copy_skill(source: &Path, destination: &Path) -> Result<(), String> {
    let dir = destination.parent().unwrap();
    fs::create_dir_all(dir).map_err(|error| io_detail(&error))?;
    let temp = tempfile::Builder::new()
        .prefix(".agentpack-skill-")
        .tempdir_in(dir)
        .map_err(|error| io_detail(&error))?;
    let ready = temp.path().join("skill");
    for entry in walk(source) {
        let entry = entry.map_err(|error| format!("walk {}: {error}", source.display()))?;
        let out = ready.join(entry.path().strip_prefix(source).unwrap());
        let meta = entry
            .path()
            .symlink_metadata()
            .map_err(|error| io_detail(&error))?;
        if meta.is_dir() {
            fs::create_dir_all(&out).map_err(|error| io_detail(&error))?;
        } else if meta.is_symlink() {
            let target = fs::read_link(entry.path()).map_err(|error| io_detail(&error))?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(target, out).map_err(|error| io_detail(&error))?;
            #[cfg(windows)]
            if entry.path().is_dir() {
                std::os::windows::fs::symlink_dir(target, out)
                    .map_err(|error| io_detail(&error))?;
            } else {
                std::os::windows::fs::symlink_file(target, out)
                    .map_err(|error| io_detail(&error))?;
            }
        } else if meta.is_file() {
            fs::copy(entry.path(), &out).map_err(|error| io_detail(&error))?;
        } else {
            return Err(format!("unsupported skill file {}", entry.path().display()));
        }
    }
    let backup = temp.path().join("previous");
    let existed = match destination.symlink_metadata() {
        Ok(_) => {
            fs::rename(destination, &backup).map_err(|error| io_detail(&error))?;
            true
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(io_detail(&error)),
    };
    if let Err(error) = fs::rename(&ready, destination) {
        if existed {
            if let Err(restore) = fs::rename(&backup, destination) {
                let keep = temp.keep();
                return Err(format!(
                    "replace {}: {}; restore from {}: {}",
                    destination.display(),
                    io_detail(&error),
                    keep.join("previous").display(),
                    io_detail(&restore)
                ));
            }
        }
        return Err(format!(
            "replace {}: {}",
            destination.display(),
            io_detail(&error)
        ));
    }
    Ok(())
}
