use super::{
    checkout::{self, listing_cached, ListingCache},
    packages,
    protected::background_read_blocked,
    *,
};
use chrono::DateTime;
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{
        atomic::{AtomicUsize, Ordering},
        LazyLock, Mutex, OnceLock,
    },
    time::SystemTime,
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
    /// Neither a checkout nor an agentpack project, and listed all the same.
    #[serde(skip)]
    plain: bool,
}

impl Recent {
    pub(in crate::gateway) fn plain(directory: PathBuf, folder_id: String) -> Self {
        Self { plain: true, ..Self::folder(directory, folder_id) }
    }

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

    fn project(&self, explicit: bool, node: &str) -> (Option<PathBuf>, String, bool, bool) {
        let (deferred, available, _) = self.identity(explicit);
        let (common, key) = if available && !deferred {
            let (common, key) = checkout::listing_identity(
                &self.directory,
                node,
                (!explicit).then_some(self.folder_id.as_str()),
            );
            (common, key.unwrap_or_default())
        } else if self.project_key.is_empty() {
            (None, self.project_origin.clone())
        } else {
            (None, self.project_key.clone())
        };
        (common, key, deferred, available)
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

// A launch folder that gets a row, with its identity read from Git.
struct Folder<'a> {
    index: usize,
    recent: &'a Recent,
    explicit: bool,
    real: PathBuf,
    common: Option<PathBuf>,
    key: String,
    group: String,
}

type Listings = BTreeMap<PathBuf, Option<String>>;

// `git worktree list` once for every repository these folders belong to.
fn worktree_listings<'a>(folders: impl Iterator<Item = &'a Folder<'a>>) -> Listings {
    let mut repos = BTreeMap::new();
    for folder in folders {
        if let Some(common) = &folder.common {
            repos.entry(common).or_insert(folder);
        }
    }
    let repos: Vec<_> = repos.into_iter().collect();
    let listings = parallel(&repos, |(common, folder)| {
        let cache_id = (!folder.explicit).then_some(folder.recent.folder_id.as_str());
        worktree_listing(&folder.real, common, cache_id)
    });
    repos.iter().map(|(common, _)| (*common).clone()).zip(listings).collect()
}

fn worktree_listing(directory: &Path, common: &Path, cache_id: Option<&str>) -> Option<String> {
    type WorktreeCacheKey = (PathBuf, String, Option<SystemTime>);
    static WORKTREES: ListingCache<WorktreeCacheKey, Option<String>> = Mutex::new(BTreeMap::new());
    let read = || checkout::git(directory, &["worktree", "list", "--porcelain", "-z"]);
    match cache_id {
        Some(id) => {
            let modified = common
                .join("worktrees")
                .symlink_metadata()
                .and_then(|m| m.modified())
                .ok();
            listing_cached(&WORKTREES, (directory.into(), id.into(), modified), read)
        }
        None => read(),
    }
}

fn add_worktrees(group: &mut Group, listing: &str, node: &str) {
    let mut entries = checkout::worktrees(listing).peekable();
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

type Status = (String, String, usize, usize);

static STATUS: ListingCache<(PathBuf, String), Option<Status>> = Mutex::new(BTreeMap::new());

fn listed_status(directory: &Path) -> Option<Status> {
    let id = folder_identity(directory)?;
    listing_cached(&STATUS, (directory.to_owned(), id), || checkout_status(directory))
}

// Git answers slowly for one checkout and a machine can hold hundreds, so ask for several at once.
fn parallel<T: Sync, R: Send + Sync>(items: &[T], read: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let results: Vec<OnceLock<R>> = items.iter().map(|_| OnceLock::new()).collect();
    std::thread::scope(|scope| {
        for _ in 0..items.len().min(8) {
            scope.spawn(|| loop {
                let index = next.fetch_add(1, Ordering::Relaxed);
                let Some(item) = items.get(index) else { break };
                let _ = results[index].set(read(item));
            });
        }
    });
    results.into_iter().filter_map(OnceLock::into_inner).collect()
}

fn checkout_status(directory: &Path) -> Option<Status> {
    let status = checkout::git(
        directory,
        &["status", "--porcelain=v2", "--branch", "--no-ahead-behind", "-z", "--untracked-files=normal"],
    )?;
    let (mut head, mut branch, mut dirty, mut untracked) = ("", "", 0, 0);
    let mut entries = status.split_terminator('\0');
    while let Some(entry) = entries.next() {
        if let Some(oid) = entry.strip_prefix("# branch.oid ") {
            head = oid;
        } else if let Some(name) = entry.strip_prefix("# branch.head ") {
            branch = name;
        } else if entry.starts_with("? ") {
            untracked += 1;
        } else if !entry.starts_with('#') {
            dirty += 1;
            // A rename's old path follows as an entry of its own.
            if entry.starts_with("2 ") {
                entries.next();
            }
        }
    }
    let branch = if branch == "(detached)" { "" } else { branch };
    (!head.is_empty() && head != "(initial)").then(|| (head.into(), branch.into(), dirty, untracked))
}

#[test]
fn one_status_reads_the_head_branch_and_changes() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let git = |args: &[&str]| {
        let identity = ["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"];
        assert!(std::process::Command::new("git").current_dir(dir).args(identity).args(args).output().unwrap().status.success());
    };
    git(&["init", "-q", "-b", "main"]);
    assert!(checkout_status(dir).is_none(), "nothing is committed yet");
    for name in ["old", "kept"] {
        std::fs::write(dir.join(name), name.repeat(50)).unwrap();
    }
    git(&["add", "."]);
    git(&["commit", "-qm", "first"]);
    git(&["mv", "old", "new"]);
    std::fs::write(dir.join("kept"), "changed").unwrap();
    std::fs::write(dir.join("extra"), "").unwrap();
    let (head, branch, dirty, untracked) = checkout_status(dir).unwrap();
    assert_eq!((head.len(), branch.as_str(), dirty, untracked), (40, "main", 2, 1));
    git(&["checkout", "-q", "--detach"]);
    assert_eq!(checkout_status(dir).unwrap().1, "");
}

