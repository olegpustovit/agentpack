use super::*;

#[path = "workspace_create.rs"]
pub(super) mod create;

const NOT_WORKTREE: Failure = (422, "not a worktree of this project");
const CHANGED: &str = "the selected worktree no longer has this project folder";

pub(super) struct Selection {
    pub directory: String,
    pub workspace: Workspace,
    trusted_root: Option<String>,
    created: Option<create::Created>,
}

pub(super) enum Preparation {
    Existing(Selection),
    New(create::NewWorktree),
    GitHub(Box<github_start::ClonePlan>),
    Failed(&'static str),
}

pub(super) struct PrepareError {
    pub cause: String,
    pub response: Failure,
}

pub(super) const GITHUB_PREPARATION: Failure = (422, "could not prepare the GitHub checkout");

impl From<String> for PrepareError {
    fn from(cause: String) -> Self {
        Self {
            cause,
            response: (422, "could not prepare the worktree"),
        }
    }
}

impl Preparation {
    pub(super) fn step(&self) -> &'static str {
        match self {
            Self::GitHub(_) => "clone",
            Self::Existing(_) | Self::New(_) => "worktree",
            Self::Failed(_) => "startup",
        }
    }

    pub(super) fn materialize(self, db: &mut Handle, chat: Option<&str>) -> Result<Selection, PrepareError> {
        if let Some(id) = chat {
            launch_step(db, id, self.step())?;
        }
        let mut selected = match self {
            Self::Existing(selected) => selected,
            Self::New(plan) => plan.create()?,
            Self::GitHub(plan) => plan.materialize(db, chat)?,
            Self::Failed(message) => return Err(message.to_owned().into()),
        };
        selected.validate().map_err(|(_, message)| message.to_owned())?;
        if let (Some(_), Some(pack)) =
            projects::checkout::definition(Path::new(&selected.directory))
        {
            selected.workspace.definition_root = pack.to_string_lossy().into_owned();
        }
        Ok(selected)
    }
}

// The requested directory chooses a relative folder in the selected checkout of the same Git repo.
pub(super) fn select(
    g: &mut Gateway,
    call: &Call,
    main: &str,
    input: &Input,
    native: &str,
) -> Result<Option<Preparation>, Failure> {
    if input.github.is_some() {
        return github_start::plan(g, call, input, native)
            .map(|p| Some(Preparation::GitHub(Box::new(p))));
    }
    if input.worktree.is_empty() {
        return Ok(None);
    }
    if !native.is_empty() {
        return Err((400, "a resumed conversation keeps its own folder"));
    }
    if !startable_directory(g, call, main) {
        return Err((422, UNKNOWN_FOLDER.1));
    }
    if !worktrees::git::available() {
        return Err((422, "git is not installed on this machine"));
    }
    if input.worktree == "new" {
        return create::plan(
            g.db,
            g.archive.home,
            main,
            &input.worktree_name,
            input.carry,
            "",
        )
        .map(|plan| Some(Preparation::New(plan)));
    }
    let selected = existing(g.db, g.archive.home, main, &input.worktree)?;
    if !startable_directory(g, call, &selected.workspace.worktree_of) {
        return Err(NOT_WORKTREE);
    }
    Ok(Some(Preparation::Existing(selected)))
}

pub(super) fn existing(
    db: &mut Handle,
    home: &Path,
    main: &str,
    worktree: &str,
) -> Result<Selection, Failure> {
    let selected = paths::clean(worktree);
    let roots = worktrees::trusted_workspaces(db, home);
    let folder = roots
        .iter()
        .find(|root| worktrees::git::inside_worktrees(root, &selected))
        .ok_or(NOT_WORKTREE)?;
    let linked = worktrees::git::worktree_main(folder, &selected).map_err(|_| NOT_WORKTREE)?;
    let top = worktrees::git::line(Path::new(main), &["rev-parse", "--show-toplevel"])
        .map_err(|_| NOT_WORKTREE)?;
    if paths::clean(&top) != paths::clean(&linked.main) {
        return Err(NOT_WORKTREE);
    }
    let real = projects::checkout::canonical(Path::new(main)).map_err(|_| NOT_WORKTREE)?;
    let rel = real.strip_prefix(&top).map_err(|_| NOT_WORKTREE)?;
    let directory = paths::clean(&Path::new(&linked.root).join(rel).to_string_lossy());
    let resolved = resolve(folder, &directory).map_err(|_| (422, CHANGED))?;
    Ok(Selection {
        directory,
        created: None,
        trusted_root: Some(folder.clone()),
        workspace: Workspace {
            definition_root: worktrees::definition_root_for(db, main),
            ..resolved
        },
    })
}

fn resolve(folder: &str, directory: &str) -> Result<Workspace, String> {
    let linked = worktrees::git::worktree_main(folder, directory)?;
    let folder_id = presence::folder_id(Path::new(directory)).map_err(|error| error.to_string())?;
    Ok(Workspace {
        folder_id,
        worktree_of: linked.main,
        definition_root: String::new(),
    })
}

impl Selection {
    pub(super) fn checkout(directory: String, definition_root: String) -> Result<Self, String> {
        let folder_id = presence::folder_id(Path::new(&directory)).map_err(|e| e.to_string())?;
        Ok(Self {
            directory,
            workspace: Workspace {
                folder_id,
                worktree_of: String::new(),
                definition_root,
            },
            trusted_root: None,
            created: None,
        })
    }

    pub(super) fn validate(&self) -> Result<(), Failure> {
        let Some(root) = &self.trusted_root else {
            return if presence::folder_id(Path::new(&self.directory))
                .as_deref()
                .ok()
                == Some(self.workspace.folder_id.as_str())
            {
                Ok(())
            } else {
                Err((422, CHANGED))
            };
        };
        let current = resolve(root, &self.directory).map_err(|_| (422, CHANGED))?;
        if current.folder_id != self.workspace.folder_id
            || current.worktree_of != self.workspace.worktree_of
        {
            return Err((422, CHANGED));
        }
        Ok(())
    }

    pub(super) fn retain(mut self) {
        if let Some(created) = self.created.take() {
            created.retain();
        }
    }

    pub(super) fn publish(self, db: &mut Handle, id: &str) -> Result<(), String> {
        let mut published = false;
        bound_rows(
            db,
            DB_PREPARE,
            b"UPDATE sessions SET directory=?,folder_id=?,worktree_of=?,definition_root=?
            WHERE id=? AND directory='' AND closed_at=0 AND archived_at=0 AND ended_at=0
            AND node_id=(SELECT node_id FROM local_node WHERE id=1) RETURNING 1",
            &[
                &text_param(&self.directory),
                &text_param(&self.workspace.folder_id),
                &text_param(&self.workspace.worktree_of),
                &text_param(&self.workspace.definition_root),
                &text_param(id),
            ],
            1,
            |row| {
                published = take_integer(row)? == 1;
                Ok(())
            },
        )?;
        if !published {
            return Err("session unavailable".into());
        }
        self.retain();
        Ok(())
    }
}
