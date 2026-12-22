#[cfg(any(target_os = "macos", target_os = "ios"))]
use crate::apple::usage_calendar;
#[cfg(target_os = "linux")]
#[path = "usage_calendar_linux.rs"]
mod usage_calendar;
use app_core::client::{Client, Error, ErrorKind};
use app_core::conversation::{valid_id, Kind as RowKind, Row};
use app_core::markdown::{Block, Markdown, Span};
use app_core::readers::problems;
use app_core::readers::{
    crew as crew_read, machines as machine_read, settings as settings_read, system_actions, system_panes, threads,
};
use app_core::readers::project::{Target, snapshots::{SnapshotAction, SnapshotReply}};
use app_core::readers::system_actions::MutationKind;
use app_ui::Route;
use app_ui::shell::project::{Action as ProjectAction, Details, Reply as ProjectReply};
use app_ui::{crew, settings, system};
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, PartialEq, Eq)]
pub(super) enum Page {
    Usage,
    Machines,
    Machine(Box<str>),
    Settings,
    Pane(settings::Pane),
    Problems(problems::Query),
    Project(Target),
    Crew,
    CrewEditor,
    Thread(Box<str>, Option<Box<str>>),
}

impl Page {
    pub fn from_route(route: &Route) -> Option<Self> {
        Some(match route {
            Route::System { anchor, query } => match anchor.as_deref() {
                None | Some("usage") => Self::Usage,
                Some("machines") => Self::Machines,
                Some("problems") => Self::Problems(system::problems::query_for(query)),
                Some(anchor) => {
                    settings::Pane::from_anchor(anchor).map_or(Self::Settings, Self::Pane)
                }
            },
            Route::Machine { id } => Self::Machine(id.clone()),
            Route::Project { machine, folder, .. } => Self::Project(Target { machine: machine.clone(), directory: folder.clone() }),
            Route::CrewAgent { .. } | Route::CrewEdit { .. } => Self::CrewEditor,
            Route::Agents | Route::Crew { .. } | Route::NewThread { .. } => {
                Self::Crew
            }
            Route::Thread { id, context } => Self::Thread(id.clone(), context.clone()),
            _ => return None,
        })
    }
}

