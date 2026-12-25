mod machines;
mod settings;
pub(crate) use settings::chat_roles;
mod usage;
pub(crate) use usage::time_of_day;
use machines::machines;
use usage::{now, usage};
use app_core::client::{Client, Error, ErrorKind};
use app_core::conversation::{valid_id, Kind as RowKind, Row};
use app_core::readers::problems;
use app_core::readers::{
    crew as crew_read, machines as machine_read, settings as settings_read, system_actions, system_panes, threads,
};
use app_core::readers::project::{Target, snapshots::{SnapshotAction, SnapshotReply}};
use app_core::readers::global_packages::Action as GlobalAction;
use app_core::readers::system_actions::MutationKind;
use app_ui::Route;
use app_ui::shell::project::{Action as ProjectAction, Details, Reply as ProjectReply};
use app_ui::{crew, settings as ui, system};
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, PartialEq, Eq)]
pub(super) enum Page {
    Usage,
    Machines,
    Machine(Box<str>),
    Settings,
    Memory,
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
                Some("memory") => Self::Memory,
                Some(_) => Self::Settings,
            },
            Route::Machine { id } => Self::Machine(id.clone()),
            Route::Project { machine, folder, .. } => Self::Project(Target { machine: machine.clone(), directory: folder.clone() }),
            Route::CrewAgent { .. } | Route::CrewEdit { .. } => Self::CrewEditor,
            Route::Agents | Route::Crew { .. } | Route::NewThread { .. } => {
                Self::Crew
            }
            Route::Thread { id, .. } if id.as_ref() == crew::STARTING => Self::Crew,
            Route::Thread { id, context } => Self::Thread(id.clone(), context.clone()),
            _ => return None,
        })
    }
}