#[test]
fn a_selected_folder_leaves_chats_in_a_nested_repository_to_that_project() {
    let Some(library) = std::env::var_os("AGENTPACK_RUST_DB") else { return };
    let library = crate::libraries::open_test_lib(Path::new(&library), "libap_db").unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let root = checkout::canonical(tmp.path()).unwrap();
    let mut db = crate::state::bootstrap::open(&root.join("home"), &library).unwrap();
    let git = |dir: &Path, args: &[&str]| {
        let identity = ["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"];
        assert!(std::process::Command::new("git").current_dir(dir).args(identity).args(args).output().unwrap().status.success());
    };
    let recent = ["outer", "inner"].map(|name| {
        let dir = root.join(name);
        std::fs::create_dir(&dir).unwrap();
        git(&dir, &["init", "-q", "-b", "main"]);
        git(&dir, &["commit", "-qm", "first", "--allow-empty"]);
        Recent::folder(dir.clone(), folder_identity(&dir).unwrap())
    });
    // The other project's worktree sits inside the selected checkout.
    let nested = root.join("outer/nested");
    git(recent[1].directory(), &["worktree", "add", "-q", "--detach", nested.to_str().unwrap()]);
    std::fs::create_dir(root.join("outer/sub")).unwrap();
    for (id, directory) in [("a", &nested), ("b", &root.join("outer/sub"))] {
        let sql = b"INSERT INTO sessions(id,directory,transport,node_id) VALUES(?,?,'acp','node')";
        super::exec(&mut db, &[sql, &text_param(id), &text_param(&directory.to_string_lossy())]).unwrap();
    }
    let mut event = crate::state::obs::Event::new("node", "gateway", "background", "test", "");
    let selected = Some(recent[0].directory.clone());
    let rows = rows_for(&mut db, &root.join("home"), "node", &recent, &BTreeSet::new(), selected, true, &mut event).unwrap();
    assert_eq!((rows.len(), &rows[0]["checkouts"][0]["sessions"]), (1, &json!(1)));
}

pub(in crate::gateway) fn projects(g: &mut Gateway, request: Request, call: &Call) {
    static READERS: LazyLock<Arc<AtomicUsize>> = LazyLock::new(Default::default);
    let selected = call
        .arg("directory")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from);
    if selected.as_ref().is_some_and(|p| !p.is_absolute()) {
        return call.finish(request, Err((400, "folder path must be absolute")));
    }
    sessions::folders::read_off_handler(
        g,
        request,
        call,
        sessions::folders::SCAN_TIMEOUT,
        &READERS,
        4,
        move |db, home, event| project_rows(db, home, selected, event),
    );
}

fn project_rows(
    db: &mut Handle,
    home: &Path,
    selected: Option<PathBuf>,
    event: &mut crate::state::obs::Event,
) -> Result<Value, Failure> {
    let node = mesh::node_id(db)?;
    let recent = sessions::folders::recent_launches(db, &node, None)?;
    let forgotten = forgotten(db, &node)?;
    let mut result = rows_for(db, home, &node, &recent, &forgotten, selected, true, event)?;
    result.sort_by(|a, b| {
        (a["name"].as_str(), a["directory"].as_str())
            .cmp(&(b["name"].as_str(), b["directory"].as_str()))
    });
    Ok(Value::Array(result))
}