pub(super) enum Data {
    MovePreview(app_core::readers::session_actions::MovePreview),
    Usage(system::UsageReport),
    Machines(Vec<system::Machine>),
    MachineUpdate(Box<str>, Result<machine_read::UpdateStatus, Error>),
    MachinePoll(Box<str>, Result<machine_read::UpdateStatus, Error>, Option<Box<str>>),
    WorktreesChanged(Box<str>, Result<Vec<system::Machine>, Error>),
    Settings(Option<Vec<settings::Agent>>, Option<settings::Network>),
    PaneNeedsUpdate(settings::Pane),
    Defaults(Result<settings_read::AgentDefaults, Error>),
    DefaultChanged(Result<settings_read::AgentDefaults, Error>),
    Git(Vec<settings::GitIdentity>),
    GitImportChoices(Result<Vec<system_panes::GitImportCandidate>, Error>),
    GitHubAttached(Box<str>),
    SharedAgents(Result<Vec<(Box<str>, app_core::readers::agents::SharedSignIn)>, Error>),
    Connections(Vec<settings::Connection>),
    Omp(Result<Vec<settings::OmpSetting>, Error>),
    OmpChanged(Box<str>, Result<(), Error>),
    OmpModels(Result<system_panes::OmpCatalog, Error>),
    Memory(Result<Vec<settings::Fact>, Error>),
    MemoryChanged(Box<str>, Result<(), Error>),
    Crew(Vec<crew::Agent>, Vec<crew::Thread>),
    CrewUnavailable,
    Thread(Box<str>, Option<crew::Context>, CrewFeed),
    ThreadAnswered(threads::ThreadAnswer, Result<(), Error>),
    ThreadProgress(Box<str>, Box<str>, Result<Option<threads::Progress>, Error>),
    ReceiptFactChanged(Box<str>, Result<(), Error>),
    ThreadError(Box<str>, Error),
    Login(Option<settings::Login>),
    LoginChecked(settings::AgentTarget, Box<str>, Result<settings::Login, Error>),
    Public(settings::PublicAction, Result<system_actions::PublicReport, Error>),
    Problems(problems::Query, Result<problems::Response, Error>),
    ProblemChanged(Box<str>, Result<problems::Issue, Error>),
    ConnectionStarted(Result<system_panes::McpLogin, Error>),
    ConnectionStatus(Box<str>, Result<system_panes::McpLoginState, Error>),
    SecretSaved(Option<Error>),
    CrewSaved(Option<Box<str>>, crew::Agent),
    CrewRetired(Box<str>),
    Wakes(Vec<crew_read::Wake>),
    WakeSaved(crew_read::Wake),
    WakeDeleted(Box<str>),
    WakeRan(crew_read::WakeRun, Result<(), Error>),
    CrewConnections(Result<Vec<system_panes::Connection>, Error>),
    CrewConnectors(Result<crew::Agent, Error>),
    ThreadDeleted(Box<str>, Result<(), Error>),
    CrewHarness(Box<str>, &'static str, Result<threads::Thread, Error>),
    Project(Target, Result<ProjectReply, Error>, &'static str),
    SignedOut,
}

pub(super) struct CrewFeed {
    pub rows: Vec<Row>,
    pub asks: Vec<app_core::store::Request>,
    pub activity: Option<crew::TurnActivity>,
}

#[derive(Clone)]
pub(super) enum MutationOutcome {
    Clean(Box<str>),
    Pack(Target),
    Resolve(Target, Box<str>),
    SignOutEverywhere,
}

pub(super) enum Request {
    Read(Option<Page>),
    CheckRemoval(Box<Request>),
    TrackedMutation { request: Box<Request>, outcome: MutationOutcome, id: Box<str> },
    CheckMutation(MutationOutcome, Box<str>),
    Settings(settings::Action),
    ConnectionStatus(Box<str>),
    Problems(system::problems::Action),
    LoginStatus(settings::AgentTarget, Box<str>, Option<settings::GitHubLoginPurpose>),
    ChangePeer(Box<str>, bool),
    Machine(system::MachineAction),
    MachinePoll(Box<str>),
    SaveAgent(crew::Draft),
    RetireAgent(Box<str>),
    SaveWake(crew_read::WakeDraft),
    DeleteWake(Box<str>, u64),
    RunWake(crew_read::WakeRun),
    CrewConnections,
    CrewConnectors { agent: Box<str>, rev: u64, ids: Vec<Box<str>> },
    DeleteThread(Box<str>),
    AnswerThread(threads::ThreadAnswer),
    ThreadProgress(Box<str>, Box<str>),
    ChangeReceiptFact(Box<str>, settings::MemoryChange),
    CrewHarness { thread: Box<str>, rev: u64, harness: &'static str },
    Project(Target, ProjectAction),
    MovePreview(app_core::store::SessionRow, Vec<app_core::store::Gateway>),
}

impl Request {
    pub fn failure(&self) -> &'static str {
        use settings::Action;
        match self {
            Self::Read(_) => "Couldn't load the gateway view",
            Self::MovePreview(..) => "Couldn't check the destination checkout",
            Self::CheckRemoval(_) => "Couldn't verify the removal",
            Self::TrackedMutation { request, .. } => request.failure(),
            Self::CheckMutation(..) => "Couldn't verify the outcome",
            Self::ConnectionStatus(_) => "Couldn't check the connection",
            Self::Problems(system::problems::Action::Read(_)) => "Couldn't load problems",
            Self::Problems(system::problems::Action::Change(..)) => "Couldn't update the issue",
            Self::LoginStatus(..) | Self::Settings(Action::CheckAgents) => "Couldn't check agent sign-ins",
            Self::Settings(Action::Start(..) | Action::Paste(..) | Action::Cancel(..)) => "Couldn't update the agent sign-in",
            Self::Settings(Action::SignOut | Action::SignOutEverywhere | Action::AgentSignOut(_)) => "Couldn't sign out",
            Self::Settings(Action::Public(_)) => "Couldn't update Public access",
            Self::Settings(Action::Sharing(_)) => "Couldn't update Tailscale sharing",
            Self::Settings(Action::Pane(action)) => match action {
                settings::PaneAction::Omp(..) | settings::PaneAction::ReadOmp | settings::PaneAction::ReadOmpModels => "Couldn't update Oh My Pi settings",
                settings::PaneAction::Memory(..) | settings::PaneAction::ReadMemory => "Couldn't update memory",
                settings::PaneAction::CreateGit { .. } | settings::PaneAction::DefaultGit(_) | settings::PaneAction::DeleteGit(_)
                | settings::PaneAction::DisconnectGitHub(_) | settings::PaneAction::GitEmail(..)
                | settings::PaneAction::GitHubStart { .. } | settings::PaneAction::GitHubAttach { .. } | settings::PaneAction::GitHubCreate(_) => "Couldn't update Git identities",
                _ => "Couldn't update the connection",
            },
            Self::Settings(_) => "Couldn't update settings",
            Self::ChangePeer(_, true) => "Couldn't add the machine",
            Self::ChangePeer(_, false) => "Couldn't remove the machine",
            Self::Machine(system::MachineAction::Update(_)) | Self::MachinePoll(_) => "Couldn't update Agentpack",
            Self::Machine(system::MachineAction::Worktrees(..)) => "Couldn't update the worktrees",
            Self::SaveAgent(_) | Self::RetireAgent(_) => "Couldn't update the Crew agent",
            Self::SaveWake(_) | Self::DeleteWake(..) => "Couldn't update the wake",
            Self::RunWake(_) => "Couldn't run the wake",
            Self::CrewConnections => "Couldn't load MCP access",
            Self::CrewConnectors { .. } => "Couldn't change MCP access",
            Self::DeleteThread(_) => "Couldn't delete thread",
            Self::AnswerThread(_) => "Couldn't send the answer",
            Self::ThreadProgress(..) => "Couldn't load the Crew step",
            Self::ChangeReceiptFact(..) => "Couldn't update this fact",
            Self::CrewHarness { .. } => "Couldn't change coding agent",
            Self::Project(..) => "Couldn't update the project",
        }
    }

    pub fn retry(&self) -> Option<Self> {
        use app_core::readers::{machines::WorktreeAction, project::{apps::AppAction, artifacts::ArtifactAction, packages::PackageAction}};
        use settings::{Action, PaneAction};
        Some(match self {
            Self::Read(page) => Self::Read(page.clone()),
            Self::CheckRemoval(request) => return request.retry(),
            Self::TrackedMutation { outcome, id, .. } | Self::CheckMutation(outcome, id) =>
                Self::CheckMutation(outcome.clone(), id.clone()),
            Self::LoginStatus(target, id, identity) => Self::LoginStatus(target.clone(), id.clone(), identity.clone()),
            Self::ConnectionStatus(id) => Self::ConnectionStatus(id.clone()),
            Self::Problems(system::problems::Action::Read(query)) => {
                Self::Problems(system::problems::Action::Read(query.clone()))
            }
            Self::Settings(action) => Self::Settings(match action {
                Action::SignOut => Action::SignOut,
                Action::CheckAgents => Action::CheckAgents,
                Action::AgentSignOut(target) => return Some(Self::CheckRemoval(Box::new(Self::Settings(Action::AgentSignOut(target.clone()))))),
                Action::Sharing(enabled) => Action::Sharing(*enabled),
                Action::Public(action) => Action::Public(action.clone()),
                Action::ReadDefaults => Action::ReadDefaults,
                Action::ChangeDefault(setting, on) => Action::ChangeDefault(*setting, *on),
                Action::Pane(PaneAction::DefaultGit(id)) => Action::Pane(PaneAction::DefaultGit(id.clone())),
                Action::Pane(PaneAction::DeleteGit(id)) => return Some(Self::CheckRemoval(Box::new(Self::Settings(Action::Pane(PaneAction::DeleteGit(id.clone())))))),
                Action::Pane(PaneAction::DisconnectGitHub(id)) => return Some(Self::CheckRemoval(Box::new(Self::Settings(Action::Pane(PaneAction::DisconnectGitHub(id.clone())))))),
                Action::Pane(PaneAction::RemoveConnection(id)) => return Some(Self::CheckRemoval(Box::new(Self::Settings(Action::Pane(PaneAction::RemoveConnection(id.clone())))))),
                _ => return None,
            }),
            Self::ChangePeer(node, true) => Self::ChangePeer(node.clone(), true),
            Self::ChangePeer(node, false) => Self::CheckRemoval(Box::new(Self::ChangePeer(node.clone(), false))),
            Self::RetireAgent(id) => Self::CheckRemoval(Box::new(Self::RetireAgent(id.clone()))),
            Self::DeleteWake(id, rev) => Self::CheckRemoval(Box::new(Self::DeleteWake(id.clone(), *rev))),
            Self::DeleteThread(id) => Self::CheckRemoval(Box::new(Self::DeleteThread(id.clone()))),
            Self::Machine(system::MachineAction::Worktrees(node, action)) => {
                let action = match action {
                    WorktreeAction::SetFolder(path) => WorktreeAction::SetFolder(path.clone()),
                    WorktreeAction::SetCleanup(policy) => WorktreeAction::SetCleanup(policy),
                    WorktreeAction::Remove { path, .. } | WorktreeAction::CheckRemoval(path) => WorktreeAction::CheckRemoval(path.clone()),
                    _ => return None,
                };
                Self::Machine(system::MachineAction::Worktrees(node.clone(), action))
            }
            Self::CrewHarness { thread, rev, harness } => Self::CrewHarness { thread: thread.clone(), rev: *rev, harness },
            Self::Project(target, action) => Self::Project(target.clone(), match action {
                ProjectAction::Env(change @ app_core::readers::project::EnvChange::Remove(_)) => {
                    return Some(Self::CheckRemoval(Box::new(Self::Project(target.clone(), ProjectAction::Env(change.clone())))));
                }
                ProjectAction::Env(change) => ProjectAction::Env(change.clone()),
                ProjectAction::App(AppAction::Logs { name, directory, run_id }) => ProjectAction::App(AppAction::Logs {
                    name: name.clone(), directory: directory.clone(), run_id: run_id.clone(),
                }),
                ProjectAction::Snapshot(action @ (SnapshotAction::List | SnapshotAction::History(_) | SnapshotAction::Preview { .. })) =>
                    ProjectAction::Snapshot(action.clone()),
                ProjectAction::Snapshot(SnapshotAction::Restore { pack, revision, .. } | SnapshotAction::CheckRestore { pack, revision }) =>
                    ProjectAction::Snapshot(SnapshotAction::CheckRestore { pack: pack.clone(), revision: revision.clone() }),
                ProjectAction::Artifact(ArtifactAction::List) => ProjectAction::Artifact(ArtifactAction::List),
                ProjectAction::Artifact(ArtifactAction::PutBack(id)) => ProjectAction::Artifact(ArtifactAction::PutBack(id.clone())),
                ProjectAction::Artifact(ArtifactAction::ApplyPutBack(review) | ArtifactAction::RetryPutBack(review)) => {
                    ProjectAction::Artifact(ArtifactAction::RetryPutBack(review.clone()))
                }
                ProjectAction::Artifact(ArtifactAction::Move { selection, digest } | ArtifactAction::RetryMove { selection, digest }) => {
                    ProjectAction::Artifact(ArtifactAction::RetryMove { selection: selection.clone(), digest: digest.clone() })
                }
                ProjectAction::Package(PackageAction::Search(query)) => ProjectAction::Package(PackageAction::Search(query.clone())),
                ProjectAction::Package(PackageAction::Remove(id) | PackageAction::RemoveServer(id)) => {
                    let change = if matches!(action, ProjectAction::Package(PackageAction::Remove(_))) {
                        PackageAction::Remove(id.clone())
                    } else { PackageAction::RemoveServer(id.clone()) };
                    return Some(Self::CheckRemoval(Box::new(Self::Project(target.clone(), ProjectAction::Package(change)))));
                }
                ProjectAction::App(AppAction::Edit { name, spec: None }) => {
                    let change = AppAction::Edit { name: name.clone(), spec: None };
                    return Some(Self::CheckRemoval(Box::new(Self::Project(target.clone(), ProjectAction::App(change)))));
                }
                _ => return None,
            }),
            // A lost response cannot tell us whether a create or destructive action committed.
            _ => return None,
        })
    }

    fn mutation_outcome(&self) -> Option<MutationOutcome> {
        Some(match self {
            Self::Machine(system::MachineAction::Worktrees(node, machine_read::WorktreeAction::Clean)) =>
                MutationOutcome::Clean(node.clone()),
            Self::Project(target, ProjectAction::Snapshot(SnapshotAction::MovePack { .. })) =>
                MutationOutcome::Pack(target.clone()),
            Self::Project(target, ProjectAction::Snapshot(SnapshotAction::Resolve { pack, .. })) =>
                MutationOutcome::Resolve(target.clone(), pack.clone()),
            Self::Settings(settings::Action::SignOutEverywhere) => MutationOutcome::SignOutEverywhere,
            _ => return None,
        })
    }

    pub fn replayable(&self) -> Option<(Option<&str>, app_core::intents::SystemChange)> {
        use app_core::intents::SystemChange as Write;
        use machine_read::WorktreeAction;
        use settings::{Action, OmpChange, PaneAction};
        Some(match self {
            Self::Settings(Action::Sharing(on)) => (None, Write::Sharing(*on)),
            Self::Settings(Action::ChangeDefault(setting, on)) => (None, Write::AgentDefault(*setting, *on)),
            Self::Settings(Action::Pane(PaneAction::DefaultGit(id))) => (None, Write::GitDefault(id.clone())),
            Self::Settings(Action::Pane(PaneAction::GitEmail(id, email))) => (None, Write::GitEmail(id.clone(), email.clone())),
            Self::Settings(Action::Pane(PaneAction::Approval { credential, module, grant })) => (None,
                Write::Approval { credential: credential.clone(), module: module.clone(), grant: *grant }),
            Self::Settings(Action::Pane(PaneAction::Omp(key, change))) => {
                let (kind, value) = match change {
                    OmpChange::Reset => (None, "".into()),
                    OmpChange::Toggle(value) => (Some("boolean".into()), value.to_string()),
                    OmpChange::Edit { kind, value } => (Some(kind.clone()), value.clone()),
                };
                (None, Write::Omp { key: key.clone(), kind, value: value.into_boxed_str() })
            }
            Self::ChangePeer(id, true) => (None, Write::AddPeer(id.clone())),
            Self::Machine(system::MachineAction::Worktrees(node, WorktreeAction::SetFolder(folder))) =>
                (Some(node), Write::WorktreeFolder(folder.clone())),
            Self::Machine(system::MachineAction::Worktrees(node, WorktreeAction::SetCleanup(policy))) =>
                (Some(node), Write::WorktreeCleanup((*policy).into())),
            _ => return None,
        })
    }

    pub fn replayable_result(self, client: &mut Client, result: Result<(), Error>) -> Result<Vec<Data>, Error> {
        use settings::{Action, PaneAction};
        Ok(match self {
            Self::Settings(Action::ChangeDefault(..)) => vec![Data::DefaultChanged(result.and_then(|_| client.agent_defaults()))],
            Self::Settings(Action::Pane(PaneAction::Omp(key, _))) => vec![Data::OmpChanged(key, result)],
            Self::Machine(system::MachineAction::Worktrees(node, _)) => {
                let data = result.and_then(|_| machines(client, Some(&node)));
                vec![Data::WorktreesChanged(node, data)]
            }
            request => {
                result?;
                match request {
                    Self::Settings(Action::Sharing(_)) => vec![settings(client, false)?],
                    Self::Settings(Action::Pane(PaneAction::DefaultGit(_) | PaneAction::GitEmail(..))) => vec![git(client)?],
                    Self::Settings(Action::Pane(PaneAction::Approval { .. })) => vec![connections(client)?],
                    Self::ChangePeer(id, true) => collect(client, &Page::Machine(id))?,
                    _ => return Err(ErrorKind::InvalidResponse.into()),
                }
            }
        })
    }

    pub fn receipt_target(&self) -> Option<(MutationKind, Option<Box<str>>)> {
        let outcome = self.mutation_outcome()?;
        let (kind, node) = outcome.target();
        Some((kind, node.map(Box::from)))
    }

    pub fn prepare(&mut self, client: &mut Client, receipt: Option<Box<str>>) -> Result<Option<Data>, Error> {
        if let Some(outcome) = self.mutation_outcome() {
            let id = match receipt { Some(id) => id, None => system_actions::mutation_id()? };
            let request = Box::new(std::mem::replace(self, Self::Read(None)));
            *self = Self::TrackedMutation { request, outcome, id };
        }
        if let Self::Project(target, ProjectAction::Artifact(action)) = self {
            if let app_core::readers::project::artifacts::ArtifactAction::PutBack(receipt) = action {
                match client.preview_put_back(target, receipt) {
                    Ok(review) => *action = app_core::readers::project::artifacts::ArtifactAction::ApplyPutBack(review),
                    Err(error) => return Ok(Some(Data::Project(target.clone(), Err(error), "Couldn't update local items"))),
                }
            }
        }
        Ok(None)
    }

    pub fn preparation_failed(self, client: &mut Client, error: Error) -> Result<Vec<Data>, Error> {
        match self.mutation_outcome() {
            Some(outcome) => outcome.apply(client, Err(error)),
            None => Err(error),
        }
    }

    pub fn run(self, client: &mut Client) -> Result<Vec<Data>, Error> {
        self.run_with_receipt(client, None)
    }

    fn run_with_receipt(self, client: &mut Client, receipt: Option<&str>) -> Result<Vec<Data>, Error> {
        use system_actions::AgentLogin;
        use system_panes::GitHubLogin;
        let rows = match self {
            Self::CheckRemoval(request) => return request.check_removal(client),
            Self::TrackedMutation { request, id, .. } => return request.run_with_receipt(client, Some(&id)),
            Self::CheckMutation(outcome, id) => return outcome.read(client, &id),
            Self::ThreadProgress(id, turn) => {
                let update = client.crew_progress(&id);
                vec![Data::ThreadProgress(id, turn, update)]
            }
            Self::ChangeReceiptFact(id, change) => {
                let result = change_memory(client, &id, &change);
                vec![Data::ReceiptFactChanged(id, result)]
            }
            Self::Read(page) => {
                return page
                    .as_ref()
                    .map_or_else(|| Ok(Vec::new()), |page| collect(client, page))
            }
            Self::Problems(action) => match action {
                system::problems::Action::Read(query) => {
                    let result = client.problems(&query);
                    vec![Data::Problems(query, result)]
                }
                system::problems::Action::Change(id, change) => {
                    let result = client.change_problem(&id, &change);
                    vec![Data::ProblemChanged(id, result)]
                }
            },
            Self::ConnectionStatus(id) => {
                let result = client.mcp_login_state(&id);
                vec![Data::ConnectionStatus(id, result)]
            }
            Self::MovePreview(row, peers) => vec![Data::MovePreview(client.session_move_preview(row, peers))],
            Self::Project(target, action) => match action {
                ProjectAction::Env(change) => {
                    let details = client.change_project_env(&target, &change)
                        .and_then(|_| project(client, &target)).map(|details| ProjectReply::Details(details, true));
                    vec![Data::Project(target, details, "Couldn't save project variable")]
                }
                ProjectAction::App(action) => {
                    let reply = client.project_app_action(&target, action).map(ProjectReply::App);
                    vec![Data::Project(target, reply, "Couldn't update the project app")]
                }
                ProjectAction::OpenApp(_) => return Err(ErrorKind::InvalidResponse.into()),
                ProjectAction::Package(action) => {
                    let reply = client.project_package_action(&target, action).map(ProjectReply::Package);
                    vec![Data::Project(target, reply, "Couldn't update project packages")]
                }
                ProjectAction::Artifact(action) => {
                    let reply = client.project_artifacts(&target, action).map(ProjectReply::Artifact);
                    vec![Data::Project(target, reply, "Couldn't update local items")]
                }
                ProjectAction::Snapshot(action) => {
                    let reply = client.project_snapshots_with_receipt(&target, action, receipt);
                    return snapshot_result(client, target, reply);
                }
            },
            Self::LoginStatus(target, id, github_identity) => {
                let result = if github_identity.is_some() {
                    client.github_identity_login(GitHubLogin::Status(&id))
                } else {
                    client.agent_login(&target.harness, target.node.as_deref(), AgentLogin::Status(&id))
                };
                if matches!(&result, Err(error) if error.kind == ErrorKind::SignedOut) {
                    return Err(ErrorKind::SignedOut.into());
                }
                let checked = result.and_then(|step| {
                    let mut login = login_step(target.clone(), step.ok_or(ErrorKind::InvalidResponse)?, github_identity);
                    if login.github_identity.is_some() && login.state == settings::LoginState::Done {
                        login.github_account = Some(client.github_identity_profile(&id)?);
                    }
                    Ok(login)
                });
                vec![Data::LoginChecked(target, id, checked)]
            }
            Self::ChangePeer(id, add) => {
                if add { client.add_removed_peer(&id)?; } else { client.remove_peer(&id)?; }
                collect(client, &Page::Machine(id))?
            }
            Self::Machine(system::MachineAction::Update(id)) => {
                let result = client.start_machine_update(&id);
                vec![Data::MachineUpdate(id, result)]
            }
            Self::Machine(system::MachineAction::Worktrees(id, action)) => {
                let result = client.change_worktrees_with_receipt(&id, action, receipt).and_then(|_| machines(client, Some(&id)));
                vec![Data::WorktreesChanged(id, result)]
            }
            Self::MachinePoll(id) => {
                let state = client.machine_update(&id);
                let version = if state.as_ref().is_ok_and(|status| status.state.as_ref() != "running") {
                    client.machine_info(Some(&id), true).ok().map(|info| info.version)
                } else { None };
                vec![Data::MachinePoll(id, state, version)]
            }
            Self::CrewHarness { thread, rev, harness } => {
                let result = client.set_crew_thread_harness(&thread, rev, harness);
                vec![Data::CrewHarness(thread, harness, result)]
            }
            Self::SaveAgent(draft) => {
                let row = client.save_crew_agent(&system_panes::AgentDraft {
                    id: draft.id.as_deref(),
                    rev: draft.rev,
                    name: &draft.name,
                    job: &draft.job,
                    instructions: &draft.instructions,
                    builds: match draft.builds {
                        crew::Builds::Never => "never",
                        crew::Builds::Ask => "ask",
                        crew::Builds::Auto => "auto",
                    },
                    builds_max: draft.builds_max.trim().parse().map_err(|_| ErrorKind::InvalidResponse)?,
                    harness: &draft.harness,
                    model: &draft.model,
                })?;
                vec![Data::CrewSaved(draft.id, crew_agent(row))]
            }
            Self::RetireAgent(id) => {
                client.retire_crew_agent(&id)?;
                vec![Data::CrewRetired(id)]
            }
            Self::SaveWake(draft) => vec![Data::WakeSaved(client.save_crew_wake(&draft)?)],
            Self::RunWake(mut run) => {
                let result = client.run_crew_wake(&mut run);
                vec![Data::WakeRan(run, result)]
            }
            Self::CrewConnections => vec![crew_connections(client)],
            Self::CrewConnectors { agent, rev, ids } => {
                vec![Data::CrewConnectors(client.set_crew_connectors(&agent, rev, &ids).map(crew_agent))]
            }
            Self::AnswerThread(mut answer) => {
                let result = client.answer_crew_thread(&mut answer);
                vec![Data::ThreadAnswered(answer, result)]
            }
            Self::DeleteThread(id) => {
                let result = client.delete_crew_thread(&id);
                vec![Data::ThreadDeleted(id, result)]
            }
            Self::DeleteWake(id, rev) => {
                client.delete_crew_wake(&id, rev)?;
                vec![Data::WakeDeleted(id)]
            }
            Self::Settings(action) => match action {
                settings::Action::SignOut => {
                    client.sign_out()?;
                    vec![Data::SignedOut]
                }
                settings::Action::SignOutEverywhere => {
                    client.sign_out_everywhere_with_receipt(receipt)?;
                    vec![Data::SignedOut]
                }
                settings::Action::Start(target, method) => {
                    let step = client.agent_login(
                        &target.harness,
                        target.node.as_deref(),
                        AgentLogin::Start(&method),
                    )?;
                    vec![login_data(target, step)]
                }
                settings::Action::Paste(target, id, input) => {
                    let step = client.agent_login(
                        &target.harness,
                        target.node.as_deref(),
                        AgentLogin::Submit(&id, &input),
                    )?;
                    vec![login_data(target, step)]
                }
                settings::Action::Cancel(target, id) => {
                    if target.harness.as_ref() == "github" && target.node.is_none() {
                        client.github_identity_login(GitHubLogin::Cancel(&id))?;
                    } else {
                        client.agent_login(&target.harness, target.node.as_deref(), AgentLogin::Cancel(&id))?;
                    }
                    vec![Data::Login(None)]
                }
                settings::Action::CheckAgents => vec![settings(client, true)?, shared_agents(client)],
                settings::Action::ReadDefaults => vec![Data::Defaults(client.agent_defaults())],
                settings::Action::CheckLogin => return Err(ErrorKind::InvalidResponse.into()),
                settings::Action::ChangeDefault(setting, on) => {
                    vec![Data::DefaultChanged(client.change_agent_default(setting, on))]
                }
                settings::Action::AgentSignOut(target) => {
                    client.agent_login(
                        &target.harness,
                        target.node.as_deref(),
                        AgentLogin::SignOut,
                    )?;
                    vec![settings(client, true)?, shared_agents(client)]
                }
                settings::Action::Sharing(enabled) => {
                    client.change_sharing(enabled)?;
                    vec![settings(client, false)?]
                }
                settings::Action::Public(action) => {
                    let report = client.change_public(action.change());
                    vec![Data::Public(action, report)]
                }
                settings::Action::Pane(action) => match action {
                    settings::PaneAction::Memory(id, change) => {
                        let result = change_memory(client, &id, &change);
                        vec![Data::MemoryChanged(id, result)]
                    }
                    settings::PaneAction::ReadMemory => vec![Data::Memory(memory(client))],
                    settings::PaneAction::Omp(key, change) => {
                        let (kind, value) = match &change {
                            settings::OmpChange::Reset => (None, ""),
                            settings::OmpChange::Toggle(value) => {
                                (Some("boolean"), if *value { "true" } else { "false" })
                            }
                            settings::OmpChange::Edit { kind, value } => {
                                (Some(kind.as_ref()), value.as_ref())
                            }
                        };
                        let result = client.edit_omp(&key, kind, value);
                        vec![Data::OmpChanged(key, result)]
                    }
                    settings::PaneAction::ReadOmp => vec![Data::Omp(omp(client))],
                    settings::PaneAction::ReadOmpModels => vec![Data::OmpModels(client.omp_models())],
                    settings::PaneAction::OmpSignIn(_) => return Err(ErrorKind::InvalidResponse.into()),
                    settings::PaneAction::CreateGit { label, name, email } => {
                        client.create_git_identity(&label, &name, &email)?;
                        vec![git(client)?]
                    }
                    settings::PaneAction::DefaultGit(id) => {
                        client.default_git_identity(&id)?;
                        vec![git(client)?]
                    }
                    settings::PaneAction::DeleteGit(id) => {
                        client.delete_git_identity(&id)?;
                        vec![git(client)?]
                    }
                    settings::PaneAction::DisconnectGitHub(id) => {
                        client.disconnect_github_identity(&id)?;
                        vec![git(client)?]
                    }
                    settings::PaneAction::GitEmail(id, email) => {
                        client.update_git_identity_email(&id, &email)?;
                        vec![git(client)?]
                    }
                    settings::PaneAction::GitHubStart { target: purpose, scopes } => {
                        let target = settings::AgentTarget { harness: "github".into(), node: None };
                        let step = client.github_identity_login(GitHubLogin::Start(&scopes))?
                            .ok_or(ErrorKind::InvalidResponse)?;
                        vec![Data::Login(Some(login_step(target, step, Some(purpose))))]
                    }
                    settings::PaneAction::GitHubAttach { identity, login } => {
                        client.attach_github_identity(&identity, &login)?;
                        vec![Data::GitHubAttached(login), git(client)?]
                    }
                    settings::PaneAction::GitHubCreate(draft) => {
                        client.create_github_identity(&draft)?;
                        vec![Data::GitHubAttached(draft.login), git(client)?]
                    }
                    settings::PaneAction::ScanGit => vec![Data::GitImportChoices(client.git_import_candidates())],
                    settings::PaneAction::ImportGit(rows) => {
                        client.import_git_identities(&rows)?;
                        vec![git(client)?]
                    }
                    settings::PaneAction::Connect { address, label } => {
                        vec![Data::ConnectionStarted(client.start_mcp_login(&address, &label, "/settings/connections"))]
                    }
                    settings::PaneAction::StopConnectionWait => return Err(ErrorKind::InvalidResponse.into()),
                    settings::PaneAction::SaveSecret { id, kind, address, label, values, share } => {
                        use system_panes::{AGENT_APPROVAL, SecretKind};
                        if share && (kind != SecretKind::Variable || values.iter().any(|(name, _)| !system_panes::can_share_with_agents(name.trim()))) {
                            return Err(ErrorKind::InvalidResponse.into());
                        }
                        if id.is_none() && kind == SecretKind::Variable && client.connections()?.credentials.unwrap_or_default().iter()
                            .any(|row| row.kind.as_ref() == "env" && row.label.as_ref() == label.trim())
                        {
                            return Err(ErrorKind::Status(409).into());
                        }
                        let added = client.save_secret(id.as_deref(), kind, &address, &label, &values)?;
                        let error = if share && id.is_none() { client.change_connection_approval(&added.id, AGENT_APPROVAL, true).err() } else { None };
                        vec![Data::SecretSaved(error)]
                    }
                    settings::PaneAction::Approval { credential, module, grant } => {
                        client.change_connection_approval(&credential, &module, grant)?;
                        vec![connections(client)?]
                    }
                    settings::PaneAction::RemoveConnection(id) => {
                        client.remove_connection(&id)?;
                        vec![connections(client)?]
                    }
                },
                settings::Action::OpenLogin(_)
                | settings::Action::Notifications(_)
                | settings::Action::NotificationEvent(..)
                | settings::Action::SystemNotificationEvent(..)
                | settings::Action::TestNotification => {
                    return Err(ErrorKind::InvalidResponse.into());
                }
            },
        };
        Ok(rows)
    }
}

impl MutationOutcome {
    fn target(&self) -> (MutationKind, Option<&str>) {
        match self {
            Self::Clean(node) => (MutationKind::Clean, Some(node)),
            Self::Pack(target) => (MutationKind::Pack, Some(&target.machine)),
            Self::Resolve(target, _) => (MutationKind::Resolve, Some(&target.machine)),
            Self::SignOutEverywhere => (MutationKind::SignOutEverywhere, None),
        }
    }

    fn read(self, client: &mut Client, id: &str) -> Result<Vec<Data>, Error> {
        let (kind, node) = self.target();
        let result = client.check_mutation(kind, node, id);
        self.apply(client, result)
    }

    fn apply(self, client: &mut Client, result: Result<(), Error>) -> Result<Vec<Data>, Error> {
        match self {
            Self::Clean(node) => {
                let result = result.and_then(|_| machines(client, Some(&node)));
                Ok(vec![Data::WorktreesChanged(node, result)])
            }
            Self::Pack(target) => snapshot_result(client, target, result.map(|_| SnapshotReply::Restored)),
            Self::Resolve(target, pack) => {
                let reply = result.and_then(|_| client.project_snapshots(&target, SnapshotAction::History(pack)));
                snapshot_result(client, target, reply)
            }
            Self::SignOutEverywhere => result.map(|_| vec![Data::SignedOut]),
        }
    }
}

fn snapshot_result(client: &mut Client, target: Target, reply: Result<SnapshotReply, Error>) -> Result<Vec<Data>, Error> {
    let restored = matches!(reply, Ok(SnapshotReply::Restored));
    let mut data = vec![Data::Project(target.clone(), reply.map(ProjectReply::Snapshot), "Couldn't update snapshots")];
    if restored {
        data.extend(collect(client, &Page::Project(target))?);
    }
    Ok(data)
}

impl Request {
    fn check_removal(self, client: &mut Client) -> Result<Vec<Data>, Error> {
        use app_core::readers::project::{EnvChange, apps::{AppAction, AppReply}, packages::{PackageAction, PackageReply}};
        use settings::{Action, PaneAction};

        match self {
            Self::ChangePeer(id, false) => {
                if !client.removed_peers()?.iter().any(|peer| peer.id == id) {
                    return Err(ErrorKind::ReviewRequired.into());
                }
                collect(client, &Page::Machine(id))
            }
            Self::RetireAgent(id) => {
                let rows = client.crew_agents()?.agents.ok_or(ErrorKind::InvalidResponse)?;
                if !rows.iter().any(|agent| agent.id == id && agent.retired_at.is_some()) {
                    return Err(ErrorKind::ReviewRequired.into());
                }
                Ok(vec![Data::CrewRetired(id)])
            }
            Self::DeleteWake(id, _) => {
                let rows = client.crew_wakes()?.wakes.ok_or(ErrorKind::InvalidResponse)?;
                if rows.iter().any(|wake| wake.id == id) {
                    return Err(ErrorKind::ReviewRequired.into());
                }
                Ok(vec![Data::WakeDeleted(id)])
            }
            Self::DeleteThread(id) => {
                let result = (|| {
                    let rows = client.crew_threads()?.threads.ok_or(ErrorKind::InvalidResponse)?;
                    if !rows.iter().any(|thread| thread.id == id && thread.archived_at.is_some()) {
                        return Err(ErrorKind::ReviewRequired.into());
                    }
                    Ok(())
                })();
                Ok(vec![Data::ThreadDeleted(id, result)])
            }
            Self::Settings(Action::AgentSignOut(target)) => {
                let rows = client.agents(target.node.as_deref(), true)?;
                let row = rows.iter().find(|row| row.harness == target.harness && row.installed && !row.check_required && row.error.is_none())
                    .ok_or(ErrorKind::InvalidResponse)?;
                if row.signed_in { return Err(ErrorKind::ReviewRequired.into()); }
                Ok(vec![settings(client, false)?, shared_agents(client)])
            }
            Self::Project(target, ProjectAction::Package(change)) => {
                let result = (|| {
                    let row = client.project(&target)?.ok_or(ErrorKind::InvalidResponse)?;
                    let still_present = match change {
                        PackageAction::Remove(module) => row.packages.as_ref().ok_or(ErrorKind::NeedsUpdate)?.iter().any(|package| package.module == module),
                        PackageAction::RemoveServer(name) => row.mcp.as_ref().ok_or(ErrorKind::NeedsUpdate)?.iter().any(|server| server.name == name),
                        _ => return Err(ErrorKind::InvalidResponse.into()),
                    };
                    if still_present { return Err(ErrorKind::ReviewRequired.into()); }
                    Ok(ProjectReply::Package(PackageReply::Project(Some(row))))
                })();
                Ok(vec![Data::Project(target, result, "Couldn't verify the removal")])
            }
            Self::Project(target, change @ (ProjectAction::App(AppAction::Edit { spec: None, .. }) | ProjectAction::Env(EnvChange::Remove(_)))) => {
                let result = (|| {
                    let rows = client.project_apps(&target)?;
                    if rows.read_only() { return Err(ErrorKind::Unreachable.into()); }
                    match change {
                        ProjectAction::App(AppAction::Edit { name, .. }) => {
                            if rows.apps.iter().any(|app| app.name == name) { return Err(ErrorKind::ReviewRequired.into()); }
                            Ok(ProjectReply::App(AppReply::Changed(rows)))
                        }
                        ProjectAction::Env(EnvChange::Remove(name)) => {
                            if rows.env.iter().any(|entry| entry.name == name) { return Err(ErrorKind::ReviewRequired.into()); }
                            project(client, &target).map(|data| ProjectReply::Details(data, false))
                        }
                        _ => unreachable!(),
                    }
                })();
                Ok(vec![Data::Project(target, result, "Couldn't verify the removal")])
            }
            Self::Settings(Action::Pane(action @ (PaneAction::DeleteGit(_) | PaneAction::DisconnectGitHub(_)))) => {
                let deleting = matches!(&action, PaneAction::DeleteGit(_));
                let (PaneAction::DeleteGit(id) | PaneAction::DisconnectGitHub(id)) = action else { unreachable!() };
                let data = git(client)?;
                if matches!(&data, Data::Git(rows) if rows.iter().any(|row| row.id == id && (deleting || row.github.as_ref().is_some_and(|github| github.connected)))) {
                    return Err(ErrorKind::ReviewRequired.into());
                }
                Ok(vec![data])
            }
            Self::Settings(Action::Pane(PaneAction::RemoveConnection(id))) => {
                let data = connections(client)?;
                if matches!(&data, Data::Connections(rows) if rows.iter().any(|row| row.id == id)) {
                    return Err(ErrorKind::ReviewRequired.into());
                }
                Ok(vec![data])
            }
            _ => Err(ErrorKind::InvalidResponse.into()),
        }
    }
}

pub(super) fn refresh_open(
    client: &mut Client,
    page: &Page,
    topics: app_core::events::Queries,
) -> Result<Vec<Data>, Error> {
    use app_core::events::Queries as Q;
    use settings::Pane;
    if topics == Q::ALL {
        return collect(client, page);
    }
    let affected = match page {
        Page::Usage => Q::USAGE.union(Q::LIMITS),
        Page::Machines | Page::Machine(_) => Q::NODES.union(Q::AGENTS),
        Page::Problems(_) => Q::ISSUES,
        Page::Project(_) => Q::PROJECTS.union(Q::CHECKOUT).union(Q::MCP),
        Page::Pane(Pane::Git) => Q::GIT,
        Page::Pane(Pane::Connections) => Q::MCP,
        Page::Pane(Pane::Memory) => Q::MEMORY,
        Page::Pane(Pane::Omp) => return if topics.contains(Q::OMP) {
            Ok(vec![settings_pane(client, Pane::Omp)?])
        } else { Ok(Vec::new()) },
        Page::Settings => {
            let mut rows = Vec::new();
            if topics.contains(Q::AGENTS.union(Q::STATUS)) {
                rows.push(settings(client, false)?);
            }
            if topics.contains(Q::DEFAULTS) {
                rows.push(Data::Defaults(client.agent_defaults()));
            }
            return Ok(rows);
        }
        Page::Pane(Pane::Vault) => {
            let mut rows = Vec::new();
            if topics.contains(Q::GIT) {
                rows.push(settings_pane(client, Pane::Git)?);
            }
            if topics.contains(Q::MCP) {
                rows.push(settings_pane(client, Pane::Connections)?);
            }
            if topics.contains(Q::AGENTS.union(Q::STATUS)) {
                rows.push(settings(client, false)?);
            }
            if topics.contains(Q::AGENTS) {
                rows.push(shared_agents(client));
            }
            return Ok(rows);
        }
        Page::CrewEditor if !topics.contains(Q::CREW) && topics.contains(Q::MCP) => {
            return Ok(vec![crew_connections(client)]);
        }
        Page::Crew | Page::CrewEditor => Q::CREW,
        Page::Thread(id, context) => {
            if topics.contains(Q::CREW) || context.is_some() && topics.contains(Q::MEMORY) {
                return collect(client, page);
            }
            if topics.contains(Q::CREW_PROGRESS) {
                if let Some(step) = client.crew_progress(id)? {
                    return Ok(vec![Data::ThreadProgress(id.clone(), step.turn_id.clone(), Ok(Some(step)))]);
                }
            }
            return Ok(Vec::new());
        }
    };
    if topics.contains(affected) { collect(client, page) } else { Ok(Vec::new()) }
}

pub(super) fn collect(client: &mut Client, page: &Page) -> Result<Vec<Data>, Error> {
    let rows = match page {
        Page::Usage => vec![Data::Usage(usage(client)?)],
        Page::Project(target) => vec![Data::Project(target.clone(), project(client, target).map(|details| ProjectReply::Details(details, false)), "Couldn't load project")],
        Page::Machines => vec![Data::Machines(machines(client, None)?)],
        Page::Machine(id) => vec![Data::Machines(machines(client, Some(id))?)],
        Page::Settings => vec![settings(client, false)?, Data::Defaults(client.agent_defaults())],
        Page::Pane(settings::Pane::Vault) => vec![
            settings_pane(client, settings::Pane::Git)?,
            settings_pane(client, settings::Pane::Connections)?,
            settings(client, false)?,
            shared_agents(client),
        ],
        Page::Pane(settings::Pane::Omp) => vec![settings_pane(client, settings::Pane::Omp)?, Data::OmpModels(client.omp_models())],
        Page::Pane(pane) => vec![settings_pane(client, *pane)?],
        Page::Problems(query) => vec![Data::Problems(query.clone(), client.problems(query))],
        Page::Crew => vec![crew(client)?],
        Page::CrewEditor => {
            let crew = crew(client)?;
            let mut rows = vec![crew];
            if matches!(rows[0], Data::Crew(..)) {
                rows.push(crew_connections(client));
                match client.crew_wakes() {
                    Ok(wakes) => rows.push(Data::Wakes(wakes.wakes.unwrap_or_default())),
                    Err(error) if error.kind == ErrorKind::SignedOut => return Err(error),
                    Err(_) => (),
                }
            }
            rows
        }
        Page::Thread(id, context) => {
            let crew = crew(client)?;
            if let Data::Crew(agents, _) = &crew {
                let thread = thread(client, id, context.as_deref(), agents)
                    .unwrap_or_else(|error| Data::ThreadError(id.clone(), error));
                vec![crew, thread]
            } else {
                vec![crew]
            }
        }
    };
    Ok(rows)
}

fn settings_pane(client: &mut Client, pane: settings::Pane) -> Result<Data, Error> {
    let rows = match pane {
        settings::Pane::Git => git(client),
        settings::Pane::Connections => connections(client),
        settings::Pane::Omp => Ok(Data::Omp(omp(client))),
        settings::Pane::Memory => Ok(Data::Memory(memory(client))),
        settings::Pane::Vault => unreachable!("Vault combines Git identities and Connections"),
    };
    match rows {
        Err(error) if error.kind == ErrorKind::NeedsUpdate => Ok(Data::PaneNeedsUpdate(pane)),
        result => result,
    }
}

fn project(client: &mut Client, target: &Target) -> Result<Details, Error> {
    let row = client.project(target)?;
    let apps = client.project_apps(target);
    if matches!(&apps, Err(error) if error.kind == ErrorKind::SignedOut) {
        return Err(apps.err().unwrap());
    }
    let (vault, vault_needs_update) = if apps.as_ref().is_ok_and(|apps| !apps.read_only()) && row.as_ref().is_some_and(|row| row.available) {
        match client.project_connections() {
            Ok(vault) => (vault, false),
            Err(error) if error.kind == ErrorKind::SignedOut => return Err(error),
            Err(error) => (Vec::new(), error.kind == ErrorKind::NeedsUpdate),
        }
    } else { (Vec::new(), false) };
    Ok(Details { row, apps, vault, vault_needs_update })
}

fn usage(client: &mut Client) -> Result<system::UsageReport, Error> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| ErrorKind::InvalidResponse)?
        .as_secs() as i64;
    let windows = [0, 1, 2].map(|range| usage_calendar::boundaries(range, now, None));
    let [Some(day), Some(week), Some(month)] = windows else {
        return Err(ErrorKind::InvalidResponse.into());
    };
    let from = day.starts[0].min(week.starts[0]).min(month.starts[0]);
    let end = day.starts[day.count]
        .max(week.starts[week.count])
        .max(month.starts[month.count]);
    let data = client.usage(from, end)?;
    let hours: Vec<_> = data
        .hourly
        .as_deref()
        .unwrap_or_default()
        .iter()
        .map(|row| system::Hour {
            start: row.hour,
            agent: harness_name(&row.metrics.harness),
            output_tokens: row.metrics.output_tokens,
            cost_micros: row.metrics.cost_micros,
        })
        .collect();
    let labels = day.marks[..day.count]
        .iter()
        .map(|hour| format!("{hour:02}:00"))
        .collect::<Vec<_>>();
    let day_labels = labels.iter().map(String::as_str).collect::<Vec<_>>();
    let month_labels = month.marks[..month.count]
        .iter()
        .map(|day| format!("Day {day}"))
        .collect::<Vec<_>>();
    let month_labels = month_labels.iter().map(String::as_str).collect::<Vec<_>>();
    let period = |bound: usage_calendar::Boundaries, labels| {
        system::Period::prepare(
            system::Window {
                starts: &bound.starts[..bound.count],
                labels,
                end: bound.starts[bound.count],
            },
            &hours,
        )
    };
    let limits = client
        .limits(None)?
        .into_iter()
        .flat_map(|limit| {
            let name = limit.harness;
            limit
                .windows
                .unwrap_or_default()
                .into_iter()
                .map(move |window| system::AgentLimit {
                    agent: harness_name(&name).into(),
                    window: window.label,
                    usage: window
                        .used_percent
                        .map(|percent| format!("{percent:.0}%").into())
                        .unwrap_or_else(|| "—".into()),
                    reset: window
                        .reset_text
                        .or(window.reset_at)
                        .unwrap_or_else(|| "—".into()),
                })
        })
        .collect();
    Ok(system::UsageReport {
        day: period(day, &day_labels),
        week: period(
            week,
            &[
                "Monday",
                "Tuesday",
                "Wednesday",
                "Thursday",
                "Friday",
                "Saturday",
                "Sunday",
            ],
        ),
        month: period(month, &month_labels),
        limits,
    })
}

