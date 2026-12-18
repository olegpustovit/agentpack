use super::{checkout, packages, protected::background_read_blocked, *};
use chrono::DateTime;
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

// A launch folder a row is built from: a recent launch, or a browsed or discovered folder.
#[derive(Deserialize, Default)]
pub(in crate::gateway) struct Recent {
    directory: PathBuf,
    harness: String,
    mode: String,
    last_used: i64,
    folder_id: String,
    project_key: String,
    project_origin: String,
    worktree_of: PathBuf,
}

impl Recent {
    // A folder with no launch here (a browsed or discovered folder) and its current identity.
    pub(in crate::gateway) fn folder(directory: PathBuf, folder_id: String) -> Self {
        Self {
            directory,
            folder_id,
            ..Self::default()
        }
    }

    pub(in crate::gateway) fn folder_id(&self) -> &str {
        &self.folder_id
    }

    pub(in crate::gateway) fn directory(&self) -> &Path {
        &self.directory
    }

    fn identity(&self, explicit: bool) -> (bool, bool, &'static str) {
        if !explicit && background_read_blocked(&self.directory) {
            return (
                true,
                !self.folder_id.is_empty(),
                if self.folder_id.is_empty() {
                    "Open the folder to check availability"
                } else {
                    ""
                },
            );
        }
        match folder_identity(&self.directory) {
            Some(identity) if self.folder_id == identity => (false, true, ""),
            Some(_) => (false, false, "Folder changed since its last local launch"),
            None => (false, false, "Folder is missing or inaccessible"),
        }
    }
}

#[derive(Serialize)]
struct Launch {
    harness: String,
    mode: String,
    last_used: String,
}

#[derive(Serialize)]
struct Checkout {
    directory: PathBuf,
    kind: &'static str,
    agentpack_worktree: bool,
    branch: String,
    dirty: usize,
    sessions: usize,
    main: PathBuf,
    node: String,
    #[serde(skip)]
    last_used: i64,
}

#[derive(Default)]
struct Group {
    key: String,
    launches: Vec<Launch>,
    checkouts: BTreeMap<PathBuf, Checkout>,
    folders: BTreeMap<PathBuf, usize>,
    repos: BTreeSet<PathBuf>,
    last_used: i64,
}

fn timestamp(nanos: i64) -> String {
    if nanos == 0 {
        return "0001-01-01T00:00:00Z".into();
    }
    let date = DateTime::from_timestamp_nanos(nanos);
    let seconds = date.format("%Y-%m-%dT%H:%M:%S");
    let fraction = format!("{:09}", date.timestamp_subsec_nanos());
    let fraction = fraction.trim_end_matches('0');
    if fraction.is_empty() {
        format!("{seconds}Z")
    } else {
        format!("{seconds}.{fraction}Z")
    }
}

fn child_of<'a, T>(path: &Path, roots: &'a BTreeMap<PathBuf, T>) -> Option<&'a PathBuf> {
    path.ancestors()
        .find_map(|dir| roots.get_key_value(dir).map(|(key, _)| key))
}

fn worktrees(group: &mut Group, directory: &Path, node: &str) {
    let Some(entries) = checkout::git(directory, &["worktree", "list", "--porcelain", "-z"]) else {
        return;
    };
    let mut entries = checkout::worktrees(&entries).peekable();
    let Some(main) = entries.peek().map(|entry| entry.path.to_owned()) else {
        return;
    };
    for entry in entries.filter(|entry| entry.available) {
        let path = entry.path.to_owned();
        let worktree = path != main;
        group
            .checkouts
            .entry(path.clone())
            .or_insert_with(|| Checkout {
                directory: path,
                kind: if worktree { "worktree" } else { "main" },
                agentpack_worktree: false,
                branch: entry.branch.into(),
                dirty: 0,
                sessions: 0,
                main: main.clone(),
                node: node.into(),
                last_used: 0,
            });
    }
}

