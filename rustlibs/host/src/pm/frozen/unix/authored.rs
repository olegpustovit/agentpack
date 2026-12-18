use super::{
    digest, directory_flags, input_flags, io_error, list_files, open_package_file, rejected, Error,
};
use crate::libraries::Handle;
use rustix::fs::{openat, Mode, CWD};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io,
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt},
        io::OwnedFd,
    },
    path::{Component, Path, PathBuf},
};

pub(super) const SKILLS: &str = ".agents/skills";
pub(super) const NAMED: [&str; 2] = [".agents/agents", ".agents/commands"];
pub(super) const RULES: &str = ".agents/rules";

pub(super) fn guidance_path(
    workspace: &Path,
    target: &str,
    selected: super::ModeSelection<'_>,
) -> Option<PathBuf> {
    let name = match target {
        "claude" => "CLAUDE.md",
        "codex" => "AGENTS.md",
        _ => return None,
    };
    (selected.allows_authored_path(Path::new(name))
        && std::env::var_os("AGENTPACK_DOT_AGENTS").as_deref() != Some("0".as_ref()))
    .then(|| workspace.join(".agents").join(name))
}

pub(super) fn link_guidance(source: Option<&Path>, bundle: &Path) -> Result<(), Error> {
    let Some(source) = source else { return Ok(()) };
    let target = bundle.join(source.file_name().unwrap());
    if source.ends_with("AGENTS.md") && super::exists(&target)? {
        return Ok(());
    }
    let input = match openat(CWD, source, input_flags(), Mode::empty()) {
        Ok(file) => File::from(file),
        Err(rustix::io::Errno::NOENT) => return Ok(()),
        Err(error) => return Err(io_error(source, error.into())),
    };
    link_file(source, input, &target, false)
}

pub(super) fn rule_output(relative: &Path) -> Option<PathBuf> {
    let extension = relative.extension()?.to_str()?;
    let relative = relative.to_str()?;
    extension.eq_ignore_ascii_case("mdc").then(|| {
        PathBuf::from(format!("rules/dot-agents--{}", relative.replace('/', "--")))
    })
}

pub(super) struct Tree {
    root: PathBuf,
    directory: OwnedFd,
    pub(super) files: Vec<PathBuf>,
    stamp: String,
}

pub(super) fn validate_input(tree: Option<&Tree>, pm: &mut Handle, root: &Path) -> Result<(), Error> {
    match tree {
        Some(tree) => tree.validate(pm),
        None if super::exists(root)? => Err(rejected("authored resources appeared during staging")),
        None => Ok(()),
    }
}

impl Tree {
    pub(super) fn read(pm: &mut Handle, root: PathBuf) -> Result<Option<Self>, Error> {
        let directory = match openat(CWD, &root, directory_flags(), Mode::empty()) {
            Ok(directory) => directory,
            Err(rustix::io::Errno::NOENT) => return Ok(None),
            Err(error) => return Err(io_error(&root, error.into())),
        };
        let stamp = digest(pm, root.as_os_str().as_encoded_bytes())?;
        let mut files = list_files(pm, &root)?;
        // Go walks the entries of each directory in name order.
        files.sort_unstable_by(|left, right| left.components().cmp(right.components()));
        Ok(Some(Self {
            root,
            directory,
            files,
            stamp,
        }))
    }

    pub(super) fn open(&self, relative: &Path) -> Result<File, Error> {
        open_package_file(&self.directory, relative)
            .map_err(|error| io_error(&self.root.join(relative), error))
    }

    pub(super) fn validate(&self, pm: &mut Handle) -> Result<(), Error> {
        if digest(pm, self.root.as_os_str().as_encoded_bytes())? != self.stamp {
            return Err(rejected("authored resources changed during staging"));
        }
        Ok(())
    }

    pub(super) fn write(
        &self,
        bundle: &Path,
        selected: super::ModeSelection<'_>,
        require_links: bool,
        ejected_files: &BTreeSet<PathBuf>,
    ) -> Result<(), Error> {
        if std::env::var_os("AGENTPACK_DOT_AGENTS").as_deref() == Some("0".as_ref()) {
            return Ok(());
        }
        let category = Path::new(self.root.file_name().unwrap());
        let staged = bundle.join(category);
        for relative in self
            .files
            .iter()
            .filter(|path| selected.allows_authored_path(&category.join(path)))
        {
            let output = if category == Path::new("rules") {
                let Some(path) = rule_output(relative) else {
                    continue;
                };
                bundle.join(path)
            } else {
                staged.join(relative)
            };
            let source = self.root.join(relative);
            if ejected_files.contains(&source) {
                continue;
            }
            link_file(&source, self.open(relative)?, &output, require_links)?;
        }
        Ok(())
    }
}