fn optional_machine_read<T>(result: Result<T, Error>, needs_update: &mut bool) -> Result<Option<T>, Error> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind == ErrorKind::NeedsUpdate => {
            *needs_update = true;
            Ok(None)
        }
        Err(error) if error.kind == ErrorKind::Status(403) => Ok(None),
        Err(error) => Err(error),
    }
}

fn machines(client: &mut Client, detail: Option<&str>) -> Result<Vec<system::Machine>, Error> {
    let mut local = client.identity()?.node;
    local.online = true;
    let mut mesh_needs_update = false;
    let (contacts, peers) = optional_machine_read(client.replication_status(), &mut mesh_needs_update)?
        .map(|status| (status.contacts.unwrap_or_default(), status.peers.unwrap_or_default()))
        .unwrap_or_default();
    let settings = optional_machine_read(client.settings(), &mut mesh_needs_update)?;
    let can_manage = settings.as_ref().is_some_and(|settings| settings.can_manage);
    let sharing = settings.is_some_and(|settings| settings.sharing_enabled);
    let removed = optional_machine_read(client.removed_peers(), &mut mesh_needs_update)?
        .unwrap_or_default();
    let schema = local.schema_version;
    let local_id = local.id.clone();
    let mut rows: Vec<_> = std::iter::once(local)
        .chain(client.nodes()?.into_iter().filter(|row| row.id != local_id))
        .map(|mut gateway| {
            let contact = contacts.get(gateway.id.as_ref());
            gateway.online &= contact.and_then(|row| row.reachable) != Some(false);
            let can_change_mesh = can_manage && gateway.id != local_id
                && peers.iter().any(|peer| peer.mesh && peer.node == gateway.id);
            let theirs = contact
                .and_then(|row| row.schema_version)
                .or(gateway.schema_version);
            let schema_mismatch = match (schema, theirs) {
                (Some(ours), Some(theirs)) if ours != theirs => {
                    Some(format!("schema {theirs}").into())
                }
                _ => None,
            };
            let lag = contact
                .filter(|row| row.reachable != Some(false))
                .and_then(|row| row.lag)
                .unwrap_or(0);
            let behind = if lag > 0 {
                Some(if lag == 1 {
                    "1 batch behind".into()
                } else {
                    format!("{lag} batches behind").into()
                })
            } else {
                None
            };
            let needs_update = gateway.needs_update || contact.is_some_and(|row| row.needs_update)
                || (gateway.id == local_id && mesh_needs_update);
            let details = gateway
                .version
                .as_ref()
                .map(|version| vec![("Version".into(), version.clone())])
                .unwrap_or_default();
            system::Machine {
                gateway,
                behind,
                needs_update,
                schema_mismatch,
                removed: false,
                can_change_mesh,
                details,
                maintenance: Default::default(),
            }
        })
        .collect();
    rows.retain(|row| !removed.iter().any(|gateway| gateway.id == row.gateway.id));
    rows.extend(removed.into_iter().map(|gateway| system::Machine {
        gateway,
        behind: None,
        needs_update: false,
        schema_mismatch: None,
        removed: true,
        can_change_mesh: can_manage && sharing,
        details: Vec::new(),
        maintenance: Default::default(),
    }));
    if let Some(row) = detail.and_then(|id| {
        rows.iter_mut()
            .find(|row| row.gateway.id.as_ref() == id && row.gateway.online && !row.removed)
    }) {
        let node = (row.gateway.id != local_id).then_some(row.gateway.id.as_ref());
        if let Some(info) = optional_machine_read(client.machine_info(node, false), &mut row.needs_update)? {
            row.details = vec![
                ("Version".into(), info.version),
                ("OS".into(), info.os),
                ("Architecture".into(), info.arch),
            ];
            if info.cores != 0 { row.details.push(("CPU cores".into(), info.cores.to_string().into())); }
            for (label, bytes) in [("Memory", info.memory), ("Free disk", info.disk_free), ("Disk capacity", info.disk_total)] {
                if let Some(bytes) = bytes {
                    row.details.push((
                        label.into(),
                        format!("{:.1} GiB", bytes as f64 / (1_u64 << 30) as f64).into(),
                    ));
                }
            }
            for agent in info.agents.unwrap_or_default() {
                row.details.push((harness_name(&agent.harness).into(), if agent.installed {
                    agent.version.unwrap_or_else(|| "Installed".into())
                } else { "Not installed".into() }));
            }
        }
        let key = row.gateway.id.as_ref();
        row.maintenance = system::Maintenance {
            can_manage,
            update: optional_machine_read(client.machine_update(key), &mut row.needs_update)?,
            worktrees: optional_machine_read(client.machine_worktrees(key), &mut row.needs_update)?,
            settings: optional_machine_read(client.machine_worktree_settings(key), &mut row.needs_update)?,
        };
    }
    Ok(rows)
}

