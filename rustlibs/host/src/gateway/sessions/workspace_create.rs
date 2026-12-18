use super::*;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io;
use std::path::{Component, PathBuf};
use worktrees::git;

const SLOW: Duration = Duration::from_secs(120);

pub(super) struct NewWorktree {
    project: PathBuf,
    relative: PathBuf,
    project_id: String,
    name: String,
    carry: bool,
    trusted_root: String,
    definition_root: String,
}

pub(super) fn plan(
    g: &mut Gateway,
    main: &str,
    name: &str,
    carry: bool,
) -> Result<NewWorktree, Failure> {
    let (project, relative) =
        project_location(main).map_err(|_| (422, "folder is outside its repository"))?;
    check_source(&project, carry).map_err(|message| (422, message))?;
    let project_id =
        presence::folder_id(&project).map_err(|_| (422, "the main folder no longer exists"))?;
    Ok(NewWorktree {
        project_id,
        project,
        relative,
        name: name.to_owned(),
        carry,
        trusted_root: worktrees::workspace_folder(g.db, g.archive.home),
        definition_root: worktrees::definition_root_for(g.db, main),
    })
}

fn project_location(main: &str) -> Result<(PathBuf, PathBuf), String> {
    let project = git::line(Path::new(main), &["rev-parse", "--show-toplevel"])?;
    let project = projects::checkout::canonical(Path::new(&project)).map_err(|e| e.to_string())?;
    let real = projects::checkout::canonical(Path::new(main)).map_err(|e| e.to_string())?;
    let relative = real
        .strip_prefix(&project)
        .map_err(|e| e.to_string())?
        .to_owned();
    Ok((project, relative))
}

fn check_source(project: &Path, carry: bool) -> Result<String, &'static str> {
    let head = git::line(project, &["rev-parse", "HEAD"])
        .map_err(|_| "the repository has no commits yet")?;
    if carry
        && !git::line(project, &["ls-files", "--unmerged"])
            .map_err(|_| "could not inspect conflicts in the main folder")?
            .is_empty()
    {
        return Err(
            "resolve conflicts in the main folder before carrying changes to the new worktree",
        );
    }
    Ok(head)
}

impl NewWorktree {
    pub(super) fn create(self) -> Result<Selection, String> {
        if presence::folder_id(&self.project).as_deref().ok() != Some(self.project_id.as_str()) {
            return Err("the main folder changed during workspace preparation".into());
        }
        let head = check_source(&self.project, self.carry)?;
        let project = self.project.to_str().ok_or("invalid project path")?;
        let sum = Sha256::digest(project.as_bytes());
        let hash: String = sum[..8].iter().map(|byte| format!("{byte:02x}")).collect();
        let worktrees = Path::new(&self.trusted_root).join("worktrees");
        private_dir(&worktrees)?;
        let root = worktrees.join(hash);
        private_dir(&root)?;
        let (path, branch) = free_branch(&self.project, &root, &self.name)?;
        git::run(
            &self.project,
            SLOW,
            &["worktree", "add", "-b", &branch, &path, &head],
        )?;
        let checkout = Created {
            project: self.project,
            path,
            branch,
        };
        let directory = Path::new(&checkout.path);
        if self.carry {
            let stash = git::line(&checkout.project, &["stash", "create"])?;
            if !stash.is_empty() {
                git::line(directory, &["stash", "apply", &stash])?;
            }
        }
        copy_includes(&checkout.project, directory)?;
        if directory.join(".gitmodules").is_file() {
            git::run(directory, SLOW, &["submodule", "update", "--init"])?;
        }
        let directory = paths::clean(&directory.join(self.relative).to_string_lossy());
        let mut workspace = resolve(&self.trusted_root, &directory)?;
        workspace.definition_root = self.definition_root;
        Ok(Selection {
            directory,
            workspace,
            trusted_root: self.trusted_root,
            created: Some(checkout),
        })
    }
}

fn slug(name: &str) -> Result<String, String> {
    let words = name
        .to_lowercase()
        .split_whitespace()
        .take(6)
        .collect::<Vec<_>>()
        .join("-");
    let invalid = regex_lite::Regex::new("[^a-z0-9]+").expect("valid worktree slug pattern");
    let sanitized = invalid.replace_all(&words, "-");
    let name = sanitized.trim_matches('-');
    let short = name[..name.len().min(40)].trim_end_matches('-');
    if short.is_empty() {
        return random_hex(3)
            .map(|value| format!("session-{value}"))
            .map_err(|(_, message)| message.into());
    }
    Ok(short.into())
}

fn free_branch(project: &Path, root: &Path, name: &str) -> Result<(String, String), String> {
    let slug = slug(name)?;
    for n in 1..=50 {
        let name = if n == 1 {
            slug.clone()
        } else {
            format!("{slug}-{n}")
        };
        let branch = format!("ap/{name}");
        let path = root.join(name);
        match path.symlink_metadata() {
            Ok(_) => continue,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
        }
        if git::line(
            project,
            &[
                "show-ref",
                "--verify",
                "--quiet",
                &format!("refs/heads/{branch}"),
            ],
        )
        .is_err()
        {
            return Ok((path.to_string_lossy().into_owned(), branch));
        }
    }
    Err("no free branch name for this worktree".into())
}