fn link_file(
    source: &Path,
    mut input: File,
    output: &Path,
    require_links: bool,
) -> Result<(), Error> {
    let info = input.metadata().map_err(|error| io_error(source, error))?;
    if !info.is_file() {
        return Err(rejected(format!(
            "nonregular authored file {}",
            source.display()
        )));
    }
    let parent = output.parent().unwrap();
    fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
    let scratch = tempfile::tempdir_in(parent).map_err(|error| io_error(parent, error))?;
    let file = scratch.path().join("resource");
    match fs::hard_link(source, &file) {
        Ok(()) => {
            let linked = file
                .symlink_metadata()
                .map_err(|error| io_error(&file, error))?;
            if !linked.is_file() || (linked.dev(), linked.ino()) != (info.dev(), info.ino()) {
                return Err(rejected(format!(
                    "authored file changed while linking {}",
                    source.display()
                )));
            }
        }
        Err(error) if require_links => return Err(io_error(source, error)),
        Err(_) => {
            let mut writer = OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(info.mode() & 0o777)
                .open(&file)
                .map_err(|error| io_error(&file, error))?;
            io::copy(&mut input, &mut writer).map_err(|error| io_error(&file, error))?;
        }
    }
    fs::rename(&file, output).map_err(|error| io_error(output, error))
}

pub(super) fn write_named(
    pm: &mut Handle,
    workspace: &Path,
    root: &Path,
    mode: super::ModeSelection<'_>,
    target: &str,
) -> Result<(), Error> {
    if std::env::var_os("AGENTPACK_DOT_AGENTS").as_deref() == Some("0".as_ref()) {
        return Ok(());
    }
    for relative in NAMED.into_iter().chain((target == "claude").then_some(RULES)) {
        let source_root = workspace.join(relative);
        let tree = Tree::read(pm, source_root.clone())?;
        if let Some(tree) = &tree {
            if target == "claude" {
                tree.write(root, mode, false, &BTreeSet::new())?;
            } else {
                let category = Path::new(source_root.file_name().unwrap());
                for source in &tree.files {
                    let path = category.join(source);
                    let Some(name) = path.file_name().and_then(|name| name.to_str()) else { continue };
                    if !mode.allows_authored_path(&path) || crate::launch::staging::rule::markdown_stem(name).is_none() {
                        continue;
                    }
                    let contents = super::read_artifact_file(&mut tree.open(source)?, &source_root.join(source))?;
                    let Some(plan) = super::plugin::named::plan(&path, &contents, ".agents", target, &mut BTreeSet::new(), &mut BTreeSet::new())? else { continue };
                    let output = root.join(plan.path);
                    let parent = output.parent().unwrap();
                    fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
                    super::write_rendered(&output, plan.rendered)?;
                }
            }
        }
        validate_input(tree.as_ref(), pm, &source_root)?;
    }
    Ok(())
}

#[derive(Default, PartialEq, Eq)]
struct Identity {
    digest: String,
    files: BTreeMap<PathBuf, (u64, u64)>,
}

impl Identity {
    fn read(pm: &mut Handle, workspace: &Path) -> Result<Self, Error> {
        super::check_dot_agents(workspace)?;
        let authored = workspace.join(".agents");
        let digest = super::provenance::dot_agents(&authored).map_err(|error| io_error(&authored, error))?;
        let mut files = BTreeMap::new();
        let Some(skills) = Tree::read(pm, workspace.join(SKILLS))? else {
            return Ok(Self { digest, files });
        };
        for relative in &skills.files {
            let source = skills.root.join(relative);
            files.insert(
                relative.clone(),
                regular_inode(&skills.open(relative)?, &source)?,
            );
        }
        skills.validate(pm)?;
        Ok(Self { digest, files })
    }
}

pub(super) struct FutureSkills {
    snapshot: tempfile::TempDir,
    before: Identity,
    after: Identity,
}

