use crate::conversation::Row;
use crate::store::SessionRow;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const INTERVAL: Duration = Duration::from_secs(5);
const MAX_SNAPSHOT: u64 = 16 * 1024 * 1024;
const MAX_RECENT_CHATS: usize = 30;
const MAX_CHAT_BYTES: usize = 8 * 1024 * 1024;

struct SnapshotWriter<'a>(&'a mut Vec<u8>);

impl io::Write for SnapshotWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.0.len() + bytes.len() > MAX_SNAPSHOT as usize - 2 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Default, Deserialize, Serialize)]
pub struct Snapshot {
    build: Box<str>,
    gateway: Box<str>,
    #[serde(default)]
    sign_in: Option<[u8; 32]>,
    pub sessions: Vec<SessionRow>,
    pub chats: Vec<CachedChat>,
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
        if snapshot.build != self.build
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
            build: &'a str,
            gateway: &'a str,
            sign_in: Option<[u8; 32]>,
            sessions: &'a [SessionRow],
            chats: &'a [CachedChat],
        }
        let mut bytes = serde_json::to_vec(&Body {
            build: &self.build,
            gateway: &self.gateway,
            sign_in: self.sign_in,
            sessions,
            chats: &[],
        })?;
        if bytes.len() as u64 > MAX_SNAPSHOT {
            return Err(io::ErrorKind::InvalidData.into());
        }
        // Leave room for the closing ]} while trying each history in recency order.
        bytes.truncate(bytes.len() - 2);
        let empty = bytes.len();
        for chat in chats.iter().take(5) {
            let start = bytes.len();
            if start != empty {
                if start == MAX_SNAPSHOT as usize - 2 {
                    break;
                }
                bytes.push(b',');
            }
            match serde_json::to_writer(SnapshotWriter(&mut bytes), chat) {
                Ok(()) => (),
                Err(error) if error.io_error_kind() == Some(io::ErrorKind::WriteZero) => bytes.truncate(start),
                Err(error) => return Err(error.into()),
            }
        }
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
    assert_eq!(cache.write(now, &sessions, &chats).unwrap(), None);
    assert_eq!(
        cache.write(now + Duration::from_secs(1), &[], &[]).unwrap(),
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
    cache.write(now + INTERVAL, &sessions, &chats).unwrap();
    assert!(fs::metadata(&cache.path).unwrap().len() <= MAX_SNAPSHOT);
    let saved = cache.load().unwrap();
    assert_eq!(saved.sessions.len(), 300);
    assert_eq!(saved.chats.iter().map(|chat| chat.rows[0].text.as_str()).collect::<Vec<_>>(),
        ["fixture-0", "fixture-2", "fixture-3", "fixture-4"]);
    cache.forget().unwrap();
    assert!(cache.load().unwrap().sessions.is_empty());
    fs::remove_dir_all(directory).unwrap();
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
