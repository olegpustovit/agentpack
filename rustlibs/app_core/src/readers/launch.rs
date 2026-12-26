//! Inputs and readers for starting a session on the selected gateway.
use super::{
    decode,
    sessions::{Project, Session},
    system_panes::GitIdentity,
};
use crate::client::{Client, Error, ErrorKind, Options, Timeout};
use crate::intents::{id_hex, new_id};
use crate::conversation::{Attachment, Command, Kind, Row};
use crate::store::{ConfigSetting, LaunchStep, SessionRow};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ureq::http::Method;

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct FolderPage {
    pub path: Box<str>,
    pub parent: Box<str>,
    pub row: Option<Project>,
    pub entries: Vec<FolderEntry>,
    pub truncated: bool,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct FolderEntry {
    pub name: Box<str>,
    pub hidden: bool,
    pub git: Box<str>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Start {
    pub id: Box<str>,
    pub directory: Box<str>,
    pub harness: Box<str>,
    pub mode: Box<str>,
    pub transport: Box<str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_session_id: Option<Box<str>>,
    #[serde(skip_serializing_if = "str::is_empty")]
    pub first_message: Box<str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub first_images: Vec<FirstImage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_identity: Option<Box<str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub github: Option<super::github::Repository>,
    #[serde(skip_serializing_if = "str::is_empty")]
    pub worktree: Box<str>,
    #[serde(skip_serializing_if = "str::is_empty")]
    pub worktree_name: Box<str>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub carry: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub packages: Vec<Box<str>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mcp_servers: Vec<super::start_packages::Server>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config: Option<serde_json::Map<String, Value>>,
}

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct FirstImage {
    pub name: Box<str>,
    #[serde(serialize_with = "encode_image", deserialize_with = "decode_image")]
    pub data: std::sync::Arc<Vec<u8>>,
}

fn decode_image<'de, D: serde::Deserializer<'de>>(d: D) -> Result<std::sync::Arc<Vec<u8>>, D::Error> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    STANDARD.decode(String::deserialize(d)?)
        .map(std::sync::Arc::new).map_err(serde::de::Error::custom)
}

impl std::fmt::Debug for FirstImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FirstImage").field("bytes", &self.data.len()).finish()
    }
}

fn encode_image<S: serde::Serializer>(bytes: &std::sync::Arc<Vec<u8>>, s: S) -> Result<S::Ok, S::Error> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    s.serialize_str(&STANDARD.encode(bytes.as_slice()))
}

#[derive(serde::Deserialize, serde::Serialize, Clone, Debug, PartialEq, Eq)]
pub struct StartOptions {
    pub directory: Box<str>,
    pub harness: Box<str>,
    pub mode: Box<str>,
}

/// An agent conversation that a new chat can continue.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct PastChat {
    pub id: Box<str>,
    pub title: Box<str>,
    pub cwd: Box<str>,
}

impl Start {
    pub fn set_choice(&mut self, id: &str, value: &str) {
        self.config.get_or_insert_default().insert(id.into(), value.into());
    }

    pub fn assign_id(&mut self) -> Result<(), Error> {
        if self.id.is_empty() {
            let id = new_id().map_err(|_| ErrorKind::Storage)?;
            self.id = format!("session-{}", id_hex(id)).into_boxed_str();
        }
        Ok(())
    }

    pub fn provisional(&self, node: &str) -> SessionRow {
        SessionRow {
            id: self.id.clone(),
            node_id: node.into(),
            directory: self.directory.clone(),
            harness: self.harness.clone(),
            mode: self.mode.clone(),
            transport: self.transport.clone(),
            name: if self.transport.as_ref() == "terminal" {
                "New terminal"
            } else {
                "New chat"
            }
            .into(),
            conversation_state: "starting".into(),
            launch_step: LaunchStep::Pending,
            ..SessionRow::default()
        }
    }