fn private_dir(path: &Path) -> Result<(), String> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path).map_err(|e| e.to_string())?;
    if !path.symlink_metadata().map_err(|e| e.to_string())?.is_dir() {
        return Err("the worktree workspace is not a directory".into());
    }
    Ok(())
}

pub(super) struct Created {
    project: PathBuf,
    path: String,
    branch: String,
}

impl Drop for Created {
    fn drop(&mut self) {
        if !self.branch.is_empty()
            && git::line(
                &self.project,
                &["worktree", "remove", "--force", &self.path],
            )
            .is_ok()
        {
            let _ = git::line(&self.project, &["branch", "-D", &self.branch]);
        }
    }
}

impl Created {
    pub(super) fn retain(mut self) {
        self.branch.clear();
    }
}

fn copy_includes(source: &Path, destination: &Path) -> Result<(), String> {
    let mut matcher = ignore::gitignore::GitignoreBuilder::new(source);
    for pattern in [
        ".env",
        ".env.*",
        "**/*.local.json",
        ".claude/settings.local.json",
    ] {
        matcher.add_line(None, pattern).map_err(|e| e.to_string())?;
    }
    let includes = source.join(".worktreeinclude");
    if let Ok(mut input) = open_regular(&includes) {
        let mut patterns = String::new();
        use std::io::Read;
        input
            .read_to_string(&mut patterns)
            .map_err(|e| e.to_string())?;
        for pattern in patterns.lines() {
            matcher.add_line(None, pattern).map_err(|e| e.to_string())?;
        }
    }
    let matcher = matcher.build().map_err(|e| e.to_string())?;
    let listing = git::run(
        source,
        git::TIMEOUT,
        &[
            "ls-files",
            "-z",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
        ],
    )?;
    for entry in listing
        .split_terminator('\0')
        .filter(|entry| !entry.is_empty())
    {
        let relative = Path::new(entry.trim_end_matches('/'));
        let directory = entry.ends_with('/');
        if matcher.matched(relative, directory).is_ignore() {
            if !relative
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
            {
                return Err("invalid worktree include path".into());
            }
            copy_include(&source.join(relative), destination, relative).map_err(|error| {
                format!("copy worktree include {}: {error}", relative.display())
            })?;
        }
    }
    Ok(())
}

fn copy_include(source: &Path, destination: &Path, relative: &Path) -> Result<(), String> {
    let walker = ignore::WalkBuilder::new(source)
        .standard_filters(false)
        .build();
    for entry in walker {
        let entry = entry.map_err(|e| e.to_string())?;
        let from = entry.path();
        let inside = from.strip_prefix(source).map_err(|e| e.to_string())?;
        let rel = if inside.as_os_str().is_empty() {
            relative.to_owned()
        } else {
            relative.join(inside)
        };
        let to = destination.join(&rel);
        let meta = from.symlink_metadata().map_err(|e| e.to_string())?;
        if meta.is_dir() {
            create_inside(destination, &rel)?;
        } else if meta.is_symlink() {
            let link = from.read_link().map_err(|e| e.to_string())?;
            if !safe_link(inside, &link) {
                continue;
            }
            create_inside(destination, rel.parent().unwrap_or(Path::new("")))?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(&link, &to).map_err(|e| e.to_string())?;
            #[cfg(windows)]
            if from.is_dir() {
                std::os::windows::fs::symlink_dir(&link, &to).map_err(|e| e.to_string())?;
            } else {
                std::os::windows::fs::symlink_file(&link, &to).map_err(|e| e.to_string())?;
            }
        } else if meta.is_file() {
            let mut original = open_regular(from).map_err(|e| e.to_string())?;
            create_inside(destination, rel.parent().unwrap_or(Path::new("")))?;
            let mut options = OpenOptions::new();
            options.create_new(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
                options.mode(meta.permissions().mode() & 0o777);
            }
            let mut file = options.open(&to).map_err(|e| e.to_string())?;
            io::copy(&mut original, &mut file).map_err(|e| e.to_string())?;
            #[cfg(windows)]
            file.set_permissions(meta.permissions())
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn safe_link(path: &Path, link: &Path) -> bool {
    if link.as_os_str().is_empty() {
        return false;
    }
    let mut depth = path
        .parent()
        .map_or(0, |parent| parent.components().count());
    for part in link.components() {
        match part {
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::ParentDir if depth > 0 => depth -= 1,
            _ => return false,
        }
    }
    true
}

fn create_inside(root: &Path, relative: &Path) -> Result<(), String> {
    let mut path = root.to_path_buf();
    for part in relative.components() {
        if !matches!(part, Component::Normal(_)) {
            return Err("invalid worktree include destination".into());
        }
        path.push(part);
        private_dir(&path)?;
    }
    Ok(())
}

fn open_regular(path: &Path) -> io::Result<fs::File> {
    let mut open = OpenOptions::new();
    open.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut open, libc::O_NOFOLLOW | libc::O_NONBLOCK);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::custom_flags(
        &mut open,
        windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT,
    );
    let file = open.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("not a regular worktree include file"));
    }
    Ok(file)
}