impl FutureSkills {
    pub(super) fn prepare(
        pm: &mut Handle,
        workspace: &Path,
        staging: &Path,
        edits: &BTreeMap<PathBuf, Option<PathBuf>>,
    ) -> Result<Option<Self>, Error> {
        if edits.is_empty() {
            return Ok(None);
        }
        let before = Identity::read(pm, workspace)?;
        let snapshot = tempfile::Builder::new()
            .prefix(".authored-")
            .tempdir_in(staging)
            .map_err(|error| io_error(staging, error))?;
        let current = workspace.join(".agents");
        let future = snapshot.path().join(".agents");
        fs::create_dir(&future).map_err(|error| io_error(&future, error))?;
        let entries = [
            "hooks",
            "mcp.json",
            "commands",
            "agents",
            "rules",
            "AGENTS.md",
            "CLAUDE.md",
        ]
        .map(std::ffi::OsString::from);
        crate::launch::copy_seed_using(pm, &current, &future, &entries)?;
        let from = workspace.join(SKILLS);
        let to = snapshot.path().join(SKILLS);
        let mut sources = before
            .files
            .iter()
            .map(|(relative, inode)| (relative.clone(), (from.join(relative), *inode)))
            .collect::<BTreeMap<_, _>>();
        for (path, source) in edits {
            let relative = authored_edit(path)?;
            if let Some(source) = source {
                if !source.is_absolute() {
                    return Err(rejected("authored skill candidate path must be absolute"));
                }
                let file = openat(CWD, source, input_flags(), Mode::empty())
                    .map(File::from)
                    .map_err(|error| io_error(source, error.into()))?;
                let inode = regular_inode(&file, source)?;
                sources.insert(relative.to_owned(), (source.clone(), inode));
            } else if sources.remove(relative).is_none() {
                return Err(rejected(format!(
                    "authored skill to remove does not exist: {}",
                    path.display()
                )));
            }
        }
        for (relative, (source, inode)) in sources {
            let target = to.join(relative);
            let parent = target.parent().unwrap();
            fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
            fs::hard_link(&source, &target).map_err(|error| io_error(&source, error))?;
            let linked = target
                .symlink_metadata()
                .map_err(|error| io_error(&target, error))?;
            if !linked.is_file() || (linked.dev(), linked.ino()) != inode {
                return Err(rejected(format!(
                    "authored skill changed while linking {}",
                    source.display()
                )));
            }
        }
        let after = Identity::read(pm, snapshot.path())?;
        let future = Self {
            snapshot,
            before,
            after,
        };
        future.verify_before(pm, workspace)?;
        Ok(Some(future))
    }

    pub(super) fn workspace(&self) -> &Path {
        self.snapshot.path()
    }

    pub(super) fn verify_before(&self, pm: &mut Handle, workspace: &Path) -> Result<(), Error> {
        if Identity::read(pm, workspace)? != self.before {
            return Err(rejected("authored skills changed before checkout apply"));
        }
        if Identity::read(pm, self.workspace())? != self.after {
            return Err(rejected(
                "authored skill candidate changed before checkout apply",
            ));
        }
        Ok(())
    }

    pub(super) fn verify_after(self, pm: &mut Handle, workspace: &Path) -> Result<(), Error> {
        if Identity::read(pm, workspace)? != self.after {
            return Err(rejected(
                "applied authored skills differ from the staged bytes or inodes",
            ));
        }
        let parent = self.workspace().parent().unwrap().to_owned();
        self.snapshot
            .close()
            .map_err(|error| io_error(&parent, error))?;
        super::publication::sync_directory(&parent)
    }
}

fn authored_edit(path: &Path) -> Result<&Path, Error> {
    let relative = path.strip_prefix(SKILLS).ok();
    let normal = path
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
        && path.components().collect::<PathBuf>().as_os_str() == path.as_os_str()
        && path.to_str().is_some();
    relative
        .filter(|relative| normal && relative.components().count() >= 2)
        .ok_or_else(|| {
            rejected(format!(
                "invalid authored skill edit path: {}",
                path.display()
            ))
        })
}

fn regular_inode(file: &File, path: &Path) -> Result<(u64, u64), Error> {
    let info = file.metadata().map_err(|error| io_error(path, error))?;
    if !info.is_file() {
        return Err(rejected(format!(
            "nonregular authored skill file {}",
            path.display()
        )));
    }
    Ok((info.dev(), info.ino()))
}
