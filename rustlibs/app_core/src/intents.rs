use crate::client::{Client, Error, ErrorKind, Options};
use crate::conversation::valid_id;
use crate::readers::launch::Start;
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use ureq::http::Method;

pub(crate) fn valid_prepared_turn(turn: &str) -> bool {
    turn.len() == 32 && turn.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub type Id = [u8; 16];

#[derive(Clone, Serialize, Deserialize)]
pub enum Kind {
    Start(Box<Start>),
    Message {
        session: Box<str>,
    },
    Prompt {
        session: Box<str>,
    },
    PromptImages {
        session: Box<str>,
    },
    PreparePrompt {
        session: Box<str>,
    },
    QueueSteer {
        session: Box<str>,
        queue: Box<str>,
    },
    QueueRemove {
        session: Box<str>,
        queue: Box<str>,
    },
    QueueEdit {
        session: Box<str>,
        queue: Box<str>,
    },
    /// Ends the running turn.
    Stop {
        session: Box<str>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prepared_turn: Option<Box<str>>,
    },
    /// Restores the files a turn changed.
    Revert {
        session: Box<str>,
    },
    /// Another agent takes the chat over.
    Harness {
        session: Box<str>,
    },
    Permission {
        session: Box<str>,
    },
    Elicitation {
        session: Box<str>,
    },
    Goal {
        session: Box<str>,
        action: GoalMethod,
    },
    Configure {
        session: Box<str>,
    },
    Close {
        session: Box<str>,
    },
    CheckMutation(crate::readers::system_actions::MutationKind),
    System(SystemChange),
    CrewMessage {
        thread: Box<str>,
    },
    CreateCrewThread {
        members: Vec<Box<str>>,
    },
    SubscribePush,
    SetPushEvents { preferences: [bool; 2] },
    UnsubscribePush,
    TestPush,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub enum SystemChange {
    Sharing(bool),
    AgentDefault(crate::readers::settings::DefaultSetting, bool),
    GitDefault(Box<str>),
    GitEmail(Box<str>, Box<str>),
    Approval { credential: Box<str>, module: Box<str>, grant: bool },
    Omp { key: Box<str>, kind: Option<Box<str>>, value: Box<str> },
    AddPeer(Box<str>),
    WorktreeFolder(Box<str>),
    WorktreeCleanup(Box<str>),
}

impl SystemChange {
    fn same_setting(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::AgentDefault(a, _), Self::AgentDefault(b, _)) => a == b,
            (Self::GitEmail(a, _), Self::GitEmail(b, _)) | (Self::AddPeer(a), Self::AddPeer(b)) => a == b,
            (Self::Approval { credential: a, module: m, .. }, Self::Approval { credential: b, module: n, .. }) => a == b && m == n,
            (Self::Omp { key: a, .. }, Self::Omp { key: b, .. }) => a == b,
            (Self::Sharing(_), Self::Sharing(_)) | (Self::GitDefault(_), Self::GitDefault(_))
                | (Self::WorktreeFolder(_), Self::WorktreeFolder(_)) | (Self::WorktreeCleanup(_), Self::WorktreeCleanup(_)) => true,
            _ => false,
        }
    }

    fn apply(&self, client: &mut Client, node: Option<&str>) -> Result<(), Error> {
        use crate::readers::machines::WorktreeAction;
        match self {
            Self::Sharing(enabled) => client.change_sharing(*enabled),
            Self::AgentDefault(setting, enabled) => client.change_agent_default(*setting, *enabled).map(drop),
            Self::GitDefault(id) => client.default_git_identity(id),
            Self::GitEmail(id, email) => client.update_git_identity_email(id, email),
            Self::Approval { credential, module, grant } => client.change_connection_approval(credential, module, *grant),
            Self::Omp { key, kind, value } => client.edit_omp(key, kind.as_deref(), value),
            Self::AddPeer(id) => client.add_removed_peer(id),
            Self::WorktreeFolder(folder) => client.change_worktrees(node.ok_or(ErrorKind::InvalidResponse)?, WorktreeAction::SetFolder(folder.clone())),
            Self::WorktreeCleanup(policy) => client.set_worktree_cleanup(node.ok_or(ErrorKind::InvalidResponse)?, policy, None),
        }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub enum GoalMethod {
    Create,
    Edit,
    Clear,
}

impl Kind {
    fn request(&self) -> Result<(Method, String, Duration), ErrorKind> {
        let seconds = Duration::from_secs;
        Ok(match self {
            Self::Message { session } if valid_id(session) => (
                Method::POST,
                format!("/api/sessions/{session}/conversation/message"),
                seconds(120),
            ),
            Self::Prompt { session } if valid_id(session) => (
                Method::POST,
                format!("/api/sessions/{session}/conversation/prompt"),
                seconds(120),
            ),
            Self::PromptImages { session } if valid_id(session) => (
                Method::POST,
                format!("/api/sessions/{session}/conversation/prompt/images"),
                seconds(120),
            ),
            Self::QueueSteer { session, queue } if valid_id(session) && valid_queue(queue) => (
                Method::POST,
                format!("/api/sessions/{session}/conversation/queue/{queue}/steer"),
                seconds(30),
            ),
            Self::QueueRemove { session, queue } if valid_id(session) && valid_queue(queue) => (
                Method::DELETE,
                format!("/api/sessions/{session}/conversation/queue/{queue}"),
                seconds(30),
            ),
            Self::QueueEdit { session, queue } if valid_id(session) && valid_queue(queue) => (
                Method::PATCH,
                format!("/api/sessions/{session}/conversation/queue/{queue}"),
                seconds(30),
            ),
            Self::Stop { session, prepared_turn } if valid_id(session) => {
                let mut path = format!("/api/sessions/{session}/conversation/cancel");
                if let Some(turn) = prepared_turn {
                    if !valid_prepared_turn(turn) { return Err(ErrorKind::InvalidResponse); }
                    let _ = write!(path, "?prepared_turn={turn}");
                }
                (Method::POST, path, seconds(30))
            }
            Self::Revert { session } if valid_id(session) => (
                Method::POST,
                format!("/api/sessions/{session}/conversation/revert"),
                seconds(30),
            ),
            Self::Harness { session } if valid_id(session) => (
                Method::POST,
                format!("/api/sessions/{session}/harness"),
                seconds(30),
            ),
            Self::Permission { session } if valid_id(session) => (
                Method::POST,
                format!("/api/sessions/{session}/conversation/permission"),
                seconds(30),
            ),
            Self::Configure { session } if valid_id(session) => (
                Method::POST,
                format!("/api/sessions/{session}/conversation/config"),
                seconds(30),
            ),
            Self::Elicitation { session } if valid_id(session) => (
                Method::POST,
                format!("/api/sessions/{session}/conversation/elicitation"),
                seconds(30),
            ),
            Self::Goal { session, action } if valid_id(session) => (
                match action {
                    GoalMethod::Create => Method::POST,
                    GoalMethod::Edit => Method::PATCH,
                    GoalMethod::Clear => Method::DELETE,
                },
                format!("/api/sessions/{session}/conversation/goal"),
                seconds(120),
            ),
            Self::CrewMessage { thread } if valid_id(thread) => (
                Method::POST,
                format!("/api/crew/threads/{thread}/items"),
                seconds(120),
            ),
            Self::SubscribePush => (Method::POST, "/api/push/subscription".into(), seconds(15)),
            Self::SetPushEvents { .. } => (Method::PATCH, "/api/push/subscription".into(), seconds(15)),
            Self::UnsubscribePush => (Method::DELETE, "/api/push/subscription".into(), seconds(15)),
            Self::TestPush => (Method::POST, "/api/push/test".into(), seconds(15)),
            _ => return Err(ErrorKind::InvalidResponse),
        })
    }
}

#[cfg(test)]
#[test]
fn goal_intents_route_create_edit_and_clear_to_the_selected_chat() {
    for (action, expected) in [
        (GoalMethod::Create, Method::POST),
        (GoalMethod::Edit, Method::PATCH),
        (GoalMethod::Clear, Method::DELETE),
    ] {
        let (method, path, _) = Kind::Goal {
            session: "chat".into(),
            action,
        }
        .request()
        .unwrap();
        assert_eq!(method, expected);
        assert_eq!(path, "/api/sessions/chat/conversation/goal");
    }
}

fn valid_queue(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

#[derive(Serialize, Deserialize)]
pub struct Intent {
    pub id: Id,
    pub gateway: Box<str>,
    pub account: Box<str>,
    pub node: Option<Box<str>>,
    pub kind: Kind,
    pub body: Box<str>,
    pub attempts: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    display_files: Vec<Box<str>>,
    /// Set on a record taken over from a copy that is gone: the outbox it stays in.
    #[serde(skip)]
    taken_from: Option<Arc<Journal>>,
}

#[derive(Deserialize)]
struct PromptDraft {
    text: Box<str>,
    files: Vec<String>,
    steer: bool,
    image_supported: Option<bool>,
}

pub struct PendingPrompt {
    pub id: Id,
    pub node: Box<str>,
    pub session: Box<str>,
    pub text: Box<str>,
    pub files: Vec<Box<str>>,
}

impl Intent {
    fn prompt(&self) -> Option<PendingPrompt> {
        let session = match &self.kind {
            Kind::Prompt { session } | Kind::PromptImages { session } | Kind::PreparePrompt { session } => session,
            _ => return None,
        };
        let body: serde_json::Value = serde_json::from_slice(self.body.as_bytes()).ok()?;
        let mut files = self.display_files.clone();
        files.extend(body["files"].as_array().into_iter().flatten()
            .filter_map(|file| file.as_str().and_then(|path| Path::new(path).file_name()?.to_str()))
            .map(Box::from));
        if files.is_empty() {
            files.extend(body["images"].as_array().into_iter().flatten()
                .chain([&body["resource_link"], &body["image"]])
                .filter_map(|file| file["name"].as_str()).map(Box::from));
        }
        Some(PendingPrompt {
            id: self.id,
            node: self.node.clone()?,
            session: session.clone(),
            text: body["text"].as_str()?.into(),
            files,
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Record {
    Pending(Intent),
    Recorded(Id),
}

fn read_record(line: &[u8]) -> Option<Record> {
    serde_json::from_slice(line).ok().or_else(|| {
        // Older appends could join a complete record to a torn prefix without a newline.
        line.iter().enumerate().skip(1).find_map(|(index, byte)| {
            let suffix = &line[index..];
            if *byte == b'{' && (suffix.starts_with(b"{\"pending\":") || suffix.starts_with(b"{\"recorded\":")) {
                serde_json::from_slice(suffix).ok()
            } else {
                None
            }
        })
    })
}

/// One outbox file and the lock that makes it this copy's alone.
struct Journal {
    path: PathBuf,
    _lock: File,
}

impl Journal {
    /// The lock and record files of a slot. Slot 1 keeps the names of the former single outbox.
    fn names(data: &Path, slot: u32) -> [PathBuf; 2] {
        let name = if slot == 1 { "intents".into() } else { format!("intents-{slot}") };
        ["lock", "jsonl"].map(|extension| data.join(format!("{name}.{extension}")))
    }

    /// The outbox of `slot`, unless a running copy holds it.
    fn claim(data: &Path, slot: u32) -> io::Result<Option<Self>> {
        let [lock, path] = Self::names(data, slot);
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock)?;
        match lock.try_lock() {
            Ok(()) => Ok(Some(Self { path, _lock: lock })),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(error),
        }
    }

    /// What is still to be sent, dropping from the file what already was.
    fn load(&self) -> io::Result<Vec<Intent>> {
        let bytes = match std::fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut pending = Vec::new();
        for line in bytes.split(|byte| *byte == b'\n') {
            // A bad line can survive an interrupted append. Later records remain valid.
            let Some(record) = read_record(line) else { continue };
            match record {
                Record::Pending(intent) => {
                    if let Some(old) = pending
                        .iter_mut()
                        .find(|old: &&mut Intent| old.id == intent.id)
                    {
                        *old = intent;
                    } else {
                        pending.push(intent);
                    }
                }
                Record::Recorded(id) => pending.retain(|intent| intent.id != id),
            }
        }
        let mut compact = Vec::new();
        for intent in &pending {
            serde_json::to_writer(&mut compact, &serde_json::json!({"pending":intent}))?;
            compact.push(b'\n');
        }
        if compact != bytes {
            // Recovery can still proceed when there is no space to write a compacted copy.
            let _ = crate::disk::replace(&self.path, &compact);
        }
        Ok(pending)
    }

    fn append(&self, record: &serde_json::Value) -> io::Result<()> {
        let mut line = serde_json::to_vec(record)?;
        line.push(b'\n');
        if !self.path.exists() {
            // Publish the first entry as an atomic replacement so creation is durable too.
            return crate::disk::replace(&self.path, &line);
        }
        let mut file = OpenOptions::new().read(true).append(true).open(&self.path)?;
        if file.metadata()?.len() > 0 {
            let mut last = [0];
            file.seek(SeekFrom::End(-1))?;
            file.read_exact(&mut last)?;
            // Separate a torn append without discarding a complete JSON record missing its newline.
            if last != [b'\n'] {
                file.write_all(b"\n")?;
            }
        }
        file.write_all(&line)?;
        file.sync_all()
    }
}

pub struct Queue {
    own: Journal,
    pending: Vec<Intent>,
}

impl Queue {
    /// Every running copy of the app writes an outbox of its own, in the first slot no other holds, so
    /// that any number of them can send. It also takes over what copies that are gone left unsent.
    pub fn open(data: &Path) -> io::Result<Self> {
        std::fs::create_dir_all(data)?;
        let mut slot = 1;
        let own = loop {
            if let Some(journal) = Journal::claim(data, slot)? {
                break journal;
            }
            slot += 1;
        };
        let mut pending = own.load()?;
        // Slots are taken in order and their lock files stay, so the first missing one ends them.
        for other in (1..).take_while(|other| Journal::names(data, *other)[0].exists()) {
            if other == slot {
                continue;
            }
            // A held slot is a running copy's. One that cannot be read keeps its records for a later start.
            let Ok(Some(journal)) = Journal::claim(data, other) else { continue };
            let Ok(left) = journal.load() else { continue };
            // A record stays in its own file, so no crash can double it. The lock goes with the last one.
            let journal = Arc::new(journal);
            pending.extend(left.into_iter().map(|intent| Intent { taken_from: Some(journal.clone()), ..intent }));
        }
        Ok(Self { own, pending })
    }

    /// The outbox a record lives in.
    fn journal(&self, id: Id) -> &Journal {
        self.pending.iter().find(|intent| intent.id == id)
            .and_then(|intent| intent.taken_from.as_deref())
            .unwrap_or(&self.own)
    }

    fn data(&self) -> &Path {
        self.own.path.parent().expect("an outbox is a file in the data folder")
    }

    pub fn pending(&self) -> &[Intent] {
        &self.pending
    }

    pub fn pending_prompts(&self, client: &Client, account: &str) -> Vec<PendingPrompt> {
        self.pending.iter().filter(|intent| {
            intent.account.as_ref() == account && intent.gateway.as_ref() == client.gateway.origin()
        }).filter_map(Intent::prompt).collect()
    }

    pub fn is_prompt(&self, id: Id) -> bool {
        self.pending.iter().any(|intent| intent.id == id && matches!(intent.kind,
            Kind::Prompt { .. } | Kind::PromptImages { .. } | Kind::PreparePrompt { .. }))
    }

    pub fn pending_starts(&self, client: &Client, account: &str) -> Vec<(Id, Box<str>, Start)> {
        self.pending.iter().filter_map(|intent| {
            let Kind::Start(input) = &intent.kind else { return None };
            (intent.account.as_ref() == account && intent.gateway.as_ref() == client.gateway.origin())
                .then(|| (intent.id, intent.node.clone().unwrap_or_default(), (**input).clone()))
        }).collect()
    }

    pub fn enqueue_start(&mut self, client: &Client, account: &str, node: &str, input: &Start) -> Result<(), Error> {
        if account.is_empty() || client.auth() != crate::auth::Auth::SignedIn {
            return Err(ErrorKind::SignedOut.into());
        }
        let id = input.intent_id().ok_or(ErrorKind::InvalidResponse)?;
        if self.pending.iter().any(|intent| intent.id == id) {
            return Ok(());
        }
        self.enqueue_id(id, client.gateway.origin(), account, Some(node), Kind::Start(Box::new(input.clone())), "")
            .map(drop).map_err(|error| outbox_error(error).into())
    }

    pub fn dispatch_start(
        &mut self, client: &mut Client, account: &str, input: &Start, retry: bool,
    ) -> Result<crate::store::SessionRow, Error> {
        let id = input.intent_id().ok_or(ErrorKind::InvalidResponse)?;
        let intent = self.pending.iter().find(|intent| intent.id == id).ok_or(ErrorKind::InvalidResponse)?;
        if client.auth() != crate::auth::Auth::SignedIn
            || intent.gateway.as_ref() != client.gateway.origin() || intent.account.as_ref() != account
        {
            return Err(ErrorKind::SignedOut.into());
        }
        let Kind::Start(input) = &intent.kind else { return Err(ErrorKind::InvalidResponse.into()) };
        let node = intent.node.as_deref().ok_or(ErrorKind::InvalidResponse)?;
        let row = if retry { client.retry_start_session(node, input) } else { client.start_session(node, input) }?;
        self.record(id)?;
        Ok(row)
    }

    pub fn enqueue_operation(
        &mut self, client: &mut Client, account: &str, node: &str, session: &str,
        operation: &crate::chat_controls::Operation,
    ) -> Result<Id, Error> {
        let (kind, body) = match operation {
            crate::chat_controls::Operation::Prompt { text, files, steer, image_supported } => (
                Kind::PreparePrompt { session: session.into() },
                serde_json::json!({
                    "text": text,
                    "files": files.iter().map(|file| {
                        Attachment::from_image(file).keep(self.data())
                    }).collect::<io::Result<Vec<_>>>().map_err(outbox_error)?,
                    "steer": steer,
                    "image_supported": image_supported,
                }).to_string(),
            ),
            _ => operation.prepare(client, node, session)?,
        };
        self.enqueue_for_client(client, account, node, kind, &body).map_err(|error| outbox_error(error).into())
    }

    pub fn enqueue_prompt(
        &mut self,
        client: &Client,
        account: &str,
        node: &str,
        session: &str,
        text: &str,
        steer: bool,
    ) -> io::Result<Id> {
        let body = serde_json::json!({"text": text, "steer": steer}).to_string();
        self.enqueue(
            client.gateway.origin(),
            account,
            Some(node),
            Kind::Prompt {
                session: session.into(),
            },
            &body,
        )
    }

    pub fn enqueue_for_client(
        &mut self,
        client: &Client,
        account: &str,
        node: &str,
        kind: Kind,
        body: &str,
    ) -> io::Result<Id> {
        self.enqueue(client.gateway.origin(), account, Some(node), kind, body)
    }

    pub fn enqueue_change(&mut self, client: &Client, account: &str, node: Option<&str>, kind: Kind, body: &str) -> io::Result<Id> {
        let origin = client.gateway.origin();
        let previous: Vec<_> = self.pending.iter().filter(|intent| {
            intent.gateway.as_ref() == origin && intent.account.as_ref() == account
                && intent.node.as_deref() == node
                && match (&kind, &intent.kind) {
                    (Kind::Close { session: a }, Kind::Close { session: b }) => a == b,
                    (Kind::System(a), Kind::System(b)) => a.same_setting(b),
                    _ => false,
                }
        }).collect();
        if let Some(intent) = previous.last().filter(|intent| match (&kind, &intent.kind) {
            (Kind::Close { .. }, Kind::Close { .. }) => intent.body.as_ref() == body,
            (Kind::System(a), Kind::System(b)) => a == b,
            _ => false,
        }) {
            return Ok(intent.id);
        }
        let previous: Vec<_> = previous.into_iter().map(|intent| intent.id).collect();
        let id = self.enqueue(origin, account, node, kind, body)?;
        // Append the replacement before retiring the prior value. A crash can replay both in order.
        for prior in previous {
            self.finish(prior)?;
        }
        Ok(id)
    }

    pub fn enqueue(
        &mut self,
        gateway: &str,
        account: &str,
        node: Option<&str>,
        kind: Kind,
        body: &str,
    ) -> io::Result<Id> {
        self.enqueue_id(new_id()?, gateway, account, node, kind, body)
    }

    fn enqueue_id(
        &mut self,
        id: Id,
        gateway: &str,
        account: &str,
        node: Option<&str>,
        kind: Kind,
        body: &str,
    ) -> io::Result<Id> {
        let intent = Intent {
            id,
            gateway: gateway.into(),
            account: account.into(),
            node: node.map(Box::from),
            kind,
            body: body.into(),
            attempts: 0,
            display_files: Vec::new(),
            taken_from: None,
        };
        self.own.append(&serde_json::json!({"pending": &intent}))?;
        self.pending.push(intent);
        Ok(id)
    }

    pub fn enqueue_crew_post(
        &mut self,
        client: &Client,
        account: &str,
        thread: Option<&str>,
        text: &str,
        files: &[crate::images::Attachment],
        to: Option<&str>,
        members: &[Box<str>],
    ) -> io::Result<Id> {
        let mut body = serde_json::json!({"text":text});
        if !files.is_empty() {
            let kept = files.iter().map(|file| Attachment::from_image(file).keep(self.data())).collect::<io::Result<Vec<_>>>()?;
            body["files"] = serde_json::json!(kept);
        }
        if let Some(to) = to {
            body["to"] = serde_json::json!([to]);
        }
        let kind = match thread {
            Some(thread) => Kind::CrewMessage { thread: thread.into() },
            None if !members.is_empty() => Kind::CreateCrewThread { members: members.to_vec() },
            None => return Err(io::ErrorKind::InvalidInput.into()),
        };
        self.enqueue(
            client.gateway.origin(),
            account,
            None,
            kind,
            &body.to_string(),
        )
    }

    pub fn crew_target(&self, id: Id) -> Option<Box<str>> {
        match &self.pending.iter().find(|intent| intent.id == id)?.kind {
            Kind::CrewMessage { thread } => Some(thread.clone()),
            Kind::CreateCrewThread { .. } => Some(id_hex(id).into()),
            _ => None,
        }
    }

    pub fn dispatch(&mut self, client: &mut Client, account: &str, id: Id) -> Result<(), Error> {
        let index = self
            .pending
            .iter()
            .position(|intent| intent.id == id)
            .ok_or(ErrorKind::InvalidResponse)?;
        let intent = &mut self.pending[index];
        if client.auth() != crate::auth::Auth::SignedIn
            || intent.gateway.as_ref() != client.gateway.origin()
            || intent.account.as_ref() != account
        {
            return Err(ErrorKind::SignedOut.into());
        }
        if let Kind::PreparePrompt { session } = &intent.kind {
            let draft: PromptDraft = serde_json::from_slice(intent.body.as_bytes()).map_err(|_| ErrorKind::InvalidResponse)?;
            let operation = crate::chat_controls::Operation::Prompt {
                text: draft.text, files: draft.files.into_iter().map(Into::into).collect(), steer: draft.steer, image_supported: draft.image_supported,
            };
            let node = intent.node.as_deref().ok_or(ErrorKind::InvalidResponse)?;
            let (kind, body) = operation.prepare(client, node, session)?;
            intent.display_files = intent.prompt().map_or_else(Vec::new, |prompt| prompt.files);
            intent.kind = kind;
            intent.body = body.into();
        }
        let key = id_hex(id);
        if let Kind::CreateCrewThread { members } = &intent.kind {
            let fields: serde_json::Value = serde_json::from_slice(intent.body.as_bytes())
                .map_err(|_| ErrorKind::InvalidResponse)?;
            let title: String = fields["text"].as_str().ok_or(ErrorKind::InvalidResponse)?
                .lines().next().unwrap_or_default().chars().take(48).collect();
            let created = client.create_crew_thread(Some(&key), members, &title)?;
            if created.id.as_ref() != key {
                return Err(ErrorKind::InvalidResponse.into());
            }
            intent.kind = Kind::CrewMessage { thread: created.id };
        }
        if let Kind::CrewMessage { thread } = &intent.kind {
            let mut body: serde_json::Value = serde_json::from_slice(intent.body.as_bytes()).map_err(|_| ErrorKind::InvalidResponse)?;
            if let Some(files) = body.as_object_mut().and_then(|fields| fields.remove("files")) {
                let files: Vec<String> = serde_json::from_value(files).map_err(|_| ErrorKind::InvalidResponse)?;
                let files: Vec<_> = files.into_iter().map(crate::images::Attachment::from).collect();
                let images = client.upload_attachments("", thread, &files)?.iter().zip(&files).map(|(upload, file)| {
                    let mut image = serde_json::json!({"sha": upload.sha, "name": file.name(), "mime": upload.mime});
                    if let Some((width, height)) = upload.dimensions { (image["width"], image["height"]) = (width.into(), height.into()); }
                    image
                }).collect::<Vec<_>>();
                body["images"] = images.into();
                intent.body = body.to_string().into();
            }
        }
        intent.attempts = intent.attempts.saturating_add(1);
        let attempt = serde_json::json!({"pending": &intent});
        self.journal(id).append(&attempt).map_err(outbox_error)?;
        let intent = &self.pending[index];
        match &intent.kind {
            Kind::Close { session } => {
                #[derive(Deserialize)]
                struct Visibility { closed: bool }
                let closed = serde_json::from_str::<Visibility>(&intent.body)
                    .map_err(|_| ErrorKind::InvalidResponse)?.closed;
                let node = intent.node.as_deref().ok_or(ErrorKind::InvalidResponse)?;
                let result = client.set_session_closed_with_key(node, session, closed, Some(&key));
                if matches!(&result, Err(error) if error.kind == ErrorKind::Unreachable)
                    && client.session_row(Some(node), session).is_ok_and(|row| row.is_some_and(|row| row.archived_at.is_none() && row.closed_at.is_some() == closed))
                {
                    return self.record(id);
                }
                result?;
                return self.record(id);
            }
            Kind::CheckMutation(kind) => {
                client.check_mutation(*kind, intent.node.as_deref(), &key)?;
                return self.record(id);
            }
            Kind::System(change) => {
                client.with_request_key(&key, |client| change.apply(client, intent.node.as_deref()))?;
                return self.record(id);
            }
            _ => (),
        }
        let (method, path, deadline) = intent.kind.request()?;
        let crew_body = if matches!(intent.kind, Kind::CrewMessage { .. }) {
            let mut fields: serde_json::Map<String, serde_json::Value> =
                serde_json::from_slice(intent.body.as_bytes()).map_err(|_| ErrorKind::InvalidResponse)?;
            fields.insert("op_id".into(), serde_json::json!(key));
            Some(serde_json::Value::Object(fields).to_string())
        } else {
            None
        };
        let result = client.request(
            method,
            &path,
            (!matches!(intent.kind, Kind::Stop { prepared_turn: Some(_), .. }))
                .then(|| crew_body.as_deref().unwrap_or(&intent.body).as_bytes()),
            Options {
                node: intent.node.as_deref(),
                timeout: Some(deadline),
                idempotency_key: Some(&key),
                ..Options::default()
            },
        ).map(drop);
        let expired_test = matches!(intent.kind, Kind::TestPush)
            && matches!(&result, Err(error) if error.kind == ErrorKind::Status(410));
        if result.is_err() && !expired_test {
            return result;
        }
        self.record(id)?;
        result
    }

    pub fn record(&mut self, id: Id) -> Result<(), Error> {
        self.finish(id).map_err(|error| outbox_error(error).into())
    }

    fn finish(&mut self, id: Id) -> io::Result<()> {
        self.journal(id).append(&serde_json::to_value(Record::Recorded(id))?)?;
        self.pending.retain(|intent| intent.id != id);
        Ok(())
    }

    /// Replay actions owned by this account and gateway. A failed action remains available for Retry.
    pub fn replay(
        &mut self,
        client: &mut Client,
        account: &str,
        report: &mut dyn FnMut(Id, Result<(), Error>),
    ) {
        let ids: Vec<_> = self
            .pending
            .iter()
            .filter(|intent| {
                intent.account.as_ref() == account
                    && intent.gateway.as_ref() == client.gateway.origin()
                    && !matches!(intent.kind, Kind::Start(_))
            })
            .map(|intent| intent.id)
            .collect();
        for id in ids {
            report(id, self.dispatch(client, account, id));
        }
    }
}

fn outbox_error(error: io::Error) -> ErrorKind {
    ErrorKind::Outbox(error.kind())
}

pub(crate) fn new_id() -> io::Result<Id> {
    let mut id = [0; 16];
    #[allow(deprecated)]
    rustls::crypto::ring::default_provider()
        .secure_random
        .fill(&mut id)
        .map_err(|_| io::Error::other("Could not generate an intent ID"))?;
    Ok(id)
}

pub fn id_hex(id: Id) -> String {
    let mut hex = String::with_capacity(32);
    for byte in id {
        write!(hex, "{byte:02x}").unwrap();
    }
    hex
}

pub fn parse_id(text: &str) -> Option<Id> {
    if text.len() != 32 || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let mut id = [0; 16];
    for (i, byte) in id.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(id)
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Draft {
    pub text: String,
    pub attachments: Vec<Attachment>,
}

#[derive(Deserialize, Serialize)]
pub struct Attachment {
    pub path: PathBuf,
    pub name: Box<str>,
    #[serde(skip)]
    pub contents: Option<Arc<Vec<u8>>>,
}

impl Attachment {
    pub fn from_image(image: &crate::images::Attachment) -> Self {
        Self {
            path: match image {
                crate::images::Attachment::Path(path) => path.into(),
                crate::images::Attachment::Bytes { .. } => PathBuf::new(),
            },
            name: image.name().into(),
            contents: match image {
                crate::images::Attachment::Bytes { contents, .. } => Some(contents.clone()),
                _ => None,
            },
        }
    }

    fn keep(&self, data: &Path) -> io::Result<PathBuf> {
        let Some(contents) = &self.contents else { return Ok(self.path.clone()) };
        if contents.len() as u64 > crate::images::ATTACHMENT_LIMIT {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let name = Path::new(self.name.as_ref()).file_name().ok_or(io::ErrorKind::InvalidInput)?;
        let path = data.join("draft-files").join(disk_key(contents)).join(name);
        if !path.is_file() {
            crate::disk::replace(&path, contents)?;
        }
        Ok(path)
    }
}

fn disk_key(bytes: &[u8]) -> String {
    let suite = rustls::crypto::ring::cipher_suite::TLS13_AES_128_GCM_SHA256
        .tls13().expect("TLS 1.3 suite");
    let digest = suite.common.hash_provider.hash(bytes);
    let mut name = String::with_capacity(64);
    for byte in digest.as_ref() {
        write!(name, "{byte:02x}").unwrap();
    }
    name
}

pub struct DraftWrite {
    path: PathBuf,
    next: Option<(Instant, Draft)>,
}

impl DraftWrite {
    pub fn scoped(data: &Path, gateway: &str, account: &str, target: &crate::drafts::Target) -> io::Result<Self> {
        use crate::drafts::Target;
        let valid = match target {
            Target::Session { node, session } => valid_id(node) && valid_id(session),
            Target::Crew { thread, agent } => thread.as_deref().is_none_or(valid_id) && agent.as_deref().is_none_or(valid_id),
        };
        if account.is_empty() || !valid {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let scope = serde_json::to_vec(&(gateway, account, target))?;
        let mut name = disk_key(&scope);
        name.push_str(".json");
        Ok(Self { path: data.join("drafts").join(name), next: None })
    }

    pub fn open(data: &Path, gateway_id: &str, session_id: &str) -> io::Result<Self> {
        if !valid_id(gateway_id)
            || !valid_id(session_id)
            || gateway_id.len() + session_id.len() > 235
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let path = data
            .join("drafts")
            .join(format!("{gateway_id}-{session_id}.json"));
        Ok(Self { path, next: None })
    }

    pub fn load(&self) -> io::Result<Draft> {
        Ok(self.load_saved()?.unwrap_or_default())
    }

    pub fn load_saved(&self) -> io::Result<Option<Draft>> {
        match std::fs::read(&self.path) {
            Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub fn edit(&mut self, draft: Draft, now: Instant) -> Instant {
        let deadline = now + Duration::from_millis(300);
        self.next = Some((deadline, draft));
        deadline
    }

    pub fn write_due(&mut self, now: Instant) -> io::Result<bool> {
        let Some((deadline, _)) = self.next.as_ref() else {
            return Ok(false);
        };
        if now < *deadline {
            return Ok(false);
        }
        self.flush()
    }

    pub fn flush(&mut self) -> io::Result<bool> {
        let Some((_, draft)) = self.next.as_mut() else { return Ok(false) };
        let data = self.path.parent().and_then(Path::parent).ok_or(io::ErrorKind::InvalidInput)?;
        for file in &mut draft.attachments {
            if file.contents.is_some() {
                file.path = file.keep(data)?;
                file.contents = None;
            }
        }
        crate::disk::replace(&self.path, &serde_json::to_vec(draft)?)?;
        self.next = None;
        Ok(true)
    }
}

#[test]
fn chat_mutations_use_the_gateway_routes() {
    let session = || Box::<str>::from("chat");
    let queue = || Box::<str>::from("queued-1");
    for (kind, method, suffix) in [
        (
            Kind::PromptImages { session: session() },
            Method::POST,
            "prompt/images",
        ),
        (
            Kind::QueueSteer {
                session: session(),
                queue: queue(),
            },
            Method::POST,
            "queue/queued-1/steer",
        ),
        (
            Kind::QueueRemove {
                session: session(),
                queue: queue(),
            },
            Method::DELETE,
            "queue/queued-1",
        ),
        (
            Kind::Permission { session: session() },
            Method::POST,
            "permission",
        ),
        (
            Kind::Elicitation { session: session() },
            Method::POST,
            "elicitation",
        ),
    ] {
        let (actual_method, path, _) = kind.request().unwrap();
        assert_eq!(actual_method, method);
        assert_eq!(path, format!("/api/sessions/chat/conversation/{suffix}"));
    }
    assert!(Kind::QueueSteer {
        session: session(),
        queue: "../other".into()
    }
    .request()
    .is_err());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::HashSet,
        io::{BufRead, BufReader},
        net::TcpListener,
    };

    #[test]
    fn intents_recover_complete_records_around_a_torn_append() {
        let directory = std::env::temp_dir().join(format!("ap-torn-intents-{}", std::process::id()));
        let mut queue = Queue::open(&directory).unwrap();
        let enqueue = |queue: &mut Queue| {
            queue.enqueue("gateway", "owner", None, Kind::TestPush, "{}").unwrap()
        };
        let first = enqueue(&mut queue);
        OpenOptions::new().append(true).open(&queue.own.path).unwrap()
            .write_all(b"{\"pending\":").unwrap();
        let second = enqueue(&mut queue);
        let legacy = [42; 16];
        let mut file = OpenOptions::new().append(true).open(&queue.own.path).unwrap();
        file.write_all(b"{\"pending\":").unwrap();
        serde_json::to_writer(&mut file, &Record::Pending(Intent {
            id: legacy,
            gateway: "gateway".into(),
            account: "owner".into(),
            node: None,
            kind: Kind::TestPush,
            body: "{}".into(),
            attempts: 0,
            display_files: Vec::new(),
            taken_from: None,
        })).unwrap();
        let third = enqueue(&mut queue);
        OpenOptions::new().write(true).open(&queue.own.path).unwrap()
            .set_len(std::fs::metadata(&queue.own.path).unwrap().len() - 1).unwrap();
        drop(queue);
        let queue = Queue::open(&directory).unwrap();
        assert_eq!(queue.pending().iter().map(|intent| intent.id).collect::<Vec<_>>(), [first, second, legacy, third]);
        drop(queue);
        std::fs::remove_dir_all(directory).unwrap();
    }

    fn receiver<const N: usize>(statuses: [u16; N]) -> (Client, std::thread::JoinHandle<Vec<String>>) {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = Client::new(
            crate::gateway::Gateway::new(
                &format!("http://{}", server.local_addr().unwrap()),
                "",
                "fixture",
            )
            .unwrap(),
            crate::auth::TokenStorage {
                save: |_, _| Ok(()),
                load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
            },
        )
        .unwrap();
        let thread = std::thread::spawn(move || {
            let mut keys = Vec::new();
            let mut recorded = HashSet::new();
            for status in statuses {
                let (mut wire, _) = server.accept().unwrap();
                wire.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                let mut key = String::new();
                let mut length = 0;
                let mut reader = BufReader::new(&mut wire);
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some((header, value)) = line.split_once(':') {
                        if header.eq_ignore_ascii_case("Idempotency-Key") {
                            key = value.trim().into();
                        }
                        if header.eq_ignore_ascii_case("Content-Length") {
                            length = value.trim().parse().unwrap();
                        }
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                assert!(!key.is_empty() && body == br#"{"text":"fixture"}"#);
                if status != 500 {
                    recorded.insert(key.clone());
                }
                keys.push(key);
                // A zero status commits the operation and drops the socket before acknowledgement.
                if status != 0 {
                    write!(wire, "HTTP/1.1 {status} Fixture\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                }
            }
            assert_eq!(recorded.len(), 1);
            keys
        });
        (client, thread)
    }

    fn queue_fixture(status: u16, expected: ErrorKind) {
        let directory = std::env::temp_dir().join(format!("ap-intents-{}-{status}", std::process::id()));
        let (mut client, server) = receiver([status, 200]);
        let mut queue = Queue::open(&directory).unwrap();
        let id = queue
            .enqueue(
                client.gateway.origin(),
                "fixture-account",
                None,
                Kind::Message {
                    session: "session-fixture".into(),
                },
                r#"{"text":"fixture"}"#,
            )
            .unwrap();
        assert_eq!(
            queue
                .dispatch(&mut client, "fixture-account", id)
                .unwrap_err()
                .kind,
            expected
        );
        assert!(queue.pending()[0].body.as_ref() == r#"{"text":"fixture"}"#);
        if status == 0 {
            drop(queue);
            OpenOptions::new()
                .append(true)
                .open(directory.join("intents.jsonl"))
                .unwrap()
                .write_all(b"{partial")
                .unwrap();
            queue = Queue::open(&directory).unwrap();
            assert_eq!(queue.pending()[0].id, id);
            queue.replay(&mut client, "fixture-account", &mut |sent, result| {
                assert_eq!(sent, id);
                result.unwrap();
            });
        } else {
            queue.dispatch(&mut client, "fixture-account", id).unwrap();
        }
        assert!(queue.pending().is_empty());
        drop(queue);
        assert!(Queue::open(&directory).unwrap().pending().is_empty());
        assert_eq!(server.join().unwrap(), [id_hex(id), id_hex(id)]);
        std::fs::remove_dir_all(directory).unwrap();
    }

    fn scratch(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("ap-outbox-{name}-{}", std::process::id()))
    }

    fn message(queue: &mut Queue, gateway: &str) -> Id {
        let kind = Kind::Message { session: "session-fixture".into() };
        queue.enqueue(gateway, "fixture-account", None, kind, r#"{"text":"fixture"}"#).unwrap()
    }

    fn ids(queue: &Queue) -> Vec<Id> {
        queue.pending().iter().map(|intent| intent.id).collect()
    }

    #[test]
    fn intents_copies_keep_their_own_outboxes_and_take_over_what_gone_copies_left() {
        let directory = scratch("copies");
        let mut first = Queue::open(&directory).unwrap();
        let mut second = Queue::open(&directory).unwrap();
        let mine = message(&mut first, "http://fixture");
        let theirs = message(&mut second, "http://fixture");
        assert!(ids(&Queue::open(&directory).unwrap()).is_empty(), "a running copy's messages are its own");
        drop(first);
        drop(second);
        let mut next = Queue::open(&directory).unwrap();
        assert_eq!(ids(&next), [mine, theirs]);
        assert!(ids(&Queue::open(&directory).unwrap()).is_empty(), "what was taken over is taken once");
        let other = File::open(directory.join("intents-2.lock")).unwrap();
        assert!(other.try_lock().is_err());
        next.record(theirs).unwrap();
        other.try_lock().expect("the lock goes with the last record");
        drop(other);
        drop(next);
        assert_eq!(ids(&Queue::open(&directory).unwrap()), [mine]);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn intents_a_killed_copy_is_taken_over_and_its_message_sent_once() {
        const COPY: &str = "AP_TEST_COPY_TO_KILL";
        if let Some(directory) = std::env::var_os(COPY) {
            let mut queue = Queue::open(Path::new(&directory)).unwrap();
            let id = message(&mut queue, &std::env::var("AP_TEST_GATEWAY").unwrap());
            println!("\nready {}", id_hex(id));
            loop {
                std::thread::park();
            }
        }
        let directory = scratch("killed");
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", server.local_addr().unwrap());
        let survivor = Queue::open(&directory).unwrap();
        let free = Queue::open(&directory).unwrap();
        let mut copy = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "intents::tests::intents_a_killed_copy_is_taken_over_and_its_message_sent_once", "--nocapture"])
            .env(COPY, &directory)
            .env("AP_TEST_GATEWAY", &origin)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let id = BufReader::new(copy.stdout.take().unwrap())
            .lines()
            .find_map(|line| parse_id(line.unwrap().strip_prefix("ready ")?))
            .expect("the second process queued its message");
        assert!(ids(&Queue::open(&directory).unwrap()).is_empty(), "another process holds its outbox");
        drop(free);
        copy.kill().unwrap();
        copy.wait().unwrap();
        OpenOptions::new().append(true).open(directory.join("intents-3.jsonl")).unwrap().write_all(b"{partial").unwrap();

        let mut next = Queue::open(&directory).unwrap();
        assert_eq!(ids(&next), [id]);
        let fake = std::thread::spawn(move || {
            let (mut wire, _) = server.accept().unwrap();
            wire.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let (mut key, mut length) = (String::new(), 0);
            let mut reader = BufReader::new(&mut wire);
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
                if let Some((header, value)) = line.split_once(':') {
                    if header.eq_ignore_ascii_case("Idempotency-Key") {
                        key = value.trim().into();
                    }
                    if header.eq_ignore_ascii_case("Content-Length") {
                        length = value.trim().parse().unwrap();
                    }
                }
            }
            reader.read_exact(&mut vec![0; length]).unwrap();
            write!(wire, "HTTP/1.1 200 Fixture\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            (server, key)
        });
        let mut client = Client::new(
            crate::gateway::Gateway::new(&origin, "", "fixture").unwrap(),
            crate::auth::TokenStorage {
                save: |_, _| Ok(()),
                load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
            },
        )
        .unwrap();
        next.replay(&mut client, "fixture-account", &mut |_, result| result.unwrap());
        let (server, key) = fake.join().unwrap();
        assert_eq!(key, id_hex(id));
        drop(next);
        drop(survivor);
        let mut later = Queue::open(&directory).unwrap();
        assert!(later.pending().is_empty());
        later.replay(&mut client, "fixture-account", &mut |_, _| panic!("sent twice"));
        server.set_nonblocking(true).unwrap();
        assert_eq!(server.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn intents_read_the_former_single_outbox_and_leave_it_to_an_older_app_that_runs() {
        let directory = scratch("former");
        std::fs::create_dir_all(&directory).unwrap();
        // As the single-outbox app wrote it, with a torn append.
        let record = concat!(
            r#"{"pending":{"id":[7,7,7,7,7,7,7,7,7,7,7,7,7,7,7,7],"gateway":"http://fixture","account":"fixture-account","#,
            r#""node":"desk","kind":{"Prompt":{"session":"chat"}},"body":"{\"text\":\"fixture\"}","attempts":1}}"#,
            "\n{partial",
        );
        std::fs::write(directory.join("intents.jsonl"), record).unwrap();
        let older = File::create(directory.join("intents.lock")).unwrap();
        older.lock().unwrap();
        let mut beside = Queue::open(&directory).unwrap();
        assert!(beside.pending().is_empty());
        let new = message(&mut beside, "http://fixture");
        drop(beside);
        assert_eq!(std::fs::read_to_string(directory.join("intents.jsonl")).unwrap(), record);
        drop(older);
        assert_eq!(ids(&Queue::open(&directory).unwrap()), [[7; 16], new]);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn intents_replay_after_restart_uses_original_key() {
        queue_fixture(0, ErrorKind::Unreachable);
    }

    #[test]
    fn intents_persist_the_prompt_before_dispatch_and_replay_its_original_key() {
        let directory = std::env::temp_dir().join(format!("ap-staged-prompt-{}", std::process::id()));
        let (mut client, server) = receiver([0, 200]);
        let mut queue = Queue::open(&directory).unwrap();
        let operation = crate::chat_controls::Operation::Prompt {
            text: "fixture".into(), files: Vec::new(), steer: false, image_supported: None,
        };
        let id = queue.enqueue_operation(&mut client, "owner", "node", "chat", &operation).unwrap();
        assert!(matches!(queue.pending()[0].kind, Kind::PreparePrompt { .. }));
        drop(queue);
        let mut queue = Queue::open(&directory).unwrap();
        assert_eq!(queue.pending_prompts(&client, "owner")[0].id, id);
        assert!(queue.pending_prompts(&client, "guest").is_empty());
        assert_eq!(queue.dispatch(&mut client, "owner", id).unwrap_err().kind, ErrorKind::Unreachable);
        drop(queue);
        let mut queue = Queue::open(&directory).unwrap();
        assert!(matches!(queue.pending()[0].kind, Kind::Prompt { .. }));
        queue.replay(&mut client, "owner", &mut |sent, outcome| {
            assert_eq!(sent, id);
            outcome.unwrap();
        });
        assert!(queue.pending().is_empty());
        assert_eq!(server.join().unwrap(), [id_hex(id), id_hex(id)]);
        drop(queue);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn expired_test_push_is_reported_and_leaves_no_intent_to_replay() {
        let directory = std::env::temp_dir().join(format!("ap-expired-push-{}", std::process::id()));
        let (mut client, server) = receiver([410]);
        let mut queue = Queue::open(&directory).unwrap();
        let id = queue.enqueue(client.gateway.origin(), "owner", None, Kind::TestPush, r#"{"text":"fixture"}"#).unwrap();
        assert_eq!(queue.dispatch(&mut client, "owner", id).unwrap_err().kind, ErrorKind::Status(410));
        drop(queue);
        assert!(Queue::open(&directory).unwrap().pending().is_empty());
        assert_eq!(server.join().unwrap(), [id_hex(id)]);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn intents_retry_preserves_original_text_and_key() {
        queue_fixture(500, ErrorKind::Status(500));
    }

    #[test]
    fn intents_draft_debounces_and_restores_attachments() {
        let directory = std::env::temp_dir().join(format!("ap-draft-{}", std::process::id()));
        let mut write = DraftWrite::open(&directory, "desk", "chat").unwrap();
        let now = Instant::now();
        let deadline = write.edit(
            Draft {
                text: "fixture".into(),
                attachments: vec![Attachment {
                    path: "cached.png".into(),
                    name: "shot.png".into(),
                    contents: None,
                }],
            },
            now,
        );
        assert!(!write.write_due(now).unwrap());
        assert!(write.write_due(deadline).unwrap());
        let restored = DraftWrite::open(&directory, "desk", "chat")
            .unwrap()
            .load()
            .unwrap();
        assert_eq!(restored.text, "fixture");
        assert_eq!(restored.attachments[0].name.as_ref(), "shot.png");
        assert!(DraftWrite::open(&directory, "../escape", "chat").is_err());
        std::fs::remove_dir_all(directory).unwrap();
    }
}