pub(super) enum Data {
    Done(&'static str),
    MovePreview(app_core::readers::session_actions::MovePreview),
    Usage(Result<system::UsageReport, Error>),
    Limits(Result<system::LimitsReport, Error>),
    Machines(Vec<system::Machine>),
    MachineUpdate(Box<str>, Result<machine_read::UpdateStatus, Error>),
    MachinePoll(Box<str>, Result<machine_read::UpdateStatus, Error>, Option<Box<str>>),
    WorktreesChanged(Box<str>, Result<Vec<system::Machine>, Error>),
    Settings(Option<ui::Machine>, Option<ui::Network>),
    Agents(Vec<ui::Agent>),
    /// How the open sheet's request ended, and what to say when it is gone.
    Sheet(Result<(), Error>, &'static str),
    FoundAgent(Box<str>, Result<Option<ui::Agent>, Error>),
    Defaults(Result<settings_read::AgentDefaults, Error>),
    Globals(app_core::readers::global_packages::Reply),
    DefaultChanged(Result<settings_read::AgentDefaults, Error>),
    Git(Result<Vec<ui::GitIdentity>, Error>),
    GitCreated(Option<Box<str>>),
    GitImportChoices(Result<system_panes::GitImport, Error>),
    GitHubAttached(Box<str>),
    SharedAgents(Result<Vec<ui::SharedAgent>, Error>),
    /// Where OAuth apps send people back, and what is stored.
    Connections(Result<(Box<str>, Vec<ui::Connection>), Error>),
    Installed(Vec<ui::Installed>),
    Omp(Result<Vec<ui::OmpSetting>, Error>),
    OmpChanged(Box<str>, Result<(), Error>),
    OmpModels(Result<system_panes::OmpCatalog, Error>),
    Memory(Result<Vec<ui::Fact>, Error>),
    MemoryChanged(Box<str>, Result<(), Error>),
    Crew(Vec<crew::Agent>, Vec<crew::Thread>),
    CrewUnavailable,
    Thread(Box<str>, Option<crew::Context>, CrewFeed),
    ThreadEarlier(Box<str>, Result<CrewFeed, Error>),
    ThreadAnswered(threads::ThreadAnswer, Result<(), Error>),
    ThreadProgress(Box<str>, Box<str>, Result<Option<threads::Progress>, Error>),
    ThreadError(Box<str>, Error),
    Login(Option<ui::Login>),
    LoginChecked(ui::AgentTarget, Box<str>, Result<ui::Login, Error>),
    Public(ui::PublicAction, Result<system_actions::PublicReport, Error>),
    Problems(problems::Query, Result<system::problems::Response, Error>),
    ProblemChanged(Box<str>, Result<system::problems::Problem, Error>),
    ConnectionStarted(Result<system_panes::McpLogin, app_core::readers::global_packages::Refused>),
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
    CrewHarnesses(Vec<Box<str>>),
    ThreadDeleted(Box<str>, Result<(), Error>),
    CrewHarness(Box<str>, &'static str, Result<threads::Thread, Error>),
    Project(Target, Result<ProjectReply, Error>, &'static str),
    SignedOut,
}

pub(super) const SAVE_AGENT_FAILED: &str = "Couldn't save agent";

/// A thread's log. Every row has a post with its id; only messages are drawn as rows.
#[derive(Default)]
pub(super) struct CrewFeed {
    pub rows: Vec<Row>,
    pub posts: Vec<crew::Post>,
    pub asks: Vec<crew::Ask>,
    /// The agents that replied, and the latest reply.
    pub replied: Vec<Box<str>>,
    pub latest: Option<(Box<str>, u64)>,
    pub activity: Option<crew::TurnActivity>,
    /// The first and last post read, and how many of the rows are older than the latest page.
    pub span: (u64, u64),
    pub older: usize,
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
    RetryUsage(system::UsagePart),
    CheckRemoval(Box<Request>),
    TrackedMutation { request: Box<Request>, outcome: MutationOutcome, id: Box<str> },
    CheckMutation(MutationOutcome, Box<str>),
    Settings(ui::Action),
    ConnectionStatus(Box<str>),
    Problems(system::problems::Action),
    LoginStatus(ui::AgentTarget, Box<str>, Option<ui::GitHubLoginPurpose>),
    ChangePeer(Box<str>, bool),
    Machine(system::MachineAction),
    MachinePoll(Box<str>),
    SaveAgent(crew::Draft),
    RetireAgent(Box<str>),
    SaveWake(crew_read::WakeDraft),
    DeleteWake(Box<str>, u64),
    RunWake(crew_read::WakeRun),
    CrewConnections,
    CrewHarnesses,
    CrewConnectors { agent: Box<str>, rev: u64, ids: Vec<Box<str>> },
    DeleteThread(Box<str>),
    StopThread(Box<str>),
    ContinueThread(Box<str>),
    AnswerThread(threads::ThreadAnswer),
    /// The page of a thread that ends before this post.
    EarlierThread(Box<str>, u64),
    ThreadProgress(Box<str>, Box<str>),
    CrewHarness { thread: Box<str>, rev: u64, harness: &'static str },
    Project(Target, ProjectAction),
    MovePreview(app_core::store::SessionRow, Vec<app_core::store::Gateway>),
}

impl Request {
    pub fn failure(&self) -> &'static str {
        use ui::Action;
        match self {
            Self::Read(_) => "Couldn't load the gateway view",
            Self::RetryUsage(system::UsagePart::Tokens) => "Couldn't load usage",
            Self::RetryUsage(system::UsagePart::Limits) => "Couldn't load limits",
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
                ui::PaneAction::Omp(..) | ui::PaneAction::ReadOmp | ui::PaneAction::ReadOmpModels => "Couldn't update Oh My Pi settings",
                ui::PaneAction::Memory(..) | ui::PaneAction::ReadMemory => "Couldn't update memory",
                ui::PaneAction::CreateGit(_) | ui::PaneAction::DefaultGit(_) | ui::PaneAction::DeleteGit { .. }
                | ui::PaneAction::DisconnectGitHub(_) | ui::PaneAction::GitEmail(..) | ui::PaneAction::GitAliases(..)
                | ui::PaneAction::CreateGitKey { .. } | ui::PaneAction::UploadGitKey(_) | ui::PaneAction::ScanGit | ui::PaneAction::ImportGit { .. }
                | ui::PaneAction::GitHubStart { .. } | ui::PaneAction::GitHubAttach { .. } => "Couldn't update Git identities",
                _ => "Couldn't update the connection",
            },
            Self::Settings(_) => "Couldn't update settings",
            Self::ChangePeer(_, true) => "Couldn't add the machine",
            Self::ChangePeer(_, false) => "Couldn't remove the machine",
            Self::Machine(system::MachineAction::ReadDetails(_)) => "Couldn't read details",
            Self::Machine(system::MachineAction::Update(_)) | Self::MachinePoll(_) => "Couldn't update Agentpack",
            Self::Machine(system::MachineAction::Worktrees(..)) => "Couldn't update the worktrees",
            Self::Machine(system::MachineAction::Sync(_)) => "Couldn't sync the machine",
            Self::Machine(system::MachineAction::CheckAccounts(_)) => "Couldn't check the CLI accounts",
            Self::Machine(system::MachineAction::SignOut(..)) => "Couldn't sign the CLI out",
            Self::Machine(system::MachineAction::StopChats) => "Couldn't stop the chats",
            Self::Machine(system::MachineAction::StopGateway) => "Couldn't stop the gateway",
            Self::SaveAgent(_) => SAVE_AGENT_FAILED,
            Self::RetireAgent(_) => "Couldn't delete agent",
            Self::SaveWake(_) | Self::DeleteWake(..) => "Couldn't update the wake",
            Self::RunWake(_) => "Couldn't run the wake",
            Self::CrewConnections => "Couldn't load MCP access",
            Self::CrewHarnesses => "Couldn't load coding agents",
            Self::CrewConnectors { .. } => "Couldn't change MCP access",
            Self::DeleteThread(_) => "Couldn't delete thread",
            Self::StopThread(_) => "Couldn't stop thread",
            Self::ContinueThread(_) => "Couldn't continue thread",
            Self::AnswerThread(_) => "Couldn't send the answer",
            Self::EarlierThread(..) => "Couldn't load earlier messages",
            Self::ThreadProgress(..) => "Couldn't load the Crew step",
            Self::CrewHarness { .. } => "Couldn't change coding agent",
            Self::Project(..) => "Couldn't update the project",
        }
    }

    pub fn retry(&self) -> Option<Self> {
        use app_core::readers::{machines::WorktreeAction, project::{apps::AppAction, artifacts::ArtifactAction, packages::PackageAction}};
        use ui::{Action, PaneAction};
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
                Action::Pane(PaneAction::DeleteGit { id, remove_key }) => return Some(Self::CheckRemoval(Box::new(Self::Settings(Action::Pane(PaneAction::DeleteGit { id: id.clone(), remove_key: *remove_key }))))),
                Action::Pane(PaneAction::DisconnectGitHub(id)) => return Some(Self::CheckRemoval(Box::new(Self::Settings(Action::Pane(PaneAction::DisconnectGitHub(id.clone())))))),
                Action::Pane(PaneAction::RemoveConnection(id)) => return Some(Self::CheckRemoval(Box::new(Self::Settings(Action::Pane(PaneAction::RemoveConnection(id.clone())))))),
                _ => return None,
            }),
            Self::ChangePeer(node, true) => Self::ChangePeer(node.clone(), true),
            Self::ChangePeer(node, false) => Self::CheckRemoval(Box::new(Self::ChangePeer(node.clone(), false))),
            Self::RetireAgent(id) => Self::CheckRemoval(Box::new(Self::RetireAgent(id.clone()))),
            Self::DeleteWake(id, rev) => Self::CheckRemoval(Box::new(Self::DeleteWake(id.clone(), *rev))),
            Self::StopThread(id) => Self::StopThread(id.clone()),
            Self::EarlierThread(id, before) => Self::EarlierThread(id.clone(), *before),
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
            Self::Settings(ui::Action::SignOutEverywhere) => MutationOutcome::SignOutEverywhere,
            _ => return None,
        })
    }

    pub fn replayable(&self) -> Option<(Option<&str>, app_core::intents::SystemChange)> {
        use app_core::intents::SystemChange as Write;
        use machine_read::WorktreeAction;
        use ui::{Action, OmpChange, PaneAction};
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
        use ui::{Action, PaneAction};
        Ok(match self {
            Self::Settings(Action::ChangeDefault(..)) => vec![Data::DefaultChanged(result.and_then(|_| client.agent_defaults()))],
            Self::Settings(Action::Pane(PaneAction::Omp(key, _))) => {
                let saved = result.is_ok();
                let mut rows = vec![Data::OmpChanged(key, result)];
                if saved { rows.push(Data::Omp(settings::omp(client))); }
                rows
            }
            Self::Machine(system::MachineAction::Worktrees(node, _)) => {
                let data = result.and_then(|_| machines(client, Some(&node)));
                vec![Data::WorktreesChanged(node, data)]
            }
            request => {
                result?;
                match request {
                    Self::Settings(Action::Sharing(_)) => vec![settings::network(client)?],
                    Self::Settings(Action::Pane(PaneAction::DefaultGit(_) | PaneAction::GitEmail(..))) => vec![settings::git(client)?],
                    Self::Settings(Action::Pane(PaneAction::Approval { .. })) => vec![settings::connections(client)?],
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
        let failure = self.failure();
        let rows = match self {
            Self::CheckRemoval(request) => return request.check_removal(client),
            Self::TrackedMutation { request, id, .. } => return request.run_with_receipt(client, Some(&id)),
            Self::CheckMutation(outcome, id) => return outcome.read(client, &id),
            Self::ThreadProgress(id, turn) => {
                let update = client.crew_progress(&id);
                vec![Data::ThreadProgress(id, turn, update)]
            }
            Self::Read(page) => {
                return page
                    .as_ref()
                    .map_or_else(|| Ok(Vec::new()), |page| collect(client, page))
            }
            Self::RetryUsage(part) => vec![usage_part(client, part)],
            Self::Problems(action) => match action {
                system::problems::Action::Read(query) => {
                    let result = read_problems(client, &query);
                    vec![Data::Problems(query, result)]
                }
                system::problems::Action::Change(id, change) => {
                    let result = client.change_problem(&id, &change).map(|issue| problem(client, issue));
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
                ProjectAction::Globals(action) => vec![project_globals(client, &target, action)],
                ProjectAction::Reload => {
                    let details = project(client, &target).map(|details| ProjectReply::Details(details, false));
                    vec![Data::Project(target, details, "Couldn't load project")]
                }
                ProjectAction::ReadChats => {
                    let reply = match client.sessions_on(Some(&target.machine)) {
                        Err(error) if error.kind == ErrorKind::SignedOut => Err(error),
                        chats => Ok(ProjectReply::Chats(chats)),
                    };
                    vec![Data::Project(target, reply, "Couldn't load chats")]
                }
                ProjectAction::Git(binding) => {
                    let git = client.bind_project_git(&target, binding.as_ref()).and_then(|()| client.project_git(&target)).map(ProjectReply::Git);
                    vec![Data::Project(target, git, "Couldn’t change who commits in this project")]
                }
                ProjectAction::RemoveCheckouts(directories, force) => {
                    let outcome = client.remove_checkouts(&target.machine, directories, force).map(ProjectReply::CheckoutsRemoved);
                    vec![Data::Project(target, outcome, "Couldn't remove the checkout")]
                }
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
                    let mut login = settings::login(target.clone(), step.ok_or(ErrorKind::InvalidResponse)?, github_identity);
                    if login.github_identity.is_some() && login.state == ui::LoginState::Done {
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
            Self::Machine(system::MachineAction::ReadDetails(id)) => collect(client, &Page::Machine(id))?,
            Self::Machine(system::MachineAction::Update(id)) => {
                let result = client.start_machine_update(&id);
                vec![Data::MachineUpdate(id, result)]
            }
            Self::Machine(system::MachineAction::Worktrees(id, action)) => {
                let result = client.change_worktrees_with_receipt(&id, action, receipt).and_then(|_| machines(client, Some(&id)));
                vec![Data::WorktreesChanged(id, result)]
            }
            Self::Machine(system::MachineAction::Sync(id)) => {
                client.sync_peer(&id)?;
                vec![Data::Done("Sync requested.")]
            }
            Self::Machine(system::MachineAction::CheckAccounts(id)) => {
                client.agents(Some(&id), true)?;
                client.machine_info(Some(&id), true)?;
                collect(client, &Page::Machine(id))?
            }
            Self::Machine(system::MachineAction::SignOut(id, harness)) => {
                client.agent_login(&harness, Some(&id), AgentLogin::SignOut)?;
                collect(client, &Page::Machine(id))?
            }
            Self::Machine(system::MachineAction::StopChats) => {
                client.stop_chats()?;
                vec![Data::Done("Agents on the gateway machine have been stopped.")]
            }
            Self::Machine(system::MachineAction::StopGateway) => {
                client.stop_gateway()?;
                vec![Data::Done("Gateway stopped. CLI sessions keep running. Run ap gateway start on the gateway machine to reconnect.")]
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
            Self::SaveAgent(mut draft) => {
                if let Some(own) = draft.exclude_machines.iter_mut().find(|id| &***id == "local") { *own = client.identity()?.node.id; }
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
                    builds_max: draft.builds_max,
                    seed: draft.seed,
                    traits: &draft.traits,
                    handles: draft.handles.lines().map(str::trim).filter(|line| !line.is_empty()).take(5).collect(),
                    hands_off: &draft.hands_off,
                    done_when: &draft.done_when,
                    projects: &draft.projects,
                    exclude_projects: &draft.exclude_projects,
                    exclude_machines: &draft.exclude_machines,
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
            Self::CrewHarnesses => match client.agents(None, false) {
                Ok(rows) => vec![Data::CrewHarnesses(rows.into_iter().filter(|row| row.installed && row.signed_in).map(|row| row.harness).collect())],
                Err(error) if error.kind == ErrorKind::SignedOut => return Err(error),
                Err(_) => Vec::new(),
            },
            Self::CrewConnectors { agent, rev, ids } => {
                vec![Data::CrewConnectors(client.set_crew_connectors(&agent, rev, &ids).map(crew_agent))]
            }
            Self::AnswerThread(mut answer) => {
                let result = client.answer_crew_thread(&mut answer);
                vec![Data::ThreadAnswered(answer, result)]
            }
            Self::EarlierThread(id, before) => {
                let page = earlier_thread(client, &id, before);
                vec![Data::ThreadEarlier(id, page)]
            }
            Self::StopThread(id) => {
                client.change_crew_thread(&id, "stop")?;
                collect(client, &Page::Thread(id, None))?
            }
            Self::ContinueThread(id) => {
                client.change_crew_thread(&id, "continue")?;
                collect(client, &Page::Thread(id, None))?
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
                ui::Action::SignOut => {
                    client.sign_out()?;
                    vec![Data::SignedOut]
                }
                ui::Action::SignOutEverywhere => {
                    client.sign_out_everywhere_with_receipt(receipt)?;
                    vec![Data::SignedOut]
                }
                ui::Action::Start(target, method) => {
                    let step = client.agent_login(&target.harness, target.node.as_deref(), AgentLogin::Start(&method));
                    login_data(target, step)
                }
                ui::Action::Paste(target, id, input) => {
                    let step = client.agent_login(&target.harness, target.node.as_deref(), AgentLogin::Submit(&id, &input));
                    login_data(target, step)
                }
                ui::Action::Cancel(target, id) => {
                    if target.harness.as_ref() == "github" && target.node.is_none() {
                        client.github_identity_login(GitHubLogin::Cancel(&id))?;
                    } else {
                        client.agent_login(&target.harness, target.node.as_deref(), AgentLogin::Cancel(&id))?;
                    }
                    vec![Data::Login(None)]
                }
                ui::Action::CheckAgents => vec![settings::agents(client, true)?, settings::shared_agents(client)?],
                ui::Action::FindAgent(harness) => {
                    let found = settings::find_agent(client, &harness);
                    vec![Data::FoundAgent(harness, found)]
                }
                ui::Action::ReadDefaults => vec![Data::Defaults(client.agent_defaults())],
                ui::Action::Globals(action) => vec![Data::Globals(client.global_action(None, None, action))],
                ui::Action::CheckLogin => return Err(ErrorKind::InvalidResponse.into()),
                ui::Action::ChangeDefault(setting, on) => {
                    vec![Data::DefaultChanged(client.change_agent_default(setting, on))]
                }
                ui::Action::AgentSignOut(target) => {
                    client.agent_login(
                        &target.harness,
                        target.node.as_deref(),
                        AgentLogin::SignOut,
                    )?;
                    vec![settings::agents(client, true)?, settings::shared_agents(client)?]
                }
                ui::Action::Sharing(enabled) => {
                    client.change_sharing(enabled)?;
                    vec![settings::network(client)?]
                }
                ui::Action::Public(action) => {
                    let report = client.change_public(action.change());
                    vec![Data::Public(action, report)]
                }
                ui::Action::Pane(action) => match action {
                    ui::PaneAction::Memory(id, change) => {
                        let result = change_memory(client, &id, &change);
                        vec![Data::MemoryChanged(id, result)]
                    }
                    ui::PaneAction::ReadMemory => vec![Data::Memory(memory(client))],
                    ui::PaneAction::Omp(key, change) => {
                        let (kind, value) = match &change {
                            ui::OmpChange::Reset => (None, ""),
                            ui::OmpChange::Toggle(value) => {
                                (Some("boolean"), if *value { "true" } else { "false" })
                            }
                            ui::OmpChange::Edit { kind, value } => {
                                (Some(kind.as_ref()), value.as_ref())
                            }
                        };
                        let result = client.edit_omp(&key, kind, value);
                        return Self::Settings(ui::Action::Pane(ui::PaneAction::Omp(key, change))).replayable_result(client, result);
                    }
                    ui::PaneAction::ReadOmp => vec![Data::Omp(settings::omp(client))],
                    ui::PaneAction::ReadOmpModels => vec![Data::OmpModels(client.omp_models())],
                    ui::PaneAction::OmpSignIn(_) => return Err(ErrorKind::InvalidResponse.into()),
                    ui::PaneAction::CreateGit(draft) => match client.create_git_identity(&draft) {
                        Ok(key) => vec![settings::git(client)?, Data::GitCreated(key)],
                        Err(error) => vec![Data::Sheet(Err(error), failure)],
                    },
                    ui::PaneAction::GitAliases(id, aliases) => sheet(client.set_git_aliases(&id, &aliases).and_then(|_| Ok(vec![settings::git(client)?])), failure),
                    ui::PaneAction::CreateGitKey { id, upload } => {
                        client.create_git_key(&id, upload)?;
                        vec![settings::git(client)?]
                    }
                    ui::PaneAction::UploadGitKey(id) => {
                        client.upload_git_key(&id)?;
                        vec![settings::git(client)?]
                    }
                    ui::PaneAction::DefaultGit(id) => {
                        client.default_git_identity(&id)?;
                        vec![settings::git(client)?]
                    }
                    ui::PaneAction::DeleteGit { id, remove_key } => {
                        client.delete_git_identity(&id, remove_key)?;
                        vec![settings::git(client)?]
                    }
                    ui::PaneAction::DisconnectGitHub(id) => {
                        client.disconnect_github_identity(&id)?;
                        vec![settings::git(client)?]
                    }
                    ui::PaneAction::GitEmail(id, email) => {
                        client.update_git_identity_email(&id, &email)?;
                        vec![settings::git(client)?]
                    }
                    ui::PaneAction::GitHubStart { target: purpose, scopes } => {
                        let target = ui::AgentTarget { harness: "github".into(), node: None };
                        match client.github_identity_login(GitHubLogin::Start(&scopes)).and_then(|step| step.ok_or(ErrorKind::InvalidResponse.into())) {
                            Ok(step) => vec![Data::Login(Some(settings::login(target, step, Some(purpose))))],
                            Err(error) => vec![Data::Sheet(Err(error), failure)],
                        }
                    }
                    ui::PaneAction::GitHubAttach { identity, login } => {
                        let attached = client.attach_github_identity(&identity, &login).and_then(|_| Ok(vec![settings::git(client)?]));
                        let mut rows = sheet(attached, failure);
                        if rows.len() > 1 { rows.push(Data::GitHubAttached(login)); }
                        rows
                    }
                    ui::PaneAction::ScanGit => vec![Data::GitImportChoices(client.git_import_candidates())],
                    ui::PaneAction::ImportGit { rows, default } => sheet(client.import_git_identities(&rows, default.as_deref()).and_then(|_| Ok(vec![settings::git(client)?])), failure),
                    ui::PaneAction::Connect(to) => vec![Data::ConnectionStarted(client.start_mcp_app_login(
                        &to.address, &to.label, "/settings/connections", &to.client_id, &to.client_secret, &to.modules,
                    ))],
                    ui::PaneAction::RevokeLogins => {
                        client.revoke_connections()?;
                        vec![settings::connections(client)?]
                    }
                    ui::PaneAction::StopConnectionWait => return Err(ErrorKind::InvalidResponse.into()),
                    ui::PaneAction::SaveSecret { id, kind, address, label, values, share, given } => sheet((|| {
                        use system_panes::{AGENT_APPROVAL, SecretKind};
                        if share && (kind != SecretKind::Variable || values.iter().any(|(name, _)| !system_panes::can_share_with_agents(name.trim()))) {
                            return Err(ErrorKind::InvalidResponse.into());
                        }
                        if id.is_none() && kind == SecretKind::Variable && client.connections()?.credentials.unwrap_or_default().iter()
                            .any(|row| row.kind.as_ref() == "env" && row.label.as_ref() == label.trim())
                        {
                            return Err(ErrorKind::Status(409).into());
                        }
                        // Agents stop getting the secret before it holds new values.
                        if let Some(id) = id.as_deref().filter(|_| given && !share) { client.change_connection_approval(id, AGENT_APPROVAL, false)?; }
                        let added = client.save_secret(id.as_deref(), kind, &address, &label, &values)?;
                        let error = if share && !given { client.change_connection_approval(&added.id, AGENT_APPROVAL, true).err() } else { None };
                        Ok(vec![settings::connections(client)?, Data::SecretSaved(error)])
                    })(), failure),
                    ui::PaneAction::Approval { credential, module, grant } => {
                        client.change_connection_approval(&credential, &module, grant)?;
                        vec![settings::connections(client)?]
                    }
                    ui::PaneAction::RenameConnection(id, label) => sheet(client.rename_connection(&id, &label).and_then(|_| Ok(vec![settings::connections(client)?])), failure),
                    ui::PaneAction::RemoveConnection(id) => {
                        client.remove_connection(&id)?;
                        vec![settings::connections(client)?]
                    }
                },
                ui::Action::OpenLogin(_)
                | ui::Action::Read
                | ui::Action::TerminalReader(_)
                | ui::Action::Notifications(_)
                | ui::Action::NotificationEvent(..)
                | ui::Action::SystemNotificationEvent(..)
                | ui::Action::TestNotification => {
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
        use ui::{Action, PaneAction};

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
                Ok(vec![settings::agents(client, false)?, settings::shared_agents(client)?])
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
            Self::Settings(Action::Pane(action @ (PaneAction::DeleteGit { .. } | PaneAction::DisconnectGitHub(_)))) => {
                let deleting = matches!(&action, PaneAction::DeleteGit { .. });
                let (PaneAction::DeleteGit { id, .. } | PaneAction::DisconnectGitHub(id)) = action else { unreachable!() };
                let data = settings::git(client)?;
                let Data::Git(Ok(rows)) = &data else { return Ok(vec![data]) };
                if rows.iter().any(|row| row.id == id && (deleting || row.github.as_ref().is_some_and(|github| github.connected))) {
                    return Err(ErrorKind::ReviewRequired.into());
                }
                Ok(vec![data])
            }
            Self::Settings(Action::Pane(PaneAction::RemoveConnection(id))) => {
                let data = settings::connections(client)?;
                let Data::Connections(Ok((_, rows))) = &data else { return Ok(vec![data]) };
                if rows.iter().any(|row| row.id == id) {
                    return Err(ErrorKind::ReviewRequired.into());
                }
                Ok(vec![data])
            }
            _ => Err(ErrorKind::InvalidResponse.into()),
        }
    }
}

fn usage_part(client: &mut Client, part: system::UsagePart) -> Data {
    match part {
        system::UsagePart::Tokens => Data::Usage(usage(client)),
        system::UsagePart::Limits => Data::Limits(usage::limits(client)),
    }
}

pub(super) fn refresh_open(
    client: &mut Client,
    page: &Page,
    topics: app_core::events::Queries,
) -> Result<Vec<Data>, Error> {
    use app_core::events::Queries as Q;
    if topics == Q::ALL {
        return collect(client, page);
    }
    let affected = match page {
        Page::Usage => {
            let mut rows = Vec::new();
            if topics.contains(Q::USAGE) { rows.push(usage_part(client, system::UsagePart::Tokens)); }
            if topics.contains(Q::LIMITS) { rows.push(usage_part(client, system::UsagePart::Limits)); }
            return Ok(rows);
        }
        Page::Machines | Page::Machine(_) => Q::NODES.union(Q::AGENTS),
        Page::Problems(_) => Q::ISSUES.union(Q::AGENTS).union(Q::STATUS).union(Q::DEFAULTS),
        Page::Project(target) => {
            let affected = Q::PROJECTS.union(Q::CHECKOUT).union(Q::MCP);
            if !topics.contains(affected) && topics.contains(Q::PACKAGES) { return Ok(vec![project_globals(client, target, GlobalAction::Read)]); }
            affected
        }
        Page::Memory => Q::MEMORY,
        Page::Settings => {
            let mut rows = Vec::new();
            if topics.contains(Q::AGENTS.union(Q::STATUS)) { rows.push(settings::network(client)?); }
            if topics.contains(Q::AGENTS) { rows.push(settings::agents(client, false)?); rows.push(settings::shared_agents(client)?); }
            if topics.contains(Q::DEFAULTS) { rows.push(Data::Defaults(client.agent_defaults())); }
            if topics.contains(Q::PACKAGES) { rows.push(Data::Globals(client.global_action(None, None, GlobalAction::Read))); }
            if topics.contains(Q::GIT) { rows.push(settings::git(client)?); }
            if topics.contains(Q::MCP) { rows.push(settings::connections(client)?); }
            if topics.contains(Q::OMP) { rows.push(Data::Omp(settings::omp(client))); }
            if topics.contains(Q::ISSUES) { rows.push(Data::Problems(OPEN_PROBLEMS, read_problems(client, &OPEN_PROBLEMS))); }
            return Ok(rows);
        }
        Page::CrewEditor if !topics.contains(Q::CREW) => {
            let mut rows = Vec::new();
            if topics.contains(Q::MCP) { rows.push(crew_connections(client)); }
            if topics.contains(Q::MEMORY) { rows.push(Data::Memory(memory(client))); }
            return Ok(rows);
        }
        Page::Crew | Page::CrewEditor => Q::CREW,
        Page::Thread(id, context) => {
            if topics.contains(Q::CREW) || context.is_some() && topics.contains(Q::MEMORY) {
                let mut rows = collect(client, page)?;
                if topics.contains(Q::MEMORY) { rows.push(Data::Memory(memory(client))); }
                return Ok(rows);
            }
            if topics.contains(Q::MEMORY) { return Ok(vec![Data::Memory(memory(client))]); }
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
        Page::Usage => vec![usage_part(client, system::UsagePart::Tokens), usage_part(client, system::UsagePart::Limits)],
        Page::Project(target) => vec![
            Data::Project(target.clone(), project(client, target).map(|details| ProjectReply::Details(details, false)), "Couldn't load project"),
            project_globals(client, target, GlobalAction::Read),
        ],
        Page::Machines => vec![Data::Machines(machines(client, None)?)],
        Page::Machine(id) => vec![Data::Machines(machines(client, Some(id))?)],
        Page::Settings => settings::collect(client)?,
        Page::Memory => vec![Data::Memory(memory(client))],
        Page::Problems(query) => {
            let mut rows = collect(client, &Page::Settings)?;
            if *query != OPEN_PROBLEMS { rows.push(Data::Problems(query.clone(), read_problems(client, query))); }
            rows
        }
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

/// What `page` can show without, read after it.
pub(super) fn late(client: &mut Client, page: &Page) -> Option<Result<Vec<Data>, Error>> {
    match page {
        Page::Settings | Page::Problems(_) => Some(settings::late(client)),
        Page::CrewEditor | Page::Thread(..) => Some(Ok(vec![Data::Memory(memory(client))])),
        _ => None,
    }
}

/// A sheet's request: what it changed and that it is done, or why the sheet stays.
fn sheet(result: Result<Vec<Data>, Error>, failure: &'static str) -> Vec<Data> {
    match result {
        Ok(mut rows) => { rows.push(Data::Sheet(Ok(()), failure)); rows }
        Err(error) => vec![Data::Sheet(Err(error), failure)],
    }
}

fn login_data(target: ui::AgentTarget, step: Result<Option<system_actions::LoginStep>, Error>) -> Vec<Data> {
    vec![match step {
        Ok(step) => Data::Login(step.map(|step| settings::login(target, step, None))),
        Err(error) => Data::Sheet(Err(error), "Couldn't update the agent sign-in"),
    }]
}

/// The global packages of a project's folder, asked of its machine.
fn project_globals(client: &mut Client, target: &Target, action: GlobalAction) -> Data {
    let reply = client.global_action(Some(&target.machine), Some(&target.directory), action);
    let result = if reply.signed_out() { Err(ErrorKind::SignedOut.into()) } else { Ok(ProjectReply::Globals(reply)) };
    Data::Project(target.clone(), result, "Couldn't update global packages")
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
    let git = client.project_git(target);
    if matches!(&git, Err(error) if error.kind == ErrorKind::SignedOut) {
        return Err(git.err().unwrap());
    }
    Ok(Details { row, apps, vault, vault_needs_update, git })
}

fn change_memory(client: &mut Client, id: &str, change: &ui::MemoryChange) -> Result<(), Error> {
    use ui::MemoryChange::*;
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

fn memory(client: &mut Client) -> Result<Vec<ui::Fact>, Error> {
    let mut rows = client.crew_memories()?.memories.unwrap_or_default();
    // A name that can't be read leaves its ID; the facts themselves stay readable.
    let agents = match client.crew_agents() {
        Err(error) if error.kind == ErrorKind::SignedOut => return Err(error),
        result => result.ok().and_then(|rows| rows.agents).unwrap_or_default(),
    };
    let threads = match client.crew_threads() {
        Err(error) if error.kind == ErrorKind::SignedOut => return Err(error),
        result => result.ok().and_then(|rows| rows.threads).unwrap_or_default(),
    };
    let agent = |id: &str| agents.iter().find(|agent| agent.id.as_ref() == id).map_or_else(|| id.into(), |agent| agent.name.clone());
    let now = now();
    rows.sort_by_key(|row| (
        ["owner", "agent", "project"].iter().position(|scope| *scope == row.scope.as_ref()).unwrap_or(3),
        !row.pinned,
    ));
    Ok(rows.into_iter().filter_map(|row| {
        let state = match row.status.as_ref() {
            "active" => ui::MemoryState::Active,
            "proposed" | "unsure" => ui::MemoryState::Proposed,
            "forgotten" => ui::MemoryState::Forgotten,
            "superseded" => ui::MemoryState::Replaced,
            _ => return None,
        };
        let scope: Box<str> = match row.scope.as_ref() {
            "owner" => "You".into(),
            "agent" => agent(&row.scope_id),
            "thread" => threads.iter().find(|thread| thread.id == row.scope_id).map_or_else(|| "a deleted thread".into(), |thread| thread.title.clone()),
            _ => basename(row.scope_id.strip_prefix("folder:").unwrap_or(&row.scope_id)).into(),
        };
        let from = threads.iter().find(|thread| thread.id == row.source_thread && valid_id(&thread.id) && thread.title != scope)
            .map(|thread| (thread.id.clone(), thread.title.clone()));
        let source = if row.stated { "you said" } else { "guessed" };
        let source = app_core::time::utc_time_ms(&row.recorded_at).map_or_else(|| source.into(), |at| format!("{source} · {}", short_age((at / 1000) as i64, now)));
        let (lead, before) = match state {
            ui::MemoryState::Proposed => {
                let scope = if row.scope.as_ref() == "owner" { "all agents" } else { &scope };
                (Some(format!("{} proposes · for {scope}", agent(&row.author)).into()), String::new())
            }
            ui::MemoryState::Active => (None, format!("{scope} · ")),
            ui::MemoryState::Forgotten => (None, format!("{scope} · forgotten · ")),
            ui::MemoryState::Replaced => (None, format!("{scope} · replaced · ")),
        };
        let link = if from.is_some() { " · from " } else { "" };
        Some(ui::Fact {
            id: row.id, text: row.text, lead, from, pinned: row.pinned, state,
            line: format!("{scope} · {source}").into(), meta: [before.into(), format!("{source}{link}").into()],
            scope: row.scope, scope_id: row.scope_id, author: row.author, supersedes: row.supersedes,
        })
    }).collect())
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
    let agents: Vec<_> = agents.into_iter().map(crew_agent).collect();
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
                let last = row.last_item.as_ref();
                let last_message = last.map(item_words).unwrap_or_default().into();
                // The person's own post has no agent.
                let last_author = last.and_then(|item| if item.author_kind.as_ref() == "owner" { Some("".into()) } else { Some(item.author_id.clone()).filter(|id| !id.is_empty()) });
                let asking_agent = row.asking_agent.or_else(|| Some(row.asks.as_array().and_then(|asks| asks.first()?.get("author_id")?.as_str())?.into())).unwrap_or_default();
                let working_agent = row.working.get("agent_id").and_then(|id| id.as_str()).map_or(row.working_agent, Box::from);
                crew::Thread {
                    id: row.id,
                    title: row.title,
                    last_message,
                    members,
                    needs_you,
                    working,
                    working_agent,
                    asking_agent,
                    lead: row.lead,
                    last_author,
                    working_builds: row.working_builds.unwrap_or_default(),
                    last_turn: row.last_turn.unwrap_or_default(),
                    replied: Vec::new(),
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

/// The words an item shows in a list: its text, question or objective.
fn item_words(item: &threads::Item) -> &str {
    let field = |key| item.body.get(key).and_then(|value| value.as_str().or_else(|| value.get("text")?.as_str())).filter(|text| !text.is_empty());
    ["text", "question", "prompt", "objective", "title"].into_iter().find_map(field).unwrap_or_default()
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
        traits: row.traits.unwrap_or_default(),
        handles: row.handles.unwrap_or_default(),
        hands_off: row.hands_off,
        done_when: row.done_when,
        projects: row.projects.unwrap_or_default(),
        exclude_projects: row.exclude_projects.unwrap_or_default(),
        exclude_machines: row.exclude_machines.unwrap_or_default(),
        retired: row.retired_at.is_some(),
        connectors: row.connectors.unwrap_or_default(),
        job: row.job,
        instructions: row.instructions,
        builds,
        builds_max: row.builds_max,
        harness: row.harness,
        model: row.model,
        workspace: row.workspace.filter(|workspace| valid_id(&workspace.node) && !workspace.path.is_empty())
            .map(|workspace| Target { machine: workspace.node, directory: workspace.path }),
        ..Default::default()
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
    let items = data.items.as_deref().unwrap_or_default();
    let selected = context.and_then(|key| {
        let (agent, post) = key.split_once('@').map_or((key, None), |(agent, post)| (agent, Some(post)));
        replies(items).filter(|item| item.author_id.as_ref() == agent && post.is_none_or(|post| item.turn_id.as_deref() == Some(post) || post.parse() == Ok(item.seq))).last()
    });
    // With no reply inspected, the last turn says which coding agent Auto picked.
    let turn = match (context, selected) {
        (Some(_), Some(item)) => Some((item.author_id.as_ref(), item.turn_id.clone().unwrap_or_else(|| item.seq.to_string().into()))),
        (Some(_), None) => None,
        (None, _) => turns.last().map(|turn| (turn.agent_id.as_ref(), turn.id.clone())),
    };
    let receipt = if let Some((agent, turn)) = turn {
        let inspecting = context.is_some();
        let receipt = client.crew_receipt(id, &turn);
        let mut context = crew::Context {
            key: context.unwrap_or(agent).into(),
            sent: selected.map(|item| first_text(item, &["text"]).into()).filter(|text: &Box<str>| !text.is_empty()),
            turn_session: turns.iter().find(|row| row.id == turn).and_then(|row| row.session_id.clone()),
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
            context.instructions = row.instructions.map(|text| text.split_whitespace().collect::<Vec<_>>().join(" ").into());
            context.summary = row.summary;
            context.usage = row.usage.and_then(|usage| usage.used.zip(usage.size));
            context.harness = row.harness.filter(|value| !value.is_empty());
            context.harness_reason = row.harness_reason.filter(|value| !value.is_empty());
            context.detail = row.detail;
            }
        }
        if inspecting && context.detail.context_start_seq.is_none() {
            context.detail.context_start_seq = items.iter().find(|item| item.kind.as_ref() == "message").map(|item| item.seq);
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
    Ok(Data::Thread(id.into(), receipt, CrewFeed { activity, ..crew_feed(items, agents) }))
}

fn earlier_thread(client: &mut Client, id: &str, before: u64) -> Result<CrewFeed, Error> {
    let Data::Crew(agents, _) = crew(client)? else { return Err(ErrorKind::NeedsUpdate.into()) };
    let mut items = client.crew_items(id, Some(before.saturating_sub(201)))?.items.unwrap_or_default();
    items.retain(|item| item.seq < before);
    Ok(crew_feed(&items, &agents))
}

impl CrewFeed {
    /// Puts the older posts of `old` before its own, unless posts between the two were never read.
    // shortcut: older posts are not read again, so a build that ends there keeps its old state until the thread is reopened.
    pub fn follow(&mut self, mut old: CrewFeed) {
        let first = self.span.0;
        if old.span.0 >= first || old.span.1 + 1 < first { return; }
        old.rows.retain(|row| row.id < first);
        old.posts.retain(|post| post.id < first);
        self.span.0 = old.span.0;
        self.older += old.rows.len();
        self.rows.splice(0..0, old.rows);
        self.posts.splice(0..0, old.posts);
    }

    /// Keeps the person's message in its place until the log is read again.
    pub fn posted(&mut self, text: &str) {
        if self.rows.iter().rfind(|row| row.kind == RowKind::User).is_some_and(|row| row.text == text) { return; }
        let id = self.posts.last().map_or(1, |post| post.id + 1);
        self.rows.push(Row { id, kind: RowKind::User, text: text.into(), ..Row::default() });
        self.posts.push(crew::Post { id, by: "owner".into(), kind: crew::PostKind::Yours });
    }
}

/// "9:05 PM", here, for a Unix time in milliseconds.
pub(super) fn hour_and_minute(at: u64) -> app_core::text::Text { usage::clock(at as i64 / 1000).unwrap_or_default() }

/// The messages with which an agent takes the word.
fn replies(items: &[threads::Item]) -> impl Iterator<Item = &threads::Item> {
    let mut speaker = "";
    items.iter().filter(move |item| {
        if item.kind.as_ref() != "message" { return false; }
        let before = std::mem::replace(&mut speaker, if item.author_kind.as_ref() == "agent" { &item.author_id } else { "" });
        !speaker.is_empty() && before != speaker
    })
}

fn first_text<'a>(item: &'a threads::Item, keys: &[&str]) -> &'a str {
    let field = |key: &&str| item.body.get(*key).and_then(|value| value.as_str().or_else(|| value.get("text")?.as_str())).filter(|text| !text.is_empty());
    keys.iter().find_map(field).unwrap_or_default()
}

fn crew_activity(turns: &[threads::Turn], now: u64) -> Option<crew::TurnActivity> {
    let turn = turns.iter().find(|turn| turn.status.as_deref() == Some("running"))
        .or_else(|| turns.iter().find(|turn| turn.status.as_deref() == Some("queued")))
        .or_else(|| turns.last().filter(|turn| turn.status.as_deref() == Some("completed")))?;
    let done = turn.status.as_deref() == Some("completed");
    let timestamp = if done { &turn.ended_at } else { &turn.started_at };
    let elapsed = timestamp.as_deref().and_then(app_core::time::utc_time_ms)
        .map(|time| now.saturating_sub(time) as f64 / 1000.0);
    if done && elapsed.is_none_or(|age| age >= 2.4) {
        return None;
    }
    Some(crew::TurnActivity { id: turn.id.clone(), agent: turn.agent_id.clone(), elapsed, done, ..Default::default() })
}

/// A thread's items as its log shows them.
fn crew_feed(items: &[threads::Item], agents: &[crew::Agent]) -> CrewFeed {
    use crew::{Ask, AskKind, Post, PostKind, Saved};
    let mut feed = CrewFeed { span: (items.first().map_or(0, |item| item.seq), items.last().map_or(0, |item| item.seq)), ..CrewFeed::default() };
    let words = |value: Option<&threads::Value>| Box::<str>::from(value.and_then(|value| value.as_str()).unwrap_or_default());
    let list = |value: Option<&threads::Value>| value.and_then(|value| value.as_array()).into_iter().flatten().filter_map(|value| Some(Box::<str>::from(value.as_str()?))).collect::<Vec<_>>();
    let answers: HashMap<u64, &threads::Item> = items.iter().filter(|item| item.kind.as_ref() == "answer")
        .filter_map(|item| Some((item.reply_to.or_else(|| item.body.get("reply_to")?.as_u64())?, item))).collect();
    let mut builds = HashMap::<Box<str>, usize>::new();
    let mut first = replies(items).map(|item| item.seq).peekable();
    for item in items {
        let field = |key: &str| words(item.body.get(key));
        let who = crew::agent_name(agents, &item.author_id);
        let mut row = Row { id: item.seq, kind: RowKind::Notice, ..Row::default() };
        let kind = match (item.kind.as_ref(), item.author_kind.as_ref()) {
            ("message", "owner") => {
                (row.kind, row.text) = (RowKind::User, first_text(item, &["text", "message"]).into());
                row.attachments = item.body.get("images").and_then(|images| images.as_array()).into_iter().flatten().filter_map(|image| {
                    let sha = words(image.get("sha"));
                    let file = !words(image.get("mime")).is_empty() && !words(image.get("mime")).starts_with("image/");
                    (!sha.is_empty()).then(|| app_core::conversation::Attachment { sha, name: words(image.get("name")), size: None, file })
                }).collect();
                PostKind::Yours
            }
            ("message", "agent") => {
                (row.kind, row.text) = (RowKind::Agent, first_text(item, &["text", "message"]).into());
                if !feed.replied.contains(&item.author_id) { feed.replied.push(item.author_id.clone()); }
                let first = first.next_if_eq(&item.seq).is_some();
                if first { feed.latest = Some((item.author_id.clone(), item.seq)); }
                PostKind::Reply { first }
            }
            (kind @ ("question" | "build_request"), _) => {
                let build = kind == "build_request";
                let answer = ["decision", "answer"].iter().find_map(|key| item.body.get(*key)?.as_str())
                    .or_else(|| answers.get(&item.seq)?.body.get("value")?.as_str());
                if answer.is_none() && !answers.contains_key(&item.seq) && item.body.get("answered").and_then(|value| value.as_bool()) != Some(true) {
                    let kind = if build {
                        AskKind::Build {
                            objective: first_text(item, &["objective", "summary"]).into(), scope: field("scope"), project: field("project_key"),
                            machine: field("machine"), harness: field("harness"), done_when: field("done_when"),
                        }
                    } else {
                        let mut options = list(item.body.get("options"));
                        options.retain(|option| !option.trim().is_empty());
                        options.dedup();
                        AskKind::Question { text: Some(first_text(item, &["question", "prompt", "text"])).filter(|text| !text.is_empty()).unwrap_or("Input needed").into(), options }
                    };
                    feed.asks.push(Ask { seq: item.seq, by: item.author_id.clone(), kind });
                    continue;
                }
                row.text = if build {
                    let objective = field("objective");
                    let verdict = match answer {
                        Some("start") => "Allowed".into(),
                        Some("not now") => "Denied".into(),
                        Some(answer) => format!("Answered {answer}"),
                        None => "Answered".into(),
                    };
                    if objective.is_empty() { verdict } else { format!("{verdict}: {objective}") }
                } else {
                    format!("Answered: {}", answer.unwrap_or("—"))
                };
                PostKind::Settled(row.text.as_str().into())
            }
            ("build", _) => {
                let session = field("session_id");
                // The start and each state change post an item: one card per session, at its first place, with the newest words.
                if let Some(PostKind::Build { node, title, state, result, .. }) = builds.get(&session).map(|index| &mut feed.posts[*index].kind) {
                    for (key, value) in [("machine", node), ("title", title), ("state", state), ("result", result)] {
                        if item.body.get(key).is_some() { *value = field(key); }
                    }
                    continue;
                }
                if !session.is_empty() { builds.insert(session.clone(), feed.posts.len()); }
                row.text = if field("title").is_empty() { "Build".into() } else { field("title").into() };
                PostKind::Build { node: field("machine"), session, title: field("title"), state: field("state"), result: field("result") }
            }
            ("handoff", _) => {
                let from = Some(field("from")).filter(|id| !id.is_empty()).unwrap_or_else(|| item.author_id.clone());
                let messages = item.body.get("messages").and_then(|value| value.as_array()).into_iter().flatten().map(|row| (words(row.get("by")), words(row.get("text")))).collect();
                row.text = format!("{} → {} {}", crew::agent_name(agents, &from), crew::agent_name(agents, &field("to")), field("objective"));
                PostKind::Handoff { from, to: field("to"), objective: field("objective"), state: field("state"), messages }
            }
            ("memory_used", _) => {
                let ids = list(item.body.get("ids"));
                if ids.is_empty() { continue; }
                PostKind::Used(ids)
            }
            ("memory", _) if item.body.get("action").and_then(|value| value.as_str()) == Some("skill_saved") => {
                if field("name").is_empty() { continue; }
                row.text = format!("{who} learned skill {}", field("name"));
                PostKind::Line(row.text.as_str().into())
            }
            ("memory", _) => {
                let change = match field("action").as_ref() { "proposed" => Saved::Proposed, "forget_requested" => Saved::ForgetRequested, _ => Saved::Remembered };
                row.text = field("text").into();
                PostKind::Memory { id: field("memory_id"), change, text: field("text") }
            }
            (kind @ ("wake" | "summary"), _) => {
                let text = first_text(item, if kind == "wake" { &["name", "trigger", "kind"] } else { &["text"] });
                if kind == "summary" && text.is_empty() { continue; }
                row.text = if kind == "summary" { format!("Summary: {text}") } else { format!("Woke · {}", if text.is_empty() { "wake" } else { text }) };
                PostKind::Line(row.text.as_str().into())
            }
            ("notice", _) => {
                let text = first_text(item, &["text"]);
                let stopped = item.body.get("can_continue").and_then(|value| value.as_bool()) == Some(true) || text.to_ascii_lowercase().contains("stopped after");
                let continued = items.iter().any(|row| row.kind.as_ref() == "handoff" && row.reply_to == Some(item.seq) && row.op_id.as_deref().is_some_and(|id| id.starts_with("continue:")));
                row.text = text.into();
                let previous = crew::CHARTER.into_iter().filter_map(|key| {
                    let old = item.body.get("previous")?.get(key)?;
                    Some((key, if old.is_array() { list(Some(old)).join("\n").into() } else { words(Some(old)) }))
                }).collect();
                PostKind::Notice { text: text.into(), can_continue: stopped && !continued, previous }
            }
            _ => continue,
        };
        row.prepare_markdown(false);
        if row.kind == RowKind::User { crew::dispatch::link_mentions(agents, &mut row); }
        feed.rows.push(row);
        let named = if matches!(kind, PostKind::Notice { .. }) { field("agent_id") } else { Box::default() };
        feed.posts.push(Post { id: item.seq, by: if named.is_empty() { item.author_id.clone() } else { named }, kind });
    }
    feed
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

#[test]
fn earlier_crew_posts_stay_when_the_latest_page_is_read_again() {
    let page = |seqs: std::ops::RangeInclusive<u64>| crew_feed(&seqs.map(|seq| threads::Item {
        seq, kind: "message".into(), author_kind: "owner".into(), body: r#"{"text":"Post"}"#.parse().unwrap(), ..Default::default()
    }).collect::<Vec<_>>(), &[]);
    let ids = |feed: &CrewFeed| feed.rows.iter().map(|row| row.id).collect::<Vec<_>>();
    let mut feed = page(4..=6);
    feed.follow(page(1..=3));
    assert_eq!((ids(&feed), feed.span, feed.older), ((1..=6).collect(), (1, 6), 3));
    let mut again = page(5..=7);
    again.follow(feed);
    assert_eq!((ids(&again), again.posts.len(), again.span, again.older), ((1..=7).collect(), 7, (1, 7), 4));
    let mut far = page(20..=21);
    far.follow(again);
    assert_eq!((ids(&far), far.span.0), (vec![20, 21], 20));
}

#[cfg(any(test, all(target_os = "macos", feature = "counting")))]
pub(super) fn crew_ask_fixture() -> Vec<crew::Ask> {
    let item = |seq, author: &str, kind: &str, reply_to, body: &str| threads::Item { seq, author_id: author.into(), kind: kind.into(), reply_to, body: body.parse().unwrap(), ..Default::default() };
    crew_feed(&[
        item(4, "", "question", None, r#"{"prompt":"Which branch?"}"#),
        item(5, "", "answer", Some(4), "{}"),
        item(7, "", "question", None, r#"{"question":"Which repo?","answer":"Fixture repo"}"#),
        item(6, "Moss", "build_request", None, r#"{"objective":"Verify fixture"}"#),
    ], &[]).asks
}

#[cfg(any(test, all(target_os = "macos", feature = "counting")))]
pub(super) fn crew_choice_fixture() -> Vec<crew::Ask> {
    crew_feed(&[threads::Item {
        seq: 8, kind: "question".into(),
        body: r#"{"question":"Which branch?","options":["main","review","review",""]}"#.parse().unwrap(),
        ..Default::default()
    }], &[]).asks
}

#[cfg(any(test, all(target_os = "macos", feature = "counting")))]
pub(super) fn crew_timeline_fixture() -> CrewFeed {
    let item = |seq, kind: &str, body: &str| threads::Item {
        seq,
        kind: kind.into(),
        body: body.parse().unwrap(),
        ..Default::default()
    };
    crew_feed(&[
        item(1, "build", r#"{"machine":"desk","session_id":"build-a","title":"Check tests","state":"working"}"#),
        item(2, "wake", r#"{"trigger":"Review results"}"#),
        item(3, "handoff", r#"{"from":"dana","to":"moss","objective":"Review the branch"}"#),
        item(4, "memory", r#"{"action":"skill_saved","name":"Build checks"}"#),
        item(5, "build", r#"{"machine":"desk","session_id":"build-a","state":"finished","result":"Passed"}"#),
    ], &[])
}

#[cfg(test)]
#[test]
fn crew_builds_keep_their_place_and_show_the_latest_state() {
    let feed = crew_timeline_fixture();
    assert_eq!(feed.rows.iter().map(|row| row.id).collect::<Vec<_>>(), [1, 2, 3, 4]);
    assert!(matches!(&feed.posts[0].kind, crew::PostKind::Build { node, session, title, state, result }
        if [node, session, title, state, result].map(Box::as_ref) == ["desk", "build-a", "Check tests", "finished", "Passed"]));
    let text: Vec<_> = feed.rows.iter().map(|row| row.text.as_str()).collect();
    assert_eq!(text, ["Check tests", "Woke · Review results", "dana → moss Review the branch", " learned skill Build checks"]);
}

#[cfg(test)]
#[test]
fn a_reply_names_its_agent_once_until_somebody_else_speaks() {
    let agents = [crew::Agent { id: "dana".into(), name: "Dana".into(), ..Default::default() }, crew::Agent { id: "moss".into(), name: "Moss".into(), ..Default::default() }];
    let item = |seq, author_kind: &str, author: &str, text: &str| threads::Item { seq, author_kind: author_kind.into(), author_id: author.into(), kind: "message".into(), body: format!(r#"{{"text":"{text}"}}"#).parse().unwrap(), ..Default::default() };
    let feed = crew_feed(&[
        item(1, "owner", "owner", "Ask @moss, not a@dana"), item(2, "agent", "dana", "one"), item(3, "agent", "dana", "two"),
        item(4, "agent", "moss", "three"), item(5, "owner", "owner", "ok"), item(6, "agent", "moss", "four"),
    ], &agents);
    let first: Vec<_> = feed.posts.iter().map(|post| matches!(post.kind, crew::PostKind::Reply { first: true })).collect();
    assert_eq!(first, [false, true, false, true, false, true]);
    assert_eq!(feed.latest, Some(("moss".into(), 6)));
    let app_core::markdown::Block::Paragraph(spans) = &feed.rows[0].markdown.as_ref().unwrap().blocks[0] else { panic!("expected one paragraph") };
    let links: Vec<_> = spans.iter().map(|span| (span.range.clone(), span.link.is_some())).collect();
    assert_eq!(links, [(0..4, false), (4..9, true), (9..21, false)]);
}

const OPEN_PROBLEMS: problems::Query = problems::Query::List(problems::Status::Open);

fn read_problems(client: &mut Client, query: &problems::Query) -> Result<system::problems::Response, Error> {
    Ok(match client.problems(query)? {
        problems::Response::List(rows) => system::problems::Response::List(rows.into_iter().map(|issue| problem_named(issue, &[])).collect()),
        problems::Response::Detail(issue) => system::problems::Response::Detail(problem(client, issue)),
    })
}

/// A problem with its machines named; an ID stands in for a machine that cannot be read.
fn problem(client: &mut Client, issue: problems::Issue) -> system::problems::Problem {
    let mut machines = client.nodes().unwrap_or_default();
    machines.extend(client.identity().ok().map(|identity| identity.node));
    problem_named(issue, &machines)
}

fn problem_named(issue: problems::Issue, machines: &[app_core::store::Gateway]) -> system::problems::Problem {
    let name = |id: &str| machines.iter().find(|node| node.id.as_ref() == id).map(|node| node.name.as_ref());
    let time = |text: &str| app_core::time::utc_time_ms(text).map(|at| (at / 1000) as i64);
    let shown = |text: &str| time(text).map_or_else(|| text.into(), |at| usage::full_time(at).into());
    let last = time(&issue.last_seen).map_or(String::new(), |at| format!(" · {}", relative_time(at, now())));
    system::problems::Problem {
        seen: format!("{} · {}{last}", plural(issue.count, "occurrence"), plural(issue.counts.len() as u64, "machine")).into(),
        count: grouped(issue.count).into(),
        machines: issue.counts.iter().map(|row| name(&row.node_id).unwrap_or(&row.node_id)).collect::<Vec<_>>().join(", ").into(),
        first: shown(&issue.first_seen),
        last: shown(&issue.last_seen),
        counts: issue.counts.iter().map(|row| [
            name(&row.node_id).unwrap_or("Machine").into(),
            row.node_id.clone(),
            format!(" · {} · {}", plural(row.count, "occurrence"), if row.last_version.is_empty() { "Version unknown" } else { &row.last_version }).into(),
        ]).collect(),
        issue,
    }
}

/// 1234567 as "1,234,567"
fn grouped(value: u64) -> String {
    let digits = value.to_string();
    let mut text = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index != 0 && (digits.len() - index) % 3 == 0 { text.push(','); }
        text.push(digit);
    }
    text
}

fn plural(count: u64, word: &str) -> String {
    format!("{count} {word}{}", if count == 1 { "" } else { "s" })
}

fn basename(path: &str) -> &str {
    path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or_default()
}

/// "2 hours ago", "yesterday": the largest unit that fits, rounded.
pub(crate) fn relative_time(at: i64, now: i64) -> String {
    const UNITS: [(&str, i64); 7] = [
        ("year", 365 * 86_400), ("month", 30 * 86_400), ("week", 7 * 86_400), ("day", 86_400), ("hour", 3_600), ("minute", 60), ("second", 1),
    ];
    let seconds = now - at;
    let (unit, size) = UNITS.into_iter().find(|(_, size)| seconds.abs() >= *size).unwrap_or(("second", 1));
    let count = (seconds as f64 / size as f64 + 0.5).floor() as i64;
    match (count, unit) {
        (0, _) => "now".into(),
        (1, "day") => "yesterday".into(),
        (-1, "day") => "tomorrow".into(),
        (1, "year" | "month" | "week") => format!("last {unit}"),
        (-1, "year" | "month" | "week") => format!("next {unit}"),
        (1.., _) => format!("{} ago", plural(count as u64, unit)),
        _ => format!("in {}", plural(count.unsigned_abs(), unit)),
    }
}

/// "now", "12 m", "2 h", "3 d".
fn short_age(at: i64, now: i64) -> String {
    let minutes = (now - at + 30).max(0) / 60;
    let hours = (minutes + 30) / 60;
    match minutes {
        0 => "now".into(),
        1..60 => format!("{minutes} m"),
        _ if hours < 48 => format!("{hours} h"),
        _ => format!("{} d", (hours + 12) / 24),
    }
}

#[cfg(test)]
#[test]
fn ages_match_the_words_of_the_web_app() {
    let ago = |seconds| relative_time(0, seconds);
    assert_eq!([ago(0), ago(1), ago(90), ago(7_200), ago(86_400), ago(3 * 86_400), ago(8 * 86_400), ago(-7_200)],
        ["now", "1 second ago", "2 minutes ago", "2 hours ago", "yesterday", "3 days ago", "last week", "in 2 hours"]);
    assert_eq!([0, 29, 720, 7_200, 6 * 86_400].map(|age| short_age(0, age)), ["now", "now", "12 m", "2 h", "6 d"]);
    assert_eq!((basename("/work/demo/"), basename("C:\\work\\demo"), basename("")), ("demo", "demo", ""));
}

pub(crate) fn harness_name(id: &str) -> &str {
    match id {
        "claude" => "Claude",
        "codex" => "Codex",
        "grok" => "Grok",
        "cursor" | "agent" => "Cursor CLI",
        "opencode" => "OpenCode",
        "omp" => "Oh My Pi",
        "agy" => "Antigravity",
        _ => id,
    }
}

#[test]
fn crew_activity_uses_the_turn_clock() {
    let mut turn = threads::Turn { id: "turn".into(), agent_id: "dana".into(), status: Some("running".into()), started_at: Some("1970-01-01T00:00:04.25Z".into()), ..Default::default() };
    assert_eq!(crew_activity(std::slice::from_ref(&turn), 19_250).unwrap().elapsed, Some(15.0));
    turn.status = Some("completed".into());
    turn.ended_at = Some("1970-01-01T00:00:19Z".into());
    assert!(crew_activity(std::slice::from_ref(&turn), 19_500).unwrap().done);
    assert!(crew_activity(std::slice::from_ref(&turn), 22_000).is_none());
}