fn settings(client: &mut Client, fresh: bool) -> Result<Data, Error> {
    let settings = match client.settings() {
        Ok(settings) => settings,
        Err(error) if error.kind == ErrorKind::NeedsUpdate => return Ok(Data::Settings(None, None)),
        Err(error) => return Err(error),
    };
    let agents = if settings.can_manage {
        match client.agents(None, fresh) {
            Ok(rows) => Some(rows),
            Err(error) if error.kind == ErrorKind::NeedsUpdate => None,
            Err(error) => return Err(error),
        }
    } else {
        None
    };
    let agents = agents.map(|rows| rows
        .into_iter()
        .filter(|row| row.installed)
        .map(|row| settings::Agent {
            name: harness_name(&row.harness).into(),
            harness: row.harness,
            node: None,
            signed_in: row.signed_in,
            check_required: row.check_required,
            sign_out: row.sign_out,
            methods: row
                .methods
                .unwrap_or_default()
                .into_iter()
                .map(|method| {
                    let label = format!("Sign in with {}", method.label).into();
                    (method.id, label)
                })
                .collect(),
        })
        .collect());
    Ok(Data::Settings(
        agents,
        Some(settings::Network {
            can_manage: settings.can_manage,
            sharing: settings.sharing_enabled,
            allowed_peers: settings.allowed_peers.unwrap_or_default(),
            public: settings.public,
        }),
    ))
}