    pub fn first_row(&self) -> Option<Row> {
        if self.first_message.trim().is_empty() && self.first_images.is_empty() {
            return None;
        }
        Some(Row {
            id: 1,
            kind: Kind::User,
            text: self.first_message.trim().into(),
            initial_prompt: true,
            attachments: self.first_images.iter().map(|file| Attachment {
                sha: "".into(),
                name: file.name.rsplit(['/', '\\']).next().unwrap_or_default()
                    .chars().filter(|c| !c.is_control()).take(120).collect::<String>().into(),
                size: None,
                file: false,
            }).collect(),
            ..Row::default()
        })
    }
}

impl Start {
    pub fn intent_id(&self) -> Option<crate::intents::Id> {
        crate::intents::parse_id(self.id.strip_prefix("session-")?)
    }
}

// The worker saves the list itself; the web client read it inside the agent's whole update.
fn snapshot_commands(saved: &Value) -> Vec<Command> {
    saved.as_array().or_else(|| saved["availableCommands"].as_array()).map(|rows| crate::conversation::offered_commands(rows)).unwrap_or_default()
}

#[test]
fn a_saved_agent_snapshot_lists_its_commands_in_either_shape() {
    let list = serde_json::json!([{"name": "review", "description": "Review a change", "input": {"hint": "branch"}}]);
    for saved in [list.clone(), serde_json::json!({"availableCommands": list})] {
        let commands = snapshot_commands(&saved);
        assert_eq!((&*commands[0].name, &*commands[0].argument), ("/review", "branch"));
    }
    assert!(snapshot_commands(&Value::Null).is_empty());
}

impl Client {
    /// What the agent runs with in the chat `session`, or without one what it last offered in this folder.
    pub fn start_options(&mut self, owner: &str, target: &StartOptions, session: &str) -> Result<(Vec<ConfigSetting>, Vec<Command>), Error> {
        use super::query_value;
        let path = format!("/api/agent-snapshot?owner={}&definition_root={}&harness={}&mode={}&model_fallback=1&session={}",
            query_value(owner), query_value(&target.directory), query_value(&target.harness), query_value(&target.mode), query_value(session));
        let snapshot: Value = decode(self.read(&path, None, Timeout::Default)?)?;
        Ok((crate::chat_config::resolve_config_options(&snapshot["config"], &Value::Null, None), snapshot_commands(&snapshot["commands"])))
    }

    /// The files Git tracks in a folder.
    pub fn project_files(&mut self, node: &str, directory: &str) -> Result<Vec<Box<str>>, Error> {
        #[derive(Deserialize)]
        struct Page { files: Option<Vec<Box<str>>> }
        let page: Page = decode(self.read(&format!("/api/projects/files?directory={}", super::query_value(directory)), Some(node), Timeout::Default)?)?;
        Ok(page.files.unwrap_or_default())
    }

    /// The agent's earlier conversations in this folder, newest first.
    pub fn past_chats(&mut self, node: &str, target: &StartOptions) -> Result<Vec<PastChat>, Error> {
        use super::query_value;
        #[derive(Deserialize)]
        struct Page { sessions: Option<Vec<PastChat>> }
        let path = format!("/api/agent-sessions?directory={}&harness={}&mode={}", query_value(&target.directory), query_value(&target.harness), query_value(&target.mode));
        let page: Page = decode(self.read(&path, Some(node), Timeout::Default)?)?;
        Ok(page.sessions.unwrap_or_default())
    }

    pub fn browse_folders(&mut self, node: &str, path: &str) -> Result<FolderPage, Error> {
        let path = format!("/api/folders?path={}&view=summary", super::query_value(path));
        decode(self.read(&path, Some(node), Timeout::Minute)?)
    }

    pub fn start_project(&mut self, node: &str, directory: &str) -> Result<Option<Project>, Error> {
        let path = format!("/api/folders?path={}&view=project", super::query_value(directory));
        let page: FolderPage = decode(self.read(&path, Some(node), Timeout::Minute)?)?;
        Ok(page.row)
    }