fn checkout_status(directory: &Path) -> Option<(String, String, usize, usize)> {
    if background_read_blocked(directory) {
        return None;
    }
    let head = checkout::git(directory, &["rev-parse", "--verify", "HEAD"])?;
    let branch = checkout::git(directory, &["symbolic-ref", "--quiet", "--short", "HEAD"])
        .unwrap_or_default();
    let status = checkout::git(
        directory,
        &["status", "--porcelain=v1", "-z", "--untracked-files=normal"],
    )?;
    let mut files = status.split_terminator('\0');
    let mut dirty = 0;
    let mut untracked = 0;
    while let Some(file) = files.next() {
        if file.starts_with("?? ") {
            untracked += 1;
        } else {
            dirty += 1;
            if file
                .as_bytes()
                .iter()
                .take(2)
                .any(|b| matches!(b, b'R' | b'C'))
            {
                files.next();
            }
        }
    }
    Some((head.trim().into(), branch.trim().into(), dirty, untracked))
}

pub(in crate::gateway) fn projects(g: &mut Gateway, request: Request, call: &Call) {
    use std::sync::{atomic::AtomicUsize, LazyLock};

    static READERS: LazyLock<Arc<AtomicUsize>> = LazyLock::new(Default::default);
    let selected = call
        .arg("directory")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from);
    if selected.as_ref().is_some_and(|p| !p.is_absolute()) {
        return call.finish(request, Err((400, "folder path must be absolute")));
    }
    let Some(slot) = worker_conversation::DispatchSlot::take(&READERS, 4) else {
        record_failure(g, "Too many active project reads");
        return call.finish(request, Err((503, "Too many active project reads")));
    };
    let home = g.archive.home.to_owned();
    let logs = g.logs.hook.logs();
    let trace = g
        .logs
        .hook
        .current
        .borrow()
        .lock()
        .unwrap()
        .trace_id
        .clone();
    if std::thread::Builder::new()
        .name("project-reads".into())
        .spawn(move || {
            let _slot = slot;
            let mut event = crate::state::obs::Event::new(
                &logs.node,
                "gateway",
                "background",
                "project-reads",
                "",
            );
            event.trace_id = trace;
            let result = libraries::load_pinned("db")
                .and_then(|lib| crate::state::bootstrap::open(&home, &lib))
                .map_err(|_| UNAVAILABLE)
                .and_then(|mut db| project_rows(&mut db, &home, selected, &mut event));
            let reply = match result {
                Ok(reply) => http::conditional(&request, reply),
                Err((status, error_message)) => {
                    event.fail(error_message);
                    error(status, error_message)
                }
            };
            if event.level == "error" {
                logs.record(event);
            }
            http::respond(request, reply);
        })
        .is_err()
    {
        record_failure(g, "Cannot start project read");
    }
}

fn project_rows(
    db: &mut Handle,
    home: &Path,
    selected: Option<PathBuf>,
    event: &mut crate::state::obs::Event,
) -> Result<Reply, Failure> {
    let node = mesh::node_id(db)?;
    let mut recent = Vec::new();
    let sql = b"SELECT json_object('directory',directory,'harness',harness,'mode',mode,'last_used',last_used,'folder_id',folder_id,'project_key',project_key,'project_origin',project_origin,'worktree_of',worktree_of) FROM (SELECT *,row_number() OVER (PARTITION BY directory,harness,mode ORDER BY last_used DESC,id DESC) AS rank FROM sessions WHERE node_id=? AND hidden=0 AND transport<>'shell' AND directory<>'' AND coalesce(json_extract(nullif(crew_link,''),'$.turn_chat'),0)=0) WHERE rank=1 ORDER BY last_used DESC,id DESC LIMIT 100";
    bound_rows(db, DB_PREPARE, sql, &[&text_param(&node)], 1, |row| {
        recent.push(
            serde_json::from_str::<Recent>(&db_string(row)?)
                .map_err(|_| "invalid recent folder")?,
        );
        Ok(())
    })
    .map_err(|_| UNAVAILABLE)?;
    let forgotten = forgotten(db, &node)?;
    let mut result = rows_for(db, home, &node, &recent, &forgotten, selected, true, event)?;
    result.sort_by(|a, b| {
        (a["name"].as_str(), a["directory"].as_str())
            .cmp(&(b["name"].as_str(), b["directory"].as_str()))
    });
    super::json(result)
}

