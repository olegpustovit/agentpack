use crate::conversation::Row;
use crate::readers::{
    agents::AgentAccount,
    global_packages::Globals,
    launch::StartOptions,
    project::{Apps, Target},
    session_git::CommitsAs,
    sessions::Project,
    system_panes::Connection,
};
use crate::store::{ConfigSetting, Gateway, SessionRow};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const INTERVAL: Duration = Duration::from_secs(5);
const VERSION: u8 = 2;
const MAX_VIEWS: usize = 256;
const MAX_VIEW_BYTES: usize = 2 * 1024 * 1024;
const MAX_SNAPSHOT: u64 = 16 * 1024 * 1024;
const MAX_RECENT_CHATS: usize = 30;
const MAX_CHAT_BYTES: usize = 8 * 1024 * 1024;

struct SnapshotWriter<W>(W, usize);

impl<W: io::Write> io::Write for SnapshotWriter<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.1 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        let written = self.0.write(bytes)?;
        self.1 -= written;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

#[derive(Default, Deserialize)]
pub struct Snapshot {
    #[serde(default)]
    version: u8,
    build: Box<str>,
    gateway: Box<str>,
    #[serde(default)]
    sign_in: Option<[u8; 32]>,
    pub sessions: Vec<SessionRow>,
    pub chats: Vec<CachedChat>,
    #[serde(default)]
    pub views: Views,
}

#[derive(Default, Deserialize)]
#[serde(from = "Vec<View>")]
pub struct Views(Vec<(View, usize)>);

