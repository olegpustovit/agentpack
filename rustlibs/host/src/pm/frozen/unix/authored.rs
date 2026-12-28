use super::{
    digest, fsops, io_error, list_files, open_package_file, rejected, Error,
    Selection,
};
use crate::libraries::Handle;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

const COMPONENTS: [&str; 7] = [
    "agents", "claude", "codex", "commands", "hooks", "rules", "skills",
];

pub(super) fn component(name: &std::ffi::OsStr) -> bool {
    COMPONENTS.iter().any(|component| name == *component)
}

const MCP: &str = "mcp.json";
pub(super) const DOCUMENTS: [&str; 3] = [MCP, "CLAUDE.md", "AGENTS.md"];

pub(super) fn mcp(workspace: &Path) -> Result<Option<serde_json::Value>, Error> {
    Ok(super::document(&workspace.join(".agents").join(MCP))?.and_then(|bytes| decode_mcp(&bytes)))
}

fn decode_mcp(bytes: &[u8]) -> Option<serde_json::Value> {
    crate::cli::definition::document::parse_jsonc(bytes)
}

pub(super) struct Authored {
    trees: Vec<(&'static str, Tree)>,
    documents: BTreeMap<&'static str, Vec<u8>>,
}

impl Authored {
    pub(super) fn read(pm: &mut Handle, workspace: &Path) -> Result<Self, Error> {
        super::check_dot_agents(workspace)?;
        let mut trees = Vec::new();
        for component in COMPONENTS {
            if let Some(tree) = Tree::read(pm, workspace.join(".agents").join(component))? {
                trees.push((component, tree));
            }
        }
        let mut documents = BTreeMap::new();
        for name in DOCUMENTS {
            if let Some(bytes) = super::document(&workspace.join(".agents").join(name))? {
                documents.insert(name, bytes);
            }
        }
        Ok(Self { trees, documents })
    }