fn shared_agents(client: &mut Client) -> Data {
    Data::SharedAgents(client.shared_agent_sign_ins().map(|rows| rows.into_iter()
        .filter(|row| matches!(row.harness.as_ref(), "claude" | "codex" | "cursor" | "grok" | "opencode" | "agy"))
        .map(|row| (harness_name(&row.harness).into(), row))
        .collect()))
}

fn git(client: &mut Client) -> Result<Data, Error> {
    let data = client.git_identities()?;
    Ok(Data::Git(
        data.identities
            .unwrap_or_default()
            .into_iter()
            .map(|row| settings::GitIdentity {
                label: if row.label.is_empty() {
                    row.name.clone()
                } else {
                    row.label
                },
                name: row.name,
                email: row.email,
                default: data.default.as_ref() == Some(&row.id),
                id: row.id,
                github: row.github.map(|row| settings::GitHub {
                    login: row.login,
                    connected: row.connected,
                    verified_emails: row.verified_emails.unwrap_or_default(),
                    noreply: row.noreply.unwrap_or_default(),
                    scopes: row.scopes,
                }),
                public_key: row.key.as_ref().map(|key| key.public_key.clone()).filter(|key| !key.is_empty()),
                fingerprint: row.key.map(|key| key.fingerprint),
                github_ssh_aliases: row.github_ssh_aliases,
            })
            .collect(),
    ))
}