impl From<Vec<View>> for Views {
    fn from(views: Vec<View>) -> Self {
        let mut bounded = Self::default();
        for view in views.into_iter().rev() {
            bounded.remember(view);
        }
        bounded
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub enum View {
    Machines(Vec<Gateway>),
    Recent(Box<str>, Vec<Project>),
    Found(Box<str>, Vec<Project>),
    Harnesses(Box<str>, Vec<AgentAccount>),
    Choice(Box<str>, StartOptions),
    Options(Box<str>, StartOptions, Vec<ConfigSetting>),
    Project(Target, ProjectData),
}

#[derive(Clone, Deserialize, Serialize)]
pub enum ProjectData {
    Row(Option<Project>),
    Apps(Apps),
    Vault(Vec<Connection>),
    Git(Option<CommitsAs>),
    Globals(Globals),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ProjectPart {
    Row,
    Apps,
    Vault,
    Git,
    Globals,
}

impl ProjectPart {
    pub const ALL: [Self; 5] = [Self::Row, Self::Apps, Self::Vault, Self::Git, Self::Globals];
}

impl ProjectData {
    pub fn part(&self) -> ProjectPart {
        match self {
            Self::Row(_) => ProjectPart::Row,
            Self::Apps(_) => ProjectPart::Apps,
            Self::Vault(_) => ProjectPart::Vault,
            Self::Git(_) => ProjectPart::Git,
            Self::Globals(_) => ProjectPart::Globals,
        }
    }
}

impl Views {
    pub fn iter(&self) -> impl Iterator<Item = &View> {
        self.0.iter().map(|(view, _)| view)
    }

    pub fn remember(&mut self, view: View) {
        use View::*;
        let view = view.for_disk();
        let mut writer = SnapshotWriter(io::sink(), MAX_VIEW_BYTES - 1);
        if serde_json::to_writer(&mut writer, &view).is_err() {
            return;
        }
        self.0.retain(|(prior, _)| !match (prior, &view) {
            (Machines(_), Machines(_)) | (Choice(..), Choice(..)) => true,
            (Recent(a, _), Recent(b, _)) | (Found(a, _), Found(b, _)) | (Harnesses(a, _), Harnesses(b, _)) => a == b,
            (Options(a, target, _), Options(b, next, _)) => a == b && target == next,
            (Project(a, part), Project(b, next)) => a == b && part.part() == next.part(),
            _ => false,
        });
        let pinned = |view: &View| matches!(view, Machines(_) | Choice(..));
        let at = if pinned(&view) { 0 } else { self.0.iter().take_while(|(view, _)| pinned(view)).count() };
        self.0.insert(at, (view, MAX_VIEW_BYTES - writer.1));
        let mut remaining = MAX_VIEW_BYTES;
        self.0.retain(|(_, size)| {
            if let Some(left) = remaining.checked_sub(*size) {
                remaining = left;
                true
            } else {
                false
            }
        });
        self.0.truncate(MAX_VIEWS);
    }
}

impl View {
    fn for_disk(mut self) -> Self {
        fn project(row: &mut Project) {
            if !row.error.is_empty() { row.error = "Project could not be read".into(); }
            row.unavailable_reason = Box::default();
            for package in row.packages.iter_mut().flatten() { package.url = Box::default(); }
            for server in row.mcp.iter_mut().flatten() { server.url = None; }
        }
        match &mut self {
            Self::Machines(rows) => rows.truncate(63),
            Self::Recent(_, rows) | Self::Found(_, rows) => {
                rows.truncate(512);
                for row in rows { project(row); row.packages = None; row.mcp = None; }
            }
            Self::Harnesses(_, rows) => {
                rows.truncate(32);
                for row in rows { *row = AgentAccount { harness: std::mem::take(&mut row.harness), installed: row.installed, ..AgentAccount::default() }; }
            }
            Self::Project(_, data) => match data {
                ProjectData::Row(Some(row)) => project(row),
                ProjectData::Apps(apps) => {
                    for entry in &mut apps.env { entry.value = None; }
                    for app in &mut apps.apps {
                        app.spec = Default::default();
                        for instance in app.instance.iter_mut().chain(app.instances.iter_mut().map(|copy| &mut copy.instance)) {
                            instance.url = None;
                        }
                    }
                }
                ProjectData::Vault(rows) => { for row in rows { row.server = None; } }
                ProjectData::Globals(globals) => {
                    for item in &mut globals.packages {
                        if let Some(server) = &mut item.server {
                            *server = Default::default();
                            item.spec = Box::default();
                            item.summary = Box::default();
                        }
                    }
                }
                _ => {}
            },
            Self::Choice(..) | Self::Options(..) => {}
        }
        self
    }
}

#[derive(Deserialize, Serialize)]
pub struct CachedChat {
    pub node: Box<str>,
    pub session: Box<str>,
    pub rows: Vec<Row>,
    #[serde(skip)]
    bytes: usize,
}

impl CachedChat {
    pub fn new(node: Box<str>, session: Box<str>, rows: Vec<Row>) -> Self {
        let mut chat = Self { node, session, rows, bytes: 0 };
        chat.measure();
        chat
    }

    pub fn checkpoint(node: &str, session: &str, rows: &[Row]) -> Option<Self> {
        let bytes = size_of::<Self>() + node.len() + session.len() + size_of_val(rows)
            + rows.iter().map(Row::heap_bytes).sum::<usize>();
        (bytes <= MAX_CHAT_BYTES).then(|| Self {
            node: node.into(), session: session.into(), rows: rows.to_vec(), bytes,
        })
    }

    pub fn measure(&mut self) {
        self.bytes = size_of::<Self>() + self.node.len() + self.session.len()
            + self.rows.capacity() * size_of::<Row>()
            + self.rows.iter().map(Row::heap_bytes).sum::<usize>();
    }

    pub fn trim(chats: &mut Vec<Self>, active: bool) {
        let mut bytes = 0;
        let mut remaining = MAX_RECENT_CHATS;
        let mut active = active;
        chats.retain(|chat| {
            // Live history stays visible until the user leaves the chat, even if it is too large to keep.
            if std::mem::take(&mut active) {
                remaining -= 1;
                return true;
            }
            if remaining == 0 || bytes + chat.bytes > MAX_CHAT_BYTES { return false; }
            bytes += chat.bytes;
            remaining -= 1;
            true
        });
    }
}

#[derive(Clone)]
pub struct Cache {
    path: PathBuf,
    build: Box<str>,
    gateway: Box<str>,
    sign_in: Option<[u8; 32]>,
    last_write: Option<Instant>,
}

impl Cache {
    pub fn new(cache: &Path, build: &str, gateway: &str) -> Self {
        Self {
            path: cache.join("snapshot.json"),
            build: build.into(),
            gateway: gateway.into(),
            sign_in: None,
            last_write: None,
        }
    }

    pub fn system(gateway: &str) -> io::Result<Self> {
        let cache = if cfg!(target_os = "linux") {
            match std::env::var_os("XDG_CACHE_HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
            {
                Some(root) => root.join("agentpack-app"),
                None => std::env::home_dir()
                    .ok_or(io::ErrorKind::NotFound)?
                    .join(".cache/agentpack-app"),
            }
        } else {
            std::env::home_dir()
                .ok_or(io::ErrorKind::NotFound)?
                .join("Library/Caches/Agentpack")
        };
        // Reinstalling a binary may invalidate a usable snapshot. A rebuilt executable never reuses it.
        let executable = std::env::current_exe()?.metadata()?;
        let modified = executable
            .modified()?
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(io::Error::other)?;
        let build = format!("{}-{}", executable.len(), modified.as_nanos());
        Ok(Self::new(&cache, &build, gateway))
    }

    pub fn bind_to(&mut self, token: &crate::auth::Token) {
        let digest = ring::digest::digest(&ring::digest::SHA256, token.authorization().as_bytes());
        self.sign_in = Some(digest.as_ref().try_into().expect("SHA-256 digest length"));
    }

    pub fn load(&self) -> io::Result<Snapshot> {
        let file = match File::open(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Snapshot::default()),
            Err(error) => return Err(error),
        };
        let mut bytes = Vec::new();
        file.take(MAX_SNAPSHOT + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_SNAPSHOT {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut snapshot: Snapshot = serde_json::from_slice(&bytes)?;
        if snapshot.version != VERSION
            || snapshot.build != self.build
            || snapshot.gateway != self.gateway
            || self.sign_in.is_some() && snapshot.sign_in != self.sign_in
        {
            return Ok(Snapshot::default());
        }
        for chat in &mut snapshot.chats { chat.measure(); }
        CachedChat::trim(&mut snapshot.chats, false);
        Ok(snapshot)
    }

    /// The caller orders opened chats newest first. If throttled, the return value is the next write time.
    pub fn write(
        &mut self,
        now: Instant,
        sessions: &[SessionRow],
        chats: &[CachedChat],
        views: &Views,
    ) -> io::Result<Option<Instant>> {
        if let Some(deadline) = self
            .last_write
            .map(|last| last + INTERVAL)
            .filter(|deadline| *deadline > now)
        {
            return Ok(Some(deadline));
        }
        #[derive(Serialize)]
        struct Body<'a> {
            version: u8,
            build: &'a str,
            gateway: &'a str,
            sign_in: Option<[u8; 32]>,
            sessions: &'a [SessionRow],
            views: [(); 0],
        }
        let mut bytes = Vec::new();
        let limit = MAX_SNAPSHOT as usize - b"],\"chats\":[]}".len();
        serde_json::to_writer(SnapshotWriter(&mut bytes, limit), &Body {
            version: VERSION,
            build: &self.build,
            gateway: &self.gateway,
            sign_in: self.sign_in,
            sessions,
            views: [],
        })?;
        bytes.truncate(bytes.len() - 2);
        let view_limit = (bytes.len() + MAX_VIEW_BYTES).min(limit);
        append(&mut bytes, views.iter(), view_limit)?;
        bytes.extend_from_slice(b"],\"chats\":[");
        append(&mut bytes, chats.iter().take(5), MAX_SNAPSHOT as usize - 2)?;
        bytes.extend_from_slice(b"]}");
        crate::disk::replace(&self.path, &bytes)?;
        self.last_write = Some(now);
        Ok(None)
    }

    pub(crate) fn git_review_dir(&self) -> PathBuf {
        self.path.with_file_name("git-reviews")
    }

    pub fn forget(&mut self) -> io::Result<()> {
        self.last_write = None;
        match fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }
}

fn append<'a, T: Serialize + 'a>(bytes: &mut Vec<u8>, entries: impl Iterator<Item = &'a T>, limit: usize) -> io::Result<()> {
    let empty = bytes.len();
    for entry in entries {
        let start = bytes.len();
        if start == limit { break; }
        if start != empty { bytes.push(b','); }
        let remaining = limit - bytes.len();
        match serde_json::to_writer(SnapshotWriter(&mut *bytes, remaining), entry) {
            Ok(()) => (),
            Err(error) if error.io_error_kind() == Some(io::ErrorKind::WriteZero) => bytes.truncate(start),
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn snapshot_restores_300_sessions_and_five_chats_and_throttles_writes() {
    let directory = std::env::temp_dir().join(format!("ap-snapshot-{}", std::process::id()));
    let mut cache = Cache::new(&directory, "build-1", "fixture-origin");
    let token = crate::auth::Token::parse(format!("app-{}", "a".repeat(64))).unwrap();
    cache.bind_to(&token);
    let sessions: Vec<_> = (0..300)
        .map(|id| SessionRow {
            id: format!("fixture-{id}").into(),
            ..SessionRow::default()
        })
        .collect();
    let mut chats: Vec<_> = sessions[..6]
        .iter()
        .map(|session| CachedChat::new("desk".into(), session.id.clone(), Vec::new()))
        .collect();
    let now = Instant::now();
    assert_eq!(cache.write(now, &sessions, &chats, &Views::default()).unwrap(), None);
    assert_eq!(
        cache.write(now + Duration::from_secs(1), &[], &[], &Views::default()).unwrap(),
        Some(now + INTERVAL)
    );
    let saved = cache.load().unwrap();
    assert_eq!(saved.sessions.len(), 300);
    assert_eq!(saved.chats.len(), 5);
    assert!(Cache::new(&directory, "build-2", "fixture-origin")
        .load()
        .unwrap()
        .sessions
        .is_empty());
    assert!(Cache::new(&directory, "build-1", "other-origin")
        .load()
        .unwrap()
        .sessions
        .is_empty());
    let mut other_sign_in = cache.clone();
    let other_token = crate::auth::Token::parse(format!("app-{}", "b".repeat(64))).unwrap();
    other_sign_in.bind_to(&other_token);
    let other = other_sign_in.load().unwrap();
    assert!(other.sessions.is_empty() && other.chats.is_empty());
    for chat in &mut chats {
        chat.rows.push(Row { text: chat.session.to_string(), ..Row::default() });
    }
    chats[1].rows[0].text = "x".repeat(MAX_SNAPSHOT as usize);
    cache.write(now + INTERVAL, &sessions, &chats, &Views::default()).unwrap();
    assert!(fs::metadata(&cache.path).unwrap().len() <= MAX_SNAPSHOT);
    let saved = cache.load().unwrap();
    assert_eq!(saved.sessions.len(), 300);
    assert_eq!(saved.chats.iter().map(|chat| chat.rows[0].text.as_str()).collect::<Vec<_>>(),
        ["fixture-0", "fixture-2", "fixture-3", "fixture-4"]);
    cache.forget().unwrap();
    assert!(cache.load().unwrap().sessions.is_empty());
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn saved_views_are_bounded_and_keep_only_display_data() {
    let mut views = Views::default();
    let target = Target { machine: "desk".into(), directory: "/project".into() };
    for i in 0..MAX_VIEWS {
        views.remember(View::Found(i.to_string().into(), Vec::new()));
    }
    views.remember(View::Recent("desk".into(), vec![Project { name: "old".into(), ..Project::default() }]));
    views.remember(View::Recent("desk".into(), vec![Project {
        name: "saved".into(), summary: true, worktree_base: true, details_deferred: true, ..Project::default()
    }]));
    views.remember(View::Project(target, ProjectData::Apps(Apps {
        env: vec![crate::readers::project::Variable { name: "TOKEN".into(), value: Some("private-value".into()), ..Default::default() }],
        apps: vec![crate::readers::project::apps::App {
            name: "preview".into(),
            spec: crate::readers::project::apps::Spec { run: "private-command".into(), ..Default::default() },
            ..Default::default()
        }],
        ..Default::default()
    })));
    views.remember(View::Recent("too-large".into(), vec![Project { name: "x".repeat(MAX_VIEW_BYTES).into(), ..Project::default() }]));
    assert_eq!(views.iter().count(), MAX_VIEWS);
    let mut budget = Views::default();
    budget.remember(View::Choice("desk".into(), StartOptions { directory: "/project".into(), harness: "codex".into(), mode: "default".into() }));
    for node in ["desk", "air", "other"] {
        budget.remember(View::Recent(node.into(), vec![Project { name: "x".repeat(MAX_VIEW_BYTES / 3).into(), ..Project::default() }]));
    }
    assert_eq!(budget.iter().count(), 3);
    assert!(matches!(budget.iter().next(), Some(View::Choice(..))));
    assert!(!budget.iter().any(|view| matches!(view, View::Recent(node, _) if node.as_ref() == "desk")));
    let mut bytes = vec![b'['];
    append(&mut bytes, views.iter(), MAX_VIEW_BYTES).unwrap();
    bytes.push(b']');
    let saved: Views = serde_json::from_slice(&bytes).unwrap();
    assert!(!saved.iter().any(|view| matches!(view, View::Recent(node, _) if node.as_ref() == "too-large")));
    assert!(saved.iter().any(|view| matches!(view, View::Recent(node, rows) if node.as_ref() == "desk"
        && rows[0].name.as_ref() == "saved" && rows[0].summary && rows[0].worktree_base && rows[0].details_deferred)));
    let data = std::str::from_utf8(&bytes).unwrap();
    assert!(!data.contains("private-value") && !data.contains("private-command"));
    assert!(data.contains("preview"));
}

#[cfg(test)]
#[test]
fn recent_chats_keep_thirty_and_evict_by_allocated_bytes() {
    let mut chats: Vec<_> = (0..31).map(|id| {
        CachedChat::new("desk".into(), id.to_string().into(), Vec::new())
    }).collect();
    CachedChat::trim(&mut chats, false);
    assert_eq!(chats.len(), 30);
    assert_eq!(&*chats.last().unwrap().session, "29");

    chats.truncate(3);
    for chat in &mut chats {
        chat.rows.push(Row { text: String::with_capacity(MAX_CHAT_BYTES / 2), ..Row::default() });
        chat.measure();
    }
    CachedChat::trim(&mut chats, true);
    assert_eq!(chats.iter().map(|chat| chat.session.as_ref()).collect::<Vec<_>>(), ["0", "1"]);
    chats[0].rows[0].text.reserve_exact(MAX_CHAT_BYTES);
    chats[0].measure();
    assert!(CachedChat::checkpoint("desk", "0", &chats[0].rows).is_none());
}
