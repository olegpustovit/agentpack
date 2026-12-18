use super::*;

#[path = "workspace_create.rs"]
mod create;

const NOT_WORKTREE: Failure = (422, "not a worktree of this project");
const CHANGED: &str = "the selected worktree no longer has this project folder";

pub(super) struct Selection {
    pub directory: String,
    pub workspace: Workspace,
    trusted_root: String,
    created: Option<create::Created>,
}

pub(super) enum Preparation {
    Existing(Selection),
    New(create::NewWorktree),
    Failed(&'static str),
}

impl Preparation {
    pub(super) fn materialize(self) -> Result<Selection, String> {
        let mut selected = match self {
            Self::Existing(selected) => selected,
            Self::New(plan) => plan.create()?,
            Self::Failed(message) => return Err(message.into()),
        };
        selected.validate().map_err(|(_, message)| message)?;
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
        return create::plan(g, main, &input.worktree_name, input.carry)
            .map(|plan| Some(Preparation::New(plan)));
    }
    let selected = paths::clean(&input.worktree);
    let roots = worktrees::trusted_workspaces(g.db, g.archive.home);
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
    if !startable_directory(g, call, &resolved.worktree_of) {
        return Err(NOT_WORKTREE);
    }
    Ok(Some(Preparation::Existing(Selection {
        directory,
        created: None,
        trusted_root: folder.clone(),
        workspace: Workspace {
            definition_root: worktrees::definition_root_for(g.db, main),
            ..resolved
        },
    })))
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
    pub(super) fn validate(&self) -> Result<(), Failure> {
        let current = resolve(&self.trusted_root, &self.directory).map_err(|_| (422, CHANGED))?;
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