fn connections(client: &mut Client) -> Result<Data, Error> {
    let data = client.connections()?;
    Ok(Data::Connections(
        data.credentials
            .unwrap_or_default()
            .into_iter()
            .filter_map(|row| {
                let kind = match row.kind.as_ref() {
                    "oauth" => settings::ConnectionKind::Oauth,
                    "header" => settings::ConnectionKind::Header,
                    "env" => settings::ConnectionKind::Env,
                    _ => return None,
                };
                Some(settings::Connection {
                    id: row.id,
                    label: row.label,
                    kind,
                    status: row.status,
                    server: row
                        .server
                        .as_deref()
                        .and_then(system_panes::connection_host),
                    address: row.server,
                    names: row.names.unwrap_or_default(),
                    approvals: row.plugins.unwrap_or_default(),
                })
            })
            .collect(),
    ))
}

fn omp(client: &mut Client) -> Result<Vec<settings::OmpSetting>, Error> {
    let mut data = client.omp_settings()?;
    Ok(data
        .schema
        .take()
        .unwrap_or_default()
        .into_iter()
        .filter(|row| {
            matches!(
                row.tab.as_ref(),
                "roles"
                    | "model"
                    | "interaction"
                    | "context"
                    | "memory"
                    | "files"
                    | "shell"
                    | "tools"
                    | "tasks"
                    | "providers"
            )
        })
        .map(|row| {
            let override_value = data.overridden(&row.key);
            let inherited = data.inherited(&row.key).or(row.default.as_ref());
            let format = |value: Option<_>| -> Box<str> {
                let Some(value) = value else {
                    return "Not set".into();
                };
                system_panes::format_omp(value)
            };
            let label = row.label.unwrap_or_else(|| row.key.clone());
            let search = format!(
                "{label} {} {}",
                row.description.as_deref().unwrap_or_default(),
                row.key
            )
            .to_lowercase()
            .into();
            settings::OmpSetting {
                kind: row.kind,
                editable_value: override_value.or(inherited).map(|value| {
                    value
                        .as_str()
                        .map_or_else(|| value.to_string().into(), Box::from)
                }),
                label,
                group: row
                    .group
                    .filter(|group| !group.is_empty())
                    .unwrap_or(row.tab),
                value: format(override_value.or(inherited)),
                inherited: override_value.map(|_| format(inherited)),
                key: row.key,
                search,
            }
        })
        .collect())
}

fn change_memory(client: &mut Client, id: &str, change: &settings::MemoryChange) -> Result<(), Error> {
    use settings::MemoryChange::*;
    let (op, text) = match change {
        Approve => ("approve", None),
        Dismiss => ("dismiss", None),
        Edit(text) => ("edit", Some(text.as_str())),
        Pin(true) => ("pin", None),
        Pin(false) => ("unpin", None),
        Forget => ("forget", None),
        CheckForgotten => {
            let rows = client.crew_memories()?.memories.ok_or(ErrorKind::InvalidResponse)?;
            if rows.iter().any(|row| row.id.as_ref() == id && row.status.as_ref() == "forgotten") {
                return Ok(());
            }
            return Err(ErrorKind::ReviewRequired.into());
        }
        Restore => ("restore", None),
    };
    client.edit_memory(id, op, text)
}

fn memory(client: &mut Client) -> Result<Vec<settings::Fact>, Error> {
    let data = client.crew_memories()?;
    let mut rows = data.memories.unwrap_or_default();
    let agents = if rows.iter().any(|row| row.scope.as_ref() == "agent") {
        match client.crew_agents() {
            Ok(rows) => rows.agents.unwrap_or_default(),
            Err(error) if error.kind == ErrorKind::SignedOut => return Err(error),
            Err(_) => Vec::new(),
        }
    } else { Vec::new() };
    let threads = if rows.iter().any(|row| row.scope.as_ref() == "thread") {
        match client.crew_threads() {
            Ok(rows) => rows.threads.unwrap_or_default(),
            Err(error) if error.kind == ErrorKind::SignedOut => return Err(error),
            Err(_) => Vec::new(),
        }
    } else { Vec::new() };
    rows.sort_by_key(|row| {
        let scope = match row.scope.as_ref() {
            "owner" => 0,
            "agent" => 1,
            "project" => 2,
            _ => 3,
        };
        (
            row.status.as_ref() != "proposed" && row.status.as_ref() != "unsure",
            scope,
            !row.pinned,
        )
    });
    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let state = match row.status.as_ref() {
                "active" => settings::MemoryState::Active,
                "proposed" | "unsure" => settings::MemoryState::Proposed,
                "forgotten" => settings::MemoryState::Forgotten,
                "superseded" => settings::MemoryState::Replaced,
                _ => return None,
            };
            Some(settings::Fact {
                id: row.id,
                text: row.text,
                scope: match row.scope.as_ref() {
                    "owner" => "You".into(),
                    "agent" => agents.iter().find(|agent| agent.id == row.scope_id)
                        .map_or_else(|| row.scope_id.clone(), |agent| agent.name.clone()),
                    "thread" => threads.iter().find(|thread| thread.id == row.scope_id)
                        .map_or_else(|| "Deleted thread".into(), |thread| thread.title.clone()),
                    "project" => row.scope_id.rsplit(['/', '\\']).find(|part| !part.is_empty())
                        .unwrap_or(&row.scope_id).into(),
                    _ => row.scope_id,
                },
                source: if row.recorded_at.is_empty() {
                    (if row.stated { "you said" } else { "guessed" }).into()
                } else {
                    format!("{} · {}", if row.stated { "you said" } else { "guessed" }, row.recorded_at).into()
                },
                origin: valid_id(&row.source_thread).then_some((row.source_thread, row.source_seq)),
                source_quote: row.source_quote,
                pinned: row.pinned,
                state,
            })
        })
        .collect())
}

fn crew(client: &mut Client) -> Result<Data, Error> {
    let agents = match client.crew_agents() {
        Ok(result) => result.agents.unwrap_or_default(),
        Err(error) if matches!(error.kind, ErrorKind::NeedsUpdate | ErrorKind::Status(404)) => {
            return Ok(Data::CrewUnavailable)
        }
        Err(error) => return Err(error),
    };
    let threads = client.crew_threads()?.threads.unwrap_or_default();
    let agents: Vec<_> = agents.into_iter().filter(|agent| agent.retired_at.is_none()).map(crew_agent).collect();
    let threads = threads
            .into_iter()
            .filter(|row| row.archived_at.is_none())
            .map(|row| {
                let working = row
                    .working
                    .as_bool()
                    .or_else(|| row.working.as_u64().map(|count| count > 0))
                    .unwrap_or_else(|| row.working.is_object());
                let needs_you = row
                    .asks
                    .as_bool()
                    .or_else(|| row.asks.as_u64().map(|count| count > 0))
                    .unwrap_or_else(|| row.asks.as_array().is_some_and(|rows| !rows.is_empty()));
                let members = row
                    .members
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|row| match row {
                        threads::Member::Legacy(id) => Some(id),
                        threads::Member::Current { agent_id, active } => {
                            active.unwrap_or(true).then_some(agent_id)
                        }
                    })
                    .collect();
                let builds = row.builds.unwrap_or_default().into_iter().map(|build| {
                    let agent = build.agent_id.as_ref().and_then(|id| agents.iter().find(|agent| agent.id == *id));
                    crew::dispatch::build_origin(build.session_id, agent, &row.title)
                }).collect();
                let last_message = row.last_item.as_ref().and_then(|item| {
                    let text = item.body.get("text")?;
                    text.as_str().or_else(|| text.get("text").and_then(|text| text.as_str()))
                }).unwrap_or_default().into();
                crew::Thread {
                    id: row.id,
                    title: row.title,
                    last_message,
                    members,
                    needs_you,
                    working,
                    working_agent: row.working_agent,
                    working_since: None,
                    activity: None,
                    context: None,
                    builds,
                    updated_at: row.updated_at,
                    harness: row.harness,
                    rev: row.rev,
                }
            })
            .collect();
    Ok(Data::Crew(agents, threads))
}

fn crew_connections(client: &mut Client) -> Data {
    Data::CrewConnections(client.connections().map(|rows| {
        rows.credentials.unwrap_or_default().into_iter().filter(|row| {
            valid_id(&row.id) && matches!(row.kind.as_ref(), "oauth" | "header")
                && row.server.as_ref().is_some_and(|address| !address.is_empty())
        }).collect()
    }))
}