pub(in crate::gateway) fn recent_project_keys(recent: &[Recent], node: &str) -> BTreeSet<String> {
    recent
        .iter()
        .map(|folder| folder.project(false, node).1)
        .filter(|key| !key.is_empty())
        .collect()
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
pub(in crate::gateway) fn rows_for<'a>(
    db: &mut Handle,
    home: &Path,
    node: &str,
    recent: &'a [Recent],
    forgotten: &BTreeSet<PathBuf>,
    selected: Option<PathBuf>,
    count_sessions: bool,
    event: &mut crate::state::obs::Event,
) -> Result<Vec<Value>, Failure> {
    let node = node.to_owned();
    let mut groups = BTreeMap::<String, Group>::new();
    // A folder launched with several harnesses is listed once for each; read its identity once.
    let identity = |folder: &'a Recent| (&folder.directory, &folder.folder_id, &folder.project_key, &folder.project_origin);
    let unique: Vec<_> = recent.iter().map(|folder| (identity(folder), folder)).collect::<BTreeMap<_, _>>().into_iter().collect();
    let identities = parallel(&unique, |(_, folder)| folder.project(selected.as_ref() == Some(&folder.directory), &node));
    let identities: BTreeMap<_, _> = unique.iter().map(|(id, _)| *id).zip(identities).collect();
    let folders = recent.iter().enumerate().filter_map(|(index, folder)| {
        let explicit = selected.as_ref() == Some(&folder.directory);
        let (common, key, deferred, available) = identities[&identity(folder)].clone();
        // Like Go, a plain folder keeps the path it was opened by unless forgetting needs it resolved.
        let real = if common.is_some() || available && !deferred && !forgotten.is_empty() {
            checkout::canonical(&folder.directory).unwrap_or_else(|_| folder.directory.clone())
        } else {
            folder.directory.clone()
        };
        if !explicit && forgotten.contains(&real) {
            return None;
        }
        if !explicit && !deferred && (key.is_empty() && !folder.plain || !available && !key.starts_with("dir:")) {
            return None;
        }
        let group = if key.is_empty() {
            real.to_string_lossy().into_owned()
        } else {
            key.clone()
        };
        Some(Folder { index, recent: folder, explicit, real, common, key, group })
    });
    let folders: Vec<Folder> = folders.collect();
    let selected_group = folders
        .iter()
        .rfind(|folder| folder.explicit)
        .map(|folder| (folder.group.clone(), folder.index));
    let mut directories = Vec::new();
    if count_sessions {
        bound_rows(db, DB_PREPARE, b"SELECT directory FROM sessions WHERE node_id=? AND hidden=0 AND closed_at=0 AND directory<>'' AND transport<>'shell'", &[&text_param(&node)], 1, |row| {
        directories.push(PathBuf::from(db_string(row)?));
        Ok(())
    }).map_err(|_| UNAVAILABLE)?;
    }
    // A selected folder's row is the only one returned, so other projects' worktrees matter
    // only when a chat sits in another repository nested inside one of its checkouts.
    let wanted = |folder: &&Folder| selected_group.as_ref().is_none_or(|(key, _)| *key == folder.group);
    let mut listings = worktree_listings(folders.iter().filter(wanted));
    if selected_group.is_some() {
        let mut roots: BTreeSet<&Path> = folders.iter().filter(wanted).map(|folder| folder.real.as_path()).collect();
        roots.extend(listings.values().flatten().flat_map(|listing| checkout::worktrees(listing)).map(|entry| entry.path));
        let nested = directories.iter().any(|directory| {
            directory.ancestors().any(|dir| roots.contains(dir))
                && directory.ancestors().take_while(|dir| !roots.contains(dir)).any(|dir| dir.join(".git").symlink_metadata().is_ok())
        });
        if nested {
            let others = worktree_listings(folders.iter().filter(|folder| !wanted(folder)));
            listings.extend(others);
        }
    }
    for Folder { index, recent: folder, real, common, key, group: group_key, .. } in folders {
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
        if let Some(Some(listing)) = common.and_then(|common| listings.get(&common)) {
            add_worktrees(group, listing, &node);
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
    if selected.is_none() {
        let known = |checkout: &&Checkout| !checkout.branch.is_empty() && !background_read_blocked(&checkout.directory);
        let checkouts = groups.values().flat_map(|group| group.checkouts.values());
        parallel(&checkouts.filter(known).collect::<Vec<_>>(), |checkout| {
            listed_status(&checkout.directory);
        });
    }
    let mut pm = None;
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
        let read = |checkout: &Checkout| {
            if checkout.branch.is_empty() && checkout.directory != directory {
                return None;
            }
            if background_read_blocked(&checkout.directory) {
                return None;
            }
            if selected.is_none() {
                listed_status(&checkout.directory)
            } else {
                checkout_status(&checkout.directory)
            }
        };
        // A listing's statuses are cached by now; a selected folder's are read here.
        let statuses = if selected.is_none() {
            checkouts.iter().map(read).collect()
        } else {
            parallel(&checkouts, read)
        };
        for ((index, checkout), status) in checkouts.iter_mut().enumerate().zip(statuses) {
            if index != 0 && checkout.kind == "main" {
                checkout.kind = "clone";
            }
            if let Some((head, branch, dirty, untracked)) = status {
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
            match packages::contents(&mut pm, home, &directory, &node, selected.is_none()) {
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