    pub(super) fn files<'a>(
        &'a self,
        workspace: &'a Path,
        components: Option<&'a [&'static str]>,
    ) -> impl Iterator<Item = (PathBuf, Result<File, Error>)> + 'a {
        let documents = self
            .documents
            .keys()
            .filter(move |name| components.is_none() && **name != MCP)
            .map(|name| {
                let source = workspace.join(".agents").join(name);
                let input = fsops::open(&source)
                    .map_err(|error| io_error(&source, error.into()));
                (PathBuf::from(name), input)
            });
        let trees = components.unwrap_or(&COMPONENTS).iter().filter_map(|component| {
            self.trees.iter().find(|(name, _)| name == component)
        });
        documents.chain(trees.flat_map(|(component, tree)| {
            tree.files
                .iter()
                .map(|relative| (Path::new(component).join(relative), tree.open(relative)))
        }))
    }

    pub(super) fn mcp(&self) -> Option<serde_json::Value> {
        decode_mcp(self.documents.get(MCP)?)
    }

    pub(super) fn validate(&self, pm: &mut Handle, workspace: &Path) -> Result<(), Error> {
        super::check_dot_agents(workspace)?;
        for name in DOCUMENTS {
            if super::document(&workspace.join(".agents").join(name))?.as_ref()
                != self.documents.get(name)
            {
                return Err(rejected("authored configuration changed during staging"));
            }
        }
        for component in COMPONENTS {
            match self.trees.iter().find(|(name, _)| *name == component) {
                Some((_, tree)) => tree.validate(pm)?,
                None if super::exists(&workspace.join(".agents").join(component))? => {
                    return Err(rejected("authored artifacts appeared during staging"));
                }
                None => {}
            }
        }
        Ok(())
    }

    pub(super) fn agents_md(&self) -> Option<&[u8]> {
        self.documents.get("AGENTS.md").map(Vec::as_slice)
    }

    pub(super) fn add_guidance(
        &self,
        guidance: &mut super::plugin::rules::Guidance,
        selection: &Selection,
        ejected: &BTreeSet<PathBuf>,
    ) -> Result<(), Error> {
        use crate::launch::staging::rule::{markdown_stem, Rule};
        let Some((_, tree)) = self
            .trees
            .iter()
            .find(|(component, _)| *component == "rules")
        else {
            return Ok(());
        };
        for path in &tree.files {
            let Some(stem) = path
                .file_name()
                .and_then(|name| markdown_stem(name.to_str()?))
            else {
                continue;
            };
            let relative = Path::new("rules").join(path);
            if selection.authored(relative.to_str().unwrap())
                && !ejected.contains(&tree.root.join(path))
            {
                let bytes =
                    super::read_artifact_file(&mut tree.open(path)?, &tree.root.join(path))?;
                let text = std::str::from_utf8(&bytes)
                    .map_err(|_| rejected("authored rule is not UTF-8"))?;
                guidance.add(&Rule::parse(text, stem));
            }
        }
        Ok(())
    }

    pub(super) fn codex_input(
        &self,
        filename: &str,
        selection: &Selection,
        ejected_files: &BTreeSet<PathBuf>,
    ) -> Result<Option<Vec<u8>>, Error> {
        let relative = format!("codex/{filename}");
        let filename = Path::new(filename);
        let Some((_, tree)) = self.trees.iter().find(|(component, _)| *component == "codex") else {
            return Ok(None);
        };
        let source = tree.root.join(filename);
        if std::env::var_os("AGENTPACK_DOT_AGENTS").as_deref() == Some("0".as_ref())
            || !selection.authored(&relative)
            || ejected_files.contains(&source)
            || !tree.files.iter().any(|path| path == filename)
        {
            return Ok(None);
        }
        super::read_artifact_file(&mut tree.open(filename)?, &source).map(Some)
    }

    pub(super) fn write(
        &self,
        workspace: &Path,
        target: &str,
        bundle: &Path,
        require_links: bool,
        selection: &Selection,
        ejected_files: &BTreeSet<PathBuf>,
    ) -> Result<(), Error> {
        let enabled = std::env::var_os("AGENTPACK_DOT_AGENTS").as_deref() != Some("0".as_ref());
        if let Some((_, tree)) = self
            .trees
            .iter()
            .find(|(component, _)| *component == "rules")
        {
            for relative in &tree.files {
                let Some(extension) = relative.extension() else {
                    continue;
                };
                if !extension.eq_ignore_ascii_case("md") && !extension.eq_ignore_ascii_case("mdc") {
                    continue;
                }
                let source = tree.root.join(relative);
                let name = relative
                    .to_str()
                    .ok_or_else(|| rejected("invalid authored rule path"))?;
                if ejected_files.contains(&source) || !selection.authored(&format!("rules/{name}"))
                {
                    continue;
                }
                if enabled && target == "claude" && extension.eq_ignore_ascii_case("mdc") {
                    let output = bundle
                        .join("rules")
                        .join(format!("dot-agents--{}", name.replace('/', "--")));
                    link(&source, tree.open(relative)?, &output, require_links)?;
                }
            }
        }
        if !enabled {
            return Ok(());
        }
        if target == super::MANAGED {
            for (component, tree) in &self.trees {
                if !matches!(*component, "agents" | "commands" | "rules" | "skills") {
                    continue;
                }
                for relative in &tree.files {
                    let path = Path::new(component).join(relative);
                    if selection.authored(path.to_str().unwrap()) {
                        let source = tree.root.join(relative);
                        let output = bundle.join(path);
                        let parent = output.parent().unwrap();
                        fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
                        let scratch = tempfile::tempdir_in(parent).map_err(|error| io_error(parent, error))?;
                        let staged = scratch.path().join("artifact");
                        copy(&source, &mut tree.open(relative)?, &staged)?;
                        fsops::rename_replace(&staged, &output).map_err(|error| io_error(&output, error))?;
                    }
                }
            }
            return Ok(());
        }
        if let Some((_, tree)) = self
            .trees
            .iter()
            .find(|(component, _)| *component == target)
        {
            for relative in &tree.files {
                let selected = Path::new(target).join(relative);
                if ejected_files.contains(&tree.root.join(relative))
                    || !selection.authored(selected.to_str().unwrap())
                {
                    continue;
                }
                let resource = relative
                    .iter()
                    .next()
                    .and_then(|part| part.to_str())
                    .unwrap_or_default();
                if target == "codex"
                    && (relative == Path::new("config.toml") || relative == Path::new("hooks.json"))
                {
                    continue;
                }
                if !matches!(resource, "skills" | "agents" | "commands" | "rules" | "themes")
                    && !(target == "claude" && (resource == "output-styles" || relative == Path::new("settings.json")))
                {
                    return Err(super::unsupported(
                        "authored native configuration outside resource trees",
                    ));
                }
                let source = tree.root.join(relative);
                link(
                    &source,
                    tree.open(relative)?,
                    &bundle.join(relative),
                    require_links,
                )?;
            }
        }
        for (component, tree) in &self.trees {
            if matches!(*component, "claude" | "codex" | "hooks" | "rules") {
                continue;
            }
            if target == "claude" {
                tree.link(&bundle.join(component), require_links, |relative| {
                    !ejected_files.contains(&tree.root.join(relative))
                        && selection.authored(Path::new(component).join(relative).to_str().unwrap())
                })?;
            } else if target == "codex" && *component != "skills" {
                for relative in &tree.files {
                    if !super::plugin::named_artifact(
                        relative.file_name().unwrap().to_str().unwrap(),
                    ) {
                        continue;
                    }
                    let path = Path::new(component).join(relative);
                    if ejected_files.contains(&tree.root.join(relative))
                        || !selection.authored(path.to_str().unwrap())
                    {
                        continue;
                    }
                    let source = tree.root.join(relative);
                    let mut bytes = Vec::new();
                    tree.open(relative)?
                        .take(super::MAX_WIRE as u64 + 1)
                        .read_to_end(&mut bytes)
                        .map_err(|error| io_error(&source, error))?;
                    if bytes.len() > super::MAX_WIRE {
                        return Err(rejected("authored artifact exceeds staging limit"));
                    }
                    for output in super::plugin::named::render(
                        target, &path, &bytes, false, false, None, None,
                    )?
                    .files
                    {
                        let destination = bundle.join(&output.path);
                        if super::exists(&destination)? {
                            fs::remove_file(&destination)
                                .map_err(|error| io_error(&destination, error))?;
                        }
                        super::plugin::named::write(bundle, output)?;
                    }
                }
            }
        }
        let name = match target {
            "claude" => "CLAUDE.md",
            "codex" => "AGENTS.md",
            _ => return Ok(()),
        };
        if self.documents.contains_key(name) && selection.authored(name) {
            let source = workspace.join(".agents").join(name);
            if ejected_files.contains(&source)
                || target == "codex" && super::exists(&bundle.join(name))?
            {
                return Ok(());
            }
            let input = fsops::open(&source)
                .map_err(|error| io_error(&source, error.into()))?;
            link(&source, input, &bundle.join(name), require_links)?;
        }
        Ok(())
    }
}