fn crew_agent(row: crew_read::Agent) -> crew::Agent {
    let builds = match row.builds.as_deref() {
        Some("ask") => crew::Builds::Ask,
        Some("auto") => crew::Builds::Auto,
        _ => crew::Builds::Never,
    };
    crew::Agent {
        id: row.id,
        rev: row.rev,
        name: row.name,
        seed: row.seed,
        connectors: row.connectors.unwrap_or_default(),
        job: row.job,
        instructions: row.instructions,
        builds,
        builds_max: row.builds_max,
        harness: row.harness,
        model: row.model,
        workspace: row.workspace.filter(|workspace| valid_id(&workspace.node) && !workspace.path.is_empty())
            .map(|workspace| Target { machine: workspace.node, directory: workspace.path }),
    }
}

fn thread(
    client: &mut Client,
    id: &str,
    context: Option<&str>,
    agents: &[crew::Agent],
) -> Result<Data, Error> {
    let data = client.crew_items(id, None)?;
    let turns = data.turns.as_deref().unwrap_or_default();
    let selected = match context {
        Some(key) => {
            let (agent, sequence) = key
                .split_once('@')
                .map_or((key, None), |(agent, seq)| (agent, Some(seq)));
            let item_turn = sequence
                .and_then(|seq| seq.parse::<u64>().ok())
                .and_then(|seq| {
                    data.items
                        .as_deref()
                        .unwrap_or_default()
                        .iter()
                        .find(|item| item.seq == seq)
                        .and_then(|item| item.turn_id.as_deref())
                });
            turns.iter().rev().find(|turn| {
                turn.agent_id.as_ref() == agent
                    && sequence.is_none_or(|seq| {
                        turn.id.as_ref() == seq || item_turn == Some(turn.id.as_ref())
                    })
            })
        }
        None => turns.last(),
    };
    let receipt = if let Some(turn) = selected {
        let inspecting = context.is_some();
        let key = context.unwrap_or(&turn.agent_id).into();
        let receipt = client.crew_receipt(id, &turn.id);
        let mut context = crew::Context {
            key,
            turn_session: turn.session_id.clone(),
            ..Default::default()
        };
        if let Some(session) = context.turn_session.as_deref().filter(|_| inspecting) {
            context.source_node = match client.session_row(None, session) {
                Ok(row) => row.filter(|row| valid_id(&row.node_id)).map(|row| row.node_id),
                Err(error) if error.kind == ErrorKind::SignedOut => return Err(error),
                Err(_) => None,
            };
        }
        match receipt {
            Err(error) if error.kind == ErrorKind::SignedOut => return Err(error),
            Err(error) => context.receipt_error = Some(error),
            Ok(row) => {
            context.instructions = row.instructions;
            context.summary = row.summary;
            context.context_size = row.usage.and_then(|usage| {
                Some(format!("{} of {} tokens", usage.used?, usage.size?).into())
            });
            context.harness = row.harness.filter(|value| !value.is_empty())
                .map(|value| harness_name(&value).into());
            context.harness_reason = row.harness_reason.filter(|value| !value.is_empty());
            context.model = row.model.filter(|value| !value.is_empty());
            context.detail = row.detail;
            if inspecting && context.detail.memories.as_ref().is_some_and(|rows| !rows.is_empty()) {
                match client.crew_memories() {
                    Ok(rows) => context.facts = receipt_facts(&context.detail, rows.memories.as_deref().unwrap_or_default()),
                    Err(error) if error.kind == ErrorKind::SignedOut => return Err(error),
                    Err(error) => context.receipt_error = Some(error),
                }
            }
            }
        }
        Some(context)
    } else {
        None
    };
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
    let mut activity = crew_activity(turns, now);
    if let Some(turn) = activity.as_mut().filter(|turn| !turn.done) {
        match client.crew_progress(id) {
            Ok(Some(step)) if step.turn_id == turn.id => turn.step = Some(step.text),
            Err(error) if error.kind == ErrorKind::SignedOut => return Err(error),
            _ => (),
        }
    }
    let items = data.items.unwrap_or_default();
    let asks = crew_asks(&items, agents);
    Ok(Data::Thread(id.into(), receipt, CrewFeed { rows: crew_rows(items, agents), asks, activity }))
}

fn crew_activity(turns: &[threads::Turn], now: u64) -> Option<crew::TurnActivity> {
    let turn = turns.iter().find(|turn| turn.status.as_deref() == Some("running"))
        .or_else(|| turns.iter().find(|turn| turn.status.as_deref() == Some("queued")))
        .or_else(|| turns.last().filter(|turn| turn.status.as_deref() == Some("completed")))?;
    let done = turn.status.as_deref() == Some("completed");
    let timestamp = if done { &turn.ended_at } else { &turn.started_at };
    let elapsed = timestamp.as_deref().and_then(utc_time_ms)
        .map(|time| now.saturating_sub(time) as f64 / 1000.0);
    if done && elapsed.is_none_or(|age| age >= 2.4) {
        return None;
    }
    Some(crew::TurnActivity { id: turn.id.clone(), agent: turn.agent_id.clone(), elapsed, done, ..Default::default() })
}