    pub fn create_start_folder(
        &mut self,
        node: &str,
        parent: &str,
        name: &str,
    ) -> Result<FolderPage, Error> {
        #[derive(Deserialize)]
        struct Created {
            path: Box<str>,
        }
        let input = serde_json::json!({"parent": parent, "name": name}).to_string();
        let created: Created = decode(self.request(
            Method::POST,
            "/api/folders",
            Some(input.as_bytes()),
            Options {
                node: Some(node),
                timeout: Some(Timeout::Default.duration()),
                ..Options::default()
            },
        )?)?;
        self.browse_folders(node, &created.path)
    }

    pub fn found_folders(&mut self, node: &str) -> Result<Vec<Project>, Error> {
        Ok(decode::<Option<Vec<Project>>>(self.read(
            "/api/folders/found?view=summary",
            Some(node),
            Timeout::Minute,
        )?)?
        .unwrap_or_default())
    }

    pub fn start_identities(&mut self) -> Result<Vec<GitIdentity>, Error> {
        Ok(self.git_identities()?.identities.unwrap_or_default())
    }

    pub fn retry_start_session(&mut self, node: &str, input: &Start) -> Result<SessionRow, Error> {
        if input.intent_id().is_none() {
            return Err(ErrorKind::InvalidResponse.into());
        }
        let reply = self.read(&format!("/api/sessions/{}", input.id), Some(node), Timeout::Default);
        match reply {
            Ok(body) => {
                let mut row = SessionRow::from(decode::<Session>(body)?);
                if row.id != input.id || row.transport != input.transport
                    || (!matches!(node, "" | "local") && !row.node_id.is_empty() && row.node_id.as_ref() != node)
                {
                    return Err(ErrorKind::InvalidResponse.into());
                }
                if row.node_id.is_empty() {
                    row.node_id = node.into();
                }
                Ok(row)
            }
            // Session detail returns 404 when the assigned session is absent. The start
            // route claims this same session ID, including across concurrent requests.
            Err(error) if error.kind == ErrorKind::NeedsUpdate => self.start_session(node, input),
            Err(error) => Err(error),
        }
    }

    pub fn start_session(&mut self, node: &str, input: &Start) -> Result<SessionRow, Error> {
        let key = input.intent_id().map(id_hex).ok_or(ErrorKind::InvalidResponse)?;
        if !input.first_images.is_empty() && (input.transport.as_ref() != "acp" || input.first_images.len() > 32
            || input.first_images.iter().any(|file| file.data.is_empty())
            || input.first_images.iter().map(|file| file.data.len() as u64).sum::<u64>() > crate::images::ATTACHMENT_LIMIT) {
            return Err(ErrorKind::InvalidResponse.into());
        }
        let bytes = serde_json::to_vec(input).map_err(|_| ErrorKind::InvalidResponse)?;
        let result = self.request(
            Method::POST,
            "/api/sessions",
            Some(&bytes),
            Options {
                node: Some(node),
                timeout: Some(Timeout::Long.duration()),
                idempotency_key: Some(&key),
                ..Options::default()
            },
        );
        match result {
            Ok(body) => {
                let mut row = SessionRow::from(decode::<Session>(body)?);
                if row.id != input.id {
                    return Err(ErrorKind::InvalidResponse.into());
                }
                if row.node_id.is_empty() {
                    row.node_id = node.into();
                }
                Ok(row)
            }
            Err(error) if matches!(error.kind, ErrorKind::Unreachable | ErrorKind::Status(409)) => {
                match self.session_row(Some(node), &input.id) {
                    Ok(Some(mut row))
                        if row.transport == input.transport
                            && (input.transport.as_ref() == "acp" || row.running) =>
                    {
                        if row.node_id.is_empty() {
                            row.node_id = node.into();
                        }
                        Ok(row)
                    }
                    _ => Err(error),
                }
            }
            Err(error) => Err(error),
        }
    }
}