struct Tree {
    root: PathBuf,
    directory: File,
    files: Vec<PathBuf>,
    stamp: String,
}

impl Tree {
    fn read(pm: &mut Handle, root: PathBuf) -> Result<Option<Self>, Error> {
        let directory = match fsops::directory(&root) {
            Ok(directory) => directory,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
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

    fn open(&self, relative: &Path) -> Result<File, Error> {
        open_package_file(&self.directory, relative)
            .map_err(|error| io_error(&self.root.join(relative), error))
    }

    fn validate(&self, pm: &mut Handle) -> Result<(), Error> {
        if digest(pm, self.root.as_os_str().as_encoded_bytes())? != self.stamp {
            return Err(rejected("authored artifacts changed during staging"));
        }
        Ok(())
    }

    fn link(
        &self,
        staged: &Path,
        require_links: bool,
        selected: impl Fn(&Path) -> bool,
    ) -> Result<(), Error> {
        for relative in self.files.iter().filter(|path| selected(path)) {
            let source = self.root.join(relative);
            link(
                &source,
                self.open(relative)?,
                &staged.join(relative),
                require_links,
            )?;
        }
        Ok(())
    }
}

fn link(source: &Path, mut input: File, output: &Path, require_links: bool) -> Result<(), Error> {
    let info = input.metadata().map_err(|error| io_error(source, error))?;
    if !info.is_file() {
        return Err(rejected(format!(
            "nonregular authored artifact file {}",
            source.display()
        )));
    }
    let parent = output.parent().unwrap();
    fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
    let scratch = tempfile::tempdir_in(parent).map_err(|error| io_error(parent, error))?;
    let file = scratch.path().join("skill");
    match fs::hard_link(source, &file) {
        Ok(()) => {
            let linked = fsops::open(&file).map_err(|error| io_error(&file, error))?;
            if regular_inode(&linked, &file)? != regular_inode(&input, source)? {
                return Err(rejected(format!(
                    "authored artifact changed while linking {}",
                    source.display()
                )));
            }
        }
        Err(error) if require_links => return Err(io_error(source, error)),
        Err(_) => copy(source, &mut input, &file)?,
    }
    fsops::rename_replace(&file, output).map_err(|error| io_error(output, error))?;
    Ok(())
}

fn copy(source: &Path, input: &mut File, output: &Path) -> Result<(), Error> {
    let info = input.metadata().map_err(|error| io_error(source, error))?;
    let mut writer = fsops::create_file(output, fsops::permissions(&info) & 0o777, true)
        .map_err(|error| io_error(output, error))?;
    io::copy(input, &mut writer).map_err(|error| io_error(output, error))?;
    #[cfg(windows)]
    crate::platform::staging::set_executable(output, fsops::executable(source, &info)
        .map_err(|error| io_error(source, error))?).map_err(|error| io_error(output, error))?;
    Ok(())
}

#[derive(Default, PartialEq, Eq)]
struct Identity {
    digests: BTreeMap<&'static str, String>,
    files: BTreeMap<PathBuf, (u64, u64)>,
}

impl Identity {
    fn read(pm: &mut Handle, workspace: &Path) -> Result<Self, Error> {
        let authored = Authored::read(pm, workspace)?;
        let mut identity = Self::default();
        for (path, file) in authored.files(workspace, None) {
            let source = workspace.join(".agents").join(&path);
            identity.files.insert(path, regular_inode(&file?, &source)?);
        }
        for (&name, bytes) in &authored.documents {
            use sha2::{Digest, Sha256};
            let path = workspace.join(".agents").join(name);
            let file = fsops::open(&path)
                .map_err(|error| io_error(&path, error.into()))?;
            identity
                .files
                .insert(name.into(), regular_inode(&file, &path)?);
            identity
                .digests
                .insert(name, super::provenance::hex(&Sha256::digest(bytes)));
        }
        authored.validate(pm, workspace)?;
        for (component, tree) in authored.trees {
            if !tree.files.is_empty() {
                identity.digests.insert(component, tree.stamp);
            }
        }
        Ok(identity)
    }
}

pub(super) struct FutureAuthored {
    snapshot: tempfile::TempDir,
    before: Identity,
    after: Identity,
}

impl FutureAuthored {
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
        let from = workspace.join(".agents");
        let to = snapshot.path().join(".agents");
        let mut sources = before
            .files
            .iter()
            .map(|(relative, inode)| (relative.clone(), (from.join(relative), *inode)))
            .collect::<BTreeMap<_, _>>();
        for (path, source) in edits {
            let relative = authored_edit(path)?;
            if let Some(source) = source {
                if !source.is_absolute() {
                    return Err(rejected(
                        "authored artifact candidate path must be absolute",
                    ));
                }
                let file = fsops::open(source)
                    .map_err(|error| io_error(source, error.into()))?;
                let inode = regular_inode(&file, source)?;
                sources.insert(relative.to_owned(), (source.clone(), inode));
            } else if sources.remove(relative).is_none() {
                return Err(rejected(format!(
                    "authored artifact to remove does not exist: {}",
                    path.display()
                )));
            }
        }
        for (relative, (source, inode)) in sources {
            let target = to.join(relative);
            let parent = target.parent().unwrap();
            fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
            fs::hard_link(&source, &target).map_err(|error| io_error(&source, error))?;
            let linked = fsops::open(&target).map_err(|error| io_error(&target, error))?;
            if regular_inode(&linked, &target)? != inode {
                return Err(rejected(format!(
                    "authored artifact changed while linking {}",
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
            return Err(rejected("authored artifacts changed before checkout apply"));
        }
        if Identity::read(pm, self.workspace())? != self.after {
            return Err(rejected(
                "authored artifact candidate changed before checkout apply",
            ));
        }
        Ok(())
    }

    pub(super) fn verify_after(self, pm: &mut Handle, workspace: &Path) -> Result<(), Error> {
        if Identity::read(pm, workspace)? != self.after {
            return Err(rejected(
                "applied authored artifacts differ from the staged bytes or inodes",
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
    let relative = path.strip_prefix(".agents").ok();
    let normal = path
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
        && path.components().collect::<PathBuf>().as_os_str() == path.as_os_str()
        && path.to_str().is_some();
    relative
        .filter(|relative| {
            normal
                && relative.iter().next().is_some_and(component)
                && relative.components().count()
                    >= if relative.starts_with("skills") { 3 } else { 2 }
        })
        .ok_or_else(|| {
            rejected(format!(
                "invalid authored artifact edit path: {}",
                path.display()
            ))
        })
}

fn regular_inode(file: &File, path: &Path) -> Result<(u64, u64), Error> {
    let info = file.metadata().map_err(|error| io_error(path, error))?;
    if !info.is_file() {
        return Err(rejected(format!(
            "nonregular authored artifact file {}",
            path.display()
        )));
    }
    fsops::identity(file).map_err(|error| io_error(path, error))
}