pub(in crate::gateway) fn forgotten(
    db: &mut Handle,
    node: &str,
) -> Result<BTreeSet<PathBuf>, Failure> {
    let mut forgotten = BTreeSet::new();
    bound_rows(db, DB_PREPARE, b"SELECT substr(key,length('forgotten_checkout:')+1) FROM node_settings WHERE node_id=? AND key GLOB 'forgotten_checkout:*'", &[&text_param(node)], 1, |row| {
        forgotten.insert(PathBuf::from(db_string(row)?));
        Ok(())
    }).map_err(|_| UNAVAILABLE)?;
    Ok(forgotten)
}

// projectRows: project rows for these launch folders, grouped by project. /api/projects passes
// the recent launches and counts their chats, /api/folders a browsed folder and /api/folders/found
// the discovered ones, which count none.
pub(in crate::gateway) fn rows_for(
    db: &mut Handle,
    home: &Path,
    node: &str,
    recent: &[Recent],
    forgotten: &BTreeSet<PathBuf>,
    selected: Option<PathBuf>,
    count_sessions: bool,
    event: &mut crate::state::obs::Event,
) -> Result<Vec<Value>, Failure> {
    let node = node.to_owned();
    let mut groups = BTreeMap::<String, Group>::new();
    let mut selected_group = None;
    for (index, folder) in recent.iter().enumerate() {
        let explicit = selected.as_ref() == Some(&folder.directory);
        let (deferred, available, _) = folder.identity(explicit);
        // Like Go, a plain folder keeps the path it was opened by unless forgetting needs it resolved.
        let common = if available && !deferred {
            checkout::common_dir(&folder.directory)
        } else {
            None
        };
        let real = if common.is_some() || available && !deferred && !forgotten.is_empty() {
            checkout::canonical(&folder.directory).unwrap_or_else(|_| folder.directory.clone())
        } else {
            folder.directory.clone()
        };
        if !explicit && forgotten.contains(&real) {
            continue;
        }
        let key = if available && !deferred {
            checkout::key(&real, &node).unwrap_or_default()
        } else if folder.project_key.is_empty() {
            folder.project_origin.clone()
        } else {
            folder.project_key.clone()
        };
        if !explicit && !deferred && (key.is_empty() || !available && !key.starts_with("dir:")) {
            continue;
        }
        let group_key = if key.is_empty() {
            real.to_string_lossy().into_owned()
        } else {
            key.clone()
        };
        if explicit {
            selected_group = Some((group_key.clone(), index));
        }
        let group = groups.entry(group_key).or_insert_with(|| Group {
            key,
            last_used: folder.last_used,
            ..Group::default()
        });
        if !folder.harness.is_empty()
            && !group
                .launches
                .iter()
                .any(|entry| entry.harness == folder.harness && entry.mode == folder.mode)
        {
            group.launches.push(Launch {
                harness: folder.harness.clone(),
                mode: folder.mode.clone(),
                last_used: timestamp(folder.last_used),
            });
        }
        if let Some(common) = common {
            if group.repos.insert(common) {
                worktrees(group, &real, &node);
            }
        }
        let root = child_of(&real, &group.checkouts).cloned().unwrap_or(real);
        let worktree = folder.worktree_of.is_absolute();
        let checkout = group
            .checkouts
            .entry(root.clone())
            .or_insert_with(|| Checkout {
                directory: root.clone(),
                kind: if worktree { "worktree" } else { "main" },
                agentpack_worktree: worktree,
                branch: String::new(),
                dirty: 0,
                sessions: 0,
                main: if worktree {
                    folder.worktree_of.clone()
                } else {
                    root.clone()
                },
                node: node.clone(),
                last_used: 0,
            });
        checkout.agentpack_worktree |= worktree;
        if let std::collections::btree_map::Entry::Vacant(entry) = group.folders.entry(root) {
            entry.insert(index);
            checkout.last_used = folder.last_used;
        }
    }
    for group in groups.values_mut() {
        group
            .checkouts
            .retain(|path, _| !forgotten.contains(path) || selected.as_ref() == Some(path));
    }
    let mut directories = Vec::new();
    if count_sessions {
        bound_rows(db, DB_PREPARE, b"SELECT directory FROM sessions WHERE node_id=? AND hidden=0 AND closed_at=0 AND directory<>'' AND transport<>'shell'", &[&text_param(&node)], 1, |row| {
        directories.push(PathBuf::from(db_string(row)?));
        Ok(())
    }).map_err(|_| UNAVAILABLE)?;
    }
    for directory in directories {
        let best = groups
            .iter()
            .filter_map(|(id, group)| child_of(&directory, &group.checkouts).map(|path| (id, path)))
            .max_by_key(|(_, path)| path.components().count())
            .map(|(id, path)| (id.clone(), path.clone()));
        if let Some((id, path)) = best {
            if let Some(checkout) = groups
                .get_mut(&id)
                .and_then(|group| group.checkouts.get_mut(&path))
            {
                checkout.sessions += 1;
            }
        }
    }
    let mut result = Vec::new();
    for (id, group) in groups {
        let mut checkouts: Vec<_> = group.checkouts.into_values().collect();
        checkouts.sort_by(|a, b| {
            (
                a.kind == "worktree",
                std::cmp::Reverse(a.last_used),
                &a.directory,
            )
                .cmp(&(
                    b.kind == "worktree",
                    std::cmp::Reverse(b.last_used),
                    &b.directory,
                ))
        });
        let Some(first) = checkouts.first() else {
            continue;
        };
        let mut primary = &first.directory;
        let mut index = group.folders.get(primary).copied();
        if let Some(selected) = &selected {
            if let Some((key, recorded)) = &selected_group {
                if key != &id {
                    continue;
                }
                index = Some(*recorded);
            } else if checkouts
                .iter()
                .any(|checkout| &checkout.directory == selected)
            {
                index = group.folders.get(selected).copied();
            } else {
                continue;
            }
            primary = selected;
        }
        let (directory, deferred, available, reason, folder_id) = if let Some(index) = index {
            let folder = &recent[index];
            let (deferred, available, reason) =
                folder.identity(Some(&folder.directory) == selected.as_ref());
            (
                folder.directory.clone(),
                deferred,
                available,
                reason,
                folder.folder_id.clone(),
            )
        } else {
            let deferred = background_read_blocked(primary);
            let identity = (!deferred).then(|| folder_identity(primary)).flatten();
            let reason = if identity.is_some() || deferred {
                ""
            } else {
                "Folder is missing or inaccessible"
            };
            (
                primary.clone(),
                deferred,
                identity.is_some(),
                reason,
                identity.unwrap_or_default(),
            )
        };
        let mut git_row = None;
        for (index, checkout) in checkouts.iter_mut().enumerate() {
            if index != 0 && checkout.kind == "main" {
                checkout.kind = "clone";
            }
            if checkout.branch.is_empty() && checkout.directory != directory {
                continue;
            }
            if let Some((head, branch, dirty, untracked)) = checkout_status(&checkout.directory) {
                if checkout.directory == directory {
                    let mut view = json!({"head":head,"dirty":dirty});
                    if !branch.is_empty() {
                        view["branch"] = json!(branch);
                    }
                    git_row = Some(view);
                }
                checkout.branch = branch;
                checkout.dirty = dirty + untracked;
            }
        }
        let mut pack = pack::Pack::from_repository(None);
        let mut contents = packages::Contents::default();
        let mut load_error = "";
        if available && !deferred {
            match pack::status(db, home, &group.key, &directory) {
                Ok(state) => pack = state,
                Err((_, message)) => event.fail(message),
            }
            match packages::contents(home, &directory, &node) {
                Ok(value) => contents = value,
                Err((_, message)) => {
                    load_error = message;
                    event.fail(message);
                }
            }
        }
        let origin = !group.key.is_empty()
            && !group.key.starts_with("local:")
            && !group.key.starts_with("dir:");
        let name = if origin {
            group.key.rsplit('/').next().unwrap_or_default().into()
        } else {
            directory.file_name().unwrap_or_default().to_string_lossy()
        };
        let mut row = json!({"key":group.key,"pack":pack,"checkouts":checkouts,"directory":directory,"name":name,"folder_id":folder_id,
            "available":available,"unavailable_reason":reason,"last_used":timestamp(group.last_used),"launches":group.launches,
            "packages":contents.packages,"mcp":contents.mcp,"modes":contents.modes,"error":load_error});
        if origin {
            row["project_origin"] = json!(group.key);
        }
        if deferred {
            row["details_deferred"] = json!(true);
        }
        if let Some(git) = git_row {
            row["git"] = git;
        }
        result.push(row);
    }
    Ok(result)
}