// Gateway timestamps are UTC, with an optional fractional second.
pub(crate) fn utc_time_ms(timestamp: &str) -> Option<u64> {
    let utc = timestamp.strip_suffix('Z').or_else(|| timestamp.strip_suffix("+00:00"))?;
    let (date, time) = utc.split_once('T')?;
    let (year, date) = date.split_once('-')?;
    let (month, day) = date.split_once('-')?;
    let year = u64::from(year.parse::<u16>().ok()?);
    let month = month.parse::<usize>().ok()?.checked_sub(1)?;
    let day = u64::from(day.parse::<u8>().ok()?);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let months = [31, 28 + u64::from(leap), 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if !(1970..=9999).contains(&year) || !(1..=*months.get(month)?).contains(&day) {
        return None;
    }
    let leap_years = |year| year / 4 - year / 100 + year / 400;
    let days = (year - 1970) * 365 + (leap_years(year - 1) - leap_years(1969))
        + months[..month].iter().sum::<u64>() + day - 1;

    let (hour, time) = time.split_once(':')?;
    let (minute, second) = time.split_once(':')?;
    let (second, fraction) = second.split_once('.').unwrap_or((second, ""));
    let (hour, minute, second) = (hour.parse::<u8>().ok()?, minute.parse::<u8>().ok()?, second.parse::<u8>().ok()?);
    if hour >= 24 || minute >= 60 || second >= 60 || !fraction.bytes().all(|digit| digit.is_ascii_digit()) {
        return None;
    }
    let millis = fraction.bytes().chain(std::iter::repeat(b'0')).take(3)
        .fold(0_u64, |value, digit| value * 10 + u64::from(digit - b'0'));
    Some((days * 86_400 + u64::from(hour) * 3_600 + u64::from(minute) * 60 + u64::from(second)) * 1000 + millis)
}

fn receipt_facts(detail: &system_panes::ReceiptDetail, rows: &[crew_read::Memory]) -> Vec<crew::ReceiptFact> {
    use system_panes::ReceiptMemory;
    let by_id: HashMap<_, _> = rows.iter().map(|row| (row.id.as_ref(), row)).collect();
    let mut active = HashMap::new();
    for row in rows.iter().filter(|row| matches!(row.status.as_ref(), "active" | "proposed" | "unsure")) {
        let mut ancestor = row;
        while let std::collections::hash_map::Entry::Vacant(slot) = active.entry(ancestor.id.as_ref()) {
            slot.insert(row);
            let Some(parent) = by_id.get(ancestor.supersedes.as_ref()) else { break };
            ancestor = parent;
        }
    }
    detail.memories.iter().flatten().filter_map(|memory| {
        let id = match memory { ReceiptMemory::Legacy(id) | ReceiptMemory::Fact { id, .. } => id };
        let row = active.get(id.as_ref())?;
        Some(crew::ReceiptFact { recorded_id: id.clone(), live_id: row.id.clone(), text: row.text.clone(), scope: row.scope.clone() })
    }).collect()
}

fn crew_asks(items: &[threads::Item], agents: &[crew::Agent]) -> Vec<app_core::store::Request> {
    use app_core::store::{Request, RequestField, RequestFieldKind, RequestKind, RequestOption};
    let answered: std::collections::HashSet<_> = items.iter().filter(|item| item.kind.as_ref() == "answer")
        .filter_map(|item| item.reply_to.or_else(|| item.body.get("reply_to").and_then(|value| value.as_u64()))).collect();
    items.iter().filter_map(|item| {
        let field = |key| item.body.get(key).and_then(|value| value.as_str()).filter(|value| !value.is_empty());
        if !matches!(item.kind.as_ref(), "build_request" | "question")
            || answered.contains(&item.seq)
            || item.body.get("answered").and_then(|value| value.as_bool()) == Some(true)
            || item.body.get("decision").and_then(|value| value.as_str()).is_some()
            || item.body.get("answer").and_then(|value| value.as_str()).is_some()
        {
            return None;
        }
        let id = item.seq.to_string().into();
        match item.kind.as_ref() {
            "build_request" => Some(Request {
                id, kind: RequestKind::Permission,
                title: format!("{} wants to start a build", crew::agent_name(agents, &item.author_id)).into(),
                detail: {
                    let mut lines = Vec::new();
                    if let Some(objective) = field("objective").or_else(|| field("summary")) {
                        lines.push(objective.to_owned());
                    }
                    if let Some(scope) = field("scope") {
                        lines.push(scope.to_owned());
                    } else {
                        for value in [field("project_key"), field("machine"), field("harness").map(harness_name)].into_iter().flatten() {
                            lines.push(value.to_owned());
                        }
                        if let Some(check) = field("done_when") { lines.push(format!("Done when {check}")); }
                    }
                    (!lines.is_empty()).then(|| lines.join("\n").into())
                },
                options: [("start", "Start", true), ("not now", "Not now", false)].into_iter().map(|(id, label, primary)| {
                    RequestOption { id: id.into(), label: label.into(), primary, ..Default::default() }
                }).collect(),
                ..Default::default()
            }),
            "question" => {
                let mut options = Vec::new();
                for option in item.body.get("options").and_then(|value| value.as_array()).into_iter().flatten() {
                    let Some(value) = option.as_str().filter(|value| !value.trim().is_empty()) else { continue };
                    if !options.iter().any(|entry: &RequestOption| entry.id.as_ref() == value) {
                        options.push(RequestOption { id: value.into(), label: value.into(), ..Default::default() });
                    }
                }
                let fields = if options.is_empty() { vec![RequestField {
                    id: "answer".into(), label: "Answer".into(), kind: RequestFieldKind::Text, required: true,
                    ..Default::default()
                }] } else { Vec::new() };
                Some(Request {
                    id, kind: RequestKind::Elicitation,
                    title: field("question").or_else(|| field("prompt")).or_else(|| field("text")).unwrap_or("Input needed").into(),
                    detail: None, options, fields,
                    ..Default::default()
                })
            }
            _ => None,
        }
    }).collect()
}

fn crew_rows(items: Vec<threads::Item>, agents: &[crew::Agent]) -> Vec<Row> {
    let mut builds = HashMap::<(Box<str>, Box<str>), usize>::new();
    let mut rows = Vec::<Row>::with_capacity(items.len());
    for item in items {
        let field = |key: &str| item.body.get(key).and_then(|value| value.as_str()).unwrap_or_default();
        let first = |keys: &[&str]| keys.iter().map(|key| field(key)).find(|text| !text.is_empty()).unwrap_or_default();
        let author = crew::agent_name(agents, &item.author_id);
        let mut row = Row { id: item.seq, ..Row::default() };
        let (kind, title, text) = match item.kind.as_ref() {
            "message" if item.author_kind.as_ref() == "owner" => (RowKind::User, "You", first(&["text", "message"])),
            "message" if item.author_kind.as_ref() == "agent" => (RowKind::Agent, author, first(&["text", "message"])),
            "notice" => (RowKind::Notice, "", first(&["text", "message"])),
            "summary" => (RowKind::Notice, "Summary", first(&["text", "summary"])),
            "wake" => (RowKind::Notice, "Woke", first(&["name", "trigger", "kind", "text"])),
            "answer" => (RowKind::Notice, "Answered", field("value")),
            "memory" if field("action") == "skill_saved" => {
                row.title = format!("{author} learned a skill");
                (RowKind::Notice, "", field("name"))
            }
            "handoff" => {
                let from = crew::agent_name(agents, item.body.get("from").and_then(|value| value.as_str()).unwrap_or(&item.author_id));
                let to = crew::agent_name(agents, field("to"));
                row.title = format!("{from} → {to}");
                (RowKind::Notice, "", first(&["objective", "text"]))
            }
            "build" => {
                let name = field("title");
                let (node, id) = (field("machine"), field("session_id"));
                let mut status = first(&["state"]).replace('_', " ");
                let result = field("result");
                if !result.is_empty() {
                    if !status.is_empty() { status.push_str(" · "); }
                    status.push_str(result);
                }
                row.kind = RowKind::Rich;
                if valid_id(node) && valid_id(id) {
                    let index = builds.entry((node.into(), id.into())).or_insert(rows.len());
                    let previous = rows.get(*index);
                    let name = if name.is_empty() {
                        previous.and_then(|row| row.markdown.as_ref()).and_then(|markdown| {
                            match markdown.blocks.first()? {
                                Block::SessionCard { name, .. } => Some(name.as_ref()),
                                _ => None,
                            }
                        }).unwrap_or("Build")
                    } else {
                        name
                    };
                    let mut blocks = vec![Block::SessionCard { node: node.into(), id: id.into(), name: name.into() }];
                    if !status.is_empty() {
                        blocks.push(Block::Paragraph(vec![Span { range: 0..status.len(), flags: 0, link: None }]));
                    }
                    row.markdown = Some(std::sync::Arc::new(Markdown { text: status, blocks }));
                    if let Some(previous) = previous {
                        row.id = previous.id;
                        rows[*index] = row;
                        continue;
                    }
                } else {
                    row.title = if name.is_empty() { "Build" } else { name }.into();
                    row.text = status;
                }
                rows.push(row);
                continue;
            }
            _ => continue,
        };
        row.kind = kind;
        if row.title.is_empty() { row.title = title.into(); }
        row.text = text.into();
        row.prepare_markdown(false);
        rows.push(row);
    }
    rows
}

#[cfg(test)]
#[test]
fn crew_hides_when_the_peer_has_no_crew_route() {
    use app_core::{auth::TokenStorage, gateway::Gateway};
    use std::{io::{BufRead, BufReader, Write}, net::TcpListener};
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", server.local_addr().unwrap());
    let worker = std::thread::spawn(move || {
        let (mut socket, _) = server.accept().unwrap();
        socket.set_read_timeout(Some(std::time::Duration::from_secs(2))).unwrap();
        let mut line = String::new();
        let mut reader = BufReader::new(&socket);
        reader.read_line(&mut line).unwrap();
        assert!(line.starts_with("GET /api/crew/agents "));
        loop {
            line.clear();
            if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" { break; }
        }
        socket.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
    });
    let mut client = Client::new(Gateway::new(&origin, "", "Old peer").unwrap(), TokenStorage {
        save: |_, _| Ok(()),
        load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
    }).unwrap();
    assert!(matches!(collect(&mut client, &Page::Crew).unwrap().as_slice(), [Data::CrewUnavailable]));
    worker.join().unwrap();
}

#[cfg(any(test, all(target_os = "macos", feature = "counting")))]
pub(super) fn crew_ask_fixture() -> Vec<app_core::store::Request> {
    crew_asks(&[
        threads::Item { seq: 4, kind: "question".into(), body: r#"{"prompt":"Which branch?"}"#.parse().unwrap(), ..Default::default() },
        threads::Item { seq: 5, kind: "answer".into(), reply_to: Some(4), ..Default::default() },
        threads::Item {
            seq: 7,
            kind: "question".into(),
            body: r#"{"question":"Which repo?","answer":"Fixture repo"}"#.parse().unwrap(),
            ..Default::default()
        },
        threads::Item { seq: 6, author_id: "Moss".into(), kind: "build_request".into(), body: r#"{"objective":"Verify fixture"}"#.parse().unwrap(), ..Default::default() },
    ], &[])
}

#[cfg(any(test, all(target_os = "macos", feature = "counting")))]
pub(super) fn crew_choice_fixture() -> Vec<app_core::store::Request> {
    crew_asks(&[threads::Item {
        seq: 8, kind: "question".into(),
        body: r#"{"question":"Which branch?","options":["main","review","review",""]}"#.parse().unwrap(),
        ..Default::default()
    }], &[])
}

#[cfg(any(test, all(target_os = "macos", feature = "counting")))]
pub(super) fn crew_timeline_fixture() -> Vec<Row> {
    let item = |seq, kind: &str, body: &str| threads::Item {
        seq,
        kind: kind.into(),
        body: body.parse().unwrap(),
        ..Default::default()
    };
    crew_rows(vec![
        item(1, "build", r#"{"machine":"desk","session_id":"build-a","title":"Check tests","state":"working"}"#),
        item(2, "wake", r#"{"trigger":"Review results"}"#),
        item(3, "handoff", r#"{"from":"dana","to":"moss","objective":"Review the branch"}"#),
        item(4, "memory", r#"{"action":"skill_saved","name":"Build checks"}"#),
        item(5, "build", r#"{"machine":"desk","session_id":"build-a","state":"finished","result":"Passed"}"#),
    ], &[])
}

#[cfg(test)]
#[test]
fn crew_rows_keep_build_position_and_show_the_latest_state() {
    let rows = crew_timeline_fixture();
    assert_eq!(rows.iter().map(|row| row.id).collect::<Vec<_>>(), [1, 2, 3, 4]);
    let card = rows[0].markdown.as_ref().unwrap();
    assert!(matches!(&card.blocks[0], Block::SessionCard { node, id, name }
        if node.as_ref() == "desk" && id.as_ref() == "build-a" && name.as_ref() == "Check tests"));
    assert_eq!(card.text, "finished · Passed");
    assert_eq!(rows[1].text, "Review results");
    assert_eq!(rows[2].title, "dana → moss");
    assert_eq!(rows[3].text, "Build checks");
}

pub(crate) fn harness_name(id: &str) -> &str {
    match id {
        "claude" => "Claude Code",
        "codex" => "Codex",
        "grok" => "Grok",
        "cursor" | "agent" => "Cursor",
        "opencode" => "OpenCode",
        "omp" => "Oh My Pi",
        "agy" => "Antigravity",
        _ => id,
    }
}

fn login_data(
    target: settings::AgentTarget,
    step: Option<system_actions::LoginStep>,
) -> Data {
    Data::Login(step.map(|step| login_step(target, step, None)))
}

fn login_step(target: settings::AgentTarget, step: system_actions::LoginStep, github_identity: Option<settings::GitHubLoginPurpose>) -> settings::Login {
    settings::Login {
        github_identity,
        github_account: None,
        target,
        id: step.id,
        url: step.url,
        code: step.code,
        state: match step.state {
            system_actions::LoginState::Waiting => settings::LoginState::Waiting,
            system_actions::LoginState::Done => settings::LoginState::Done,
            system_actions::LoginState::Failed => settings::LoginState::Failed,
            system_actions::LoginState::Expired => settings::LoginState::Expired,
        },
        input: match step.input.as_ref() {
            "code" => settings::LoginInput::Code,
            "url" => settings::LoginInput::Address,
            _ => settings::LoginInput::None,
        },
        expires: step.expires_at.as_deref().and_then(utc_clock).map(Into::into),
    }
}

fn utc_clock(timestamp: &str) -> Option<&str> {
    let time = timestamp.strip_suffix("+00:00").or_else(|| timestamp.strip_suffix('Z'))?;
    let (_, clock) = time.split_once('T')?;
    let hours = clock.get(..2)?.parse::<u8>().ok()?;
    let minutes = clock.get(3..5)?.parse::<u8>().ok()?;
    (hours < 24 && minutes < 60 && clock.as_bytes().get(2) == Some(&b':'))
        .then(|| &clock[..5])
}

#[test]
fn crew_receipts_follow_fact_revisions_and_live_activity_uses_the_turn_clock() {
    let receipt = system_panes::ReceiptDetail {
        memories: Some(vec![system_panes::ReceiptMemory::Legacy("old".into()), system_panes::ReceiptMemory::Legacy("gone".into())]),
        ..Default::default()
    };
    let facts = receipt_facts(&receipt, &[
        crew_read::Memory { id: "old".into(), status: "superseded".into(), ..Default::default() },
        crew_read::Memory { id: "new".into(), supersedes: "old".into(), status: "active".into(), text: "updated".into(), ..Default::default() },
        crew_read::Memory { id: "gone".into(), status: "forgotten".into(), ..Default::default() },
    ]);
    assert_eq!(facts.len(), 1);
    assert_eq!(facts[0].live_id.as_ref(), "new");
    assert_eq!(facts[0].text.as_ref(), "updated");

    let mut turn = threads::Turn { id: "turn".into(), agent_id: "dana".into(), status: Some("running".into()), started_at: Some("1970-01-01T00:00:04.25Z".into()), ..Default::default() };
    assert_eq!(crew_activity(std::slice::from_ref(&turn), 19_250).unwrap().elapsed, Some(15.0));
    turn.status = Some("completed".into());
    turn.ended_at = Some("1970-01-01T00:00:19Z".into());
    assert!(crew_activity(std::slice::from_ref(&turn), 19_500).unwrap().done);
    assert!(crew_activity(std::slice::from_ref(&turn), 22_000).is_none());
}

#[test]
fn crew_turn_clock_accepts_utc_and_rejects_an_invalid_day() {
    assert_eq!(utc_time_ms("2000-02-29T00:00:00.045+00:00"), Some(951_782_400_045));
    assert_eq!(utc_time_ms("2100-02-29T00:00:00Z"), None);
    assert_eq!(utc_time_ms("2026-01-01T25:00:00Z"), None);
}
