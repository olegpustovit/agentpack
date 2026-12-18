use super::*;
use std::io;
use std::path::PathBuf;
use worktrees::{files, git};

const SLOW: Duration = Duration::from_secs(120);

pub(in crate::gateway::sessions::start) struct NewWorktree {
    project: PathBuf,
    relative: PathBuf,
    project_id: String,
    name: String,
    carry: bool,
    base: String,
    trusted_root: String,
    definition_root: String,
}

pub(in crate::gateway::sessions::start) fn plan(
    db: &mut Handle,
    home: &Path,
    main: &str,
    name: &str,
    carry: bool,
    base: &str,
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
        base: base.to_owned(),
        trusted_root: worktrees::workspace_folder(db, home),
        definition_root: worktrees::definition_root_for(db, main),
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
    pub(in crate::gateway::sessions::start) fn create(self) -> Result<Selection, String> {
        if presence::folder_id(&self.project).as_deref().ok() != Some(self.project_id.as_str()) {
            return Err("the main folder changed during workspace preparation".into());
        }
        let head = check_source(&self.project, self.carry)?;
        let head = if self.base.is_empty() {
            head
        } else {
            git::line(&self.project, &["rev-parse", "--verify", &self.base])?
        };
        let project = self.project.to_str().ok_or("invalid project path")?;
        let hash = git::project_hash(project);
        let worktrees = Path::new(&self.trusted_root).join("worktrees");
        files::private_dir(&worktrees)?;
        let root = worktrees.join(hash);
        files::private_dir(&root)?;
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
        files::copy_includes(&checkout.project, directory)?;
        if directory.join(".gitmodules").is_file() {
            git::run(directory, SLOW, &["submodule", "update", "--init"])?;
        }
        let directory = paths::clean(&directory.join(self.relative).to_string_lossy());
        let mut workspace = resolve(&self.trusted_root, &directory)?;
        workspace.definition_root = self.definition_root;
        Ok(Selection {
            directory,
            workspace,
            trusted_root: Some(self.trusted_root),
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
