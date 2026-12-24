//! Dispatch a new-session sheet's gateway reads and track its optimistic start row.
use crate::network::{Command, NetWorker};
use app_core::client::{Client, Error, ErrorKind};
use app_core::readers::launch::Start;
use app_core::store::{LaunchStep, SessionRow, Store};
use app_ui::{
    shell::{
        new_session::{Data, Read},
        Shell,
    },
    Route,
};

pub(super) fn read(client: &mut Client, node: &str, request: &Read) -> Result<Data, Error> {
    match request {
        Read::Recent => {
            // The sheet is of no use without these, and a gateway that restarts is back within seconds.
            let mut waits = [250, 1000, 2500].into_iter();
            let projects = loop {
                match client.projects(Some(node)) {
                    Err(Error { kind: ErrorKind::Unreachable | ErrorKind::Status(502..=504), .. }) if let Some(wait) = waits.next() => {
                        std::thread::sleep(std::time::Duration::from_millis(wait));
                    }
                    projects => break projects?,
                }
            };
            Ok(Data::Recent(projects))
        }
        Read::Agents => Ok(Data::Agents(client.agents(Some(node), false).unwrap_or_default(), client.start_identities().unwrap_or_default())),
        Read::Browse(path) => client.browse_folders(node, path).map(Data::Browse),
        Read::CreateFolder { parent, name } => client.create_start_folder(node, parent, name).map(Data::CreatedFolder),
        Read::Found => client.found_folders(node).map(Data::Found),
        Read::Elsewhere(node) => {
            let mut rows = client.projects(Some(node))?;
            rows.extend(client.found_folders(node).unwrap_or_default());
            Ok(Data::Elsewhere(rows))
        }
        Read::Options(target) => client.start_options(node, target, "").map(|(mut options, commands)| {
            options.retain(|option| matches!(option.role, app_core::store::ConfigRole::Model | app_core::store::ConfigRole::Effort));
            let place = app_core::readers::project::Target { machine: node.into(), directory: target.directory.clone() };
            Data::Options(options, commands, client.project_git(&place).ok().flatten())
        }),
        Read::Past(target) => client.past_chats(node, target).map(Data::Past),
        Read::Files(folder) => client.project_files(node, folder).map(Data::Files),
        Read::Packages(request) => {
            use app_core::readers::system_panes::McpLoginState;
            use app_ui::shell::new_session::packages::{Data as PackageData, Read};
            let data = match request {
                Read::Catalog(query) => PackageData::Catalog(
                    client.start_catalog(query)?,
                    client.connections()?.credentials.unwrap_or_default(),
                ),
                Read::Connect { name, url } => {
                    PackageData::Login(client.start_mcp_login(url, name, "/sessions?new")?)
                }
                Read::Check(login) => {
                    let state = client.mcp_login_state(login)?;
                    let connections = if state == McpLoginState::Connected {
                        client.connections()?.credentials.unwrap_or_default()
                    } else {
                        Vec::new()
                    };
                    PackageData::Status(state, connections)
                }
            };
            Ok(Data::Packages(data))
        }
        Read::Github(request) => {
            use app_ui::shell::new_session::github::{Data as GithubData, Request};
            let data = match request {
                Request::Accounts => GithubData::Accounts(client.github_accounts()?),
                Request::Repositories {
                    account,
                    query,
                    cursor,
                } => GithubData::Repositories(
                    client.github_repos(account, query, cursor)?,
                    !cursor.is_empty(),
                ),
                Request::Checkout(repo) => GithubData::Checkout(
                    client.github_branches(repo)?,
                    client.github_checkout(node, repo)?,
                ),
            };
            Ok(Data::Github(data))
        }
    }
}

pub(super) struct Starting {
    node: Box<str>,
    input: Start,
    pub(super) first: Option<app_core::conversation::Row>,
    pub(super) failed: bool,
    accepted: Option<SessionRow>,
    listed: bool,
}

impl Starting {
    pub(super) fn begin(
        net: &NetWorker,
        shell: &mut Shell,
        store: &mut Store,
        node: Box<str>,
        mut input: Start,
    ) -> Result<Self, Error> {
        input.assign_id()?;
        let mut pending = Self::new(node, input);
        pending.send(net, false)?;
        pending.show(shell, store);
        if shell.new_sheet.open {
            shell.new_sheet.await_start_record(pending.input.id.clone());
        }
        pending.open(shell);
        Ok(pending)
    }

    pub(super) fn recover(node: Box<str>, input: Start, shell: &mut Shell, store: &mut Store) -> Self {
        let mut pending = Self::new(node, input);
        pending.show(shell, store);
        pending
    }

    fn new(node: Box<str>, input: Start) -> Self {
        let first = input.first_row();
        Self { node, input, first, failed: false, accepted: None, listed: false }
    }

    fn show(&mut self, shell: &mut Shell, store: &mut Store) {
        self.preserve(&mut store.sessions);
        shell.new_sheet.record_start(self.input.id.clone(), self.input.transport.as_ref() == "terminal");
        shell.build.invalidate();
    }

    pub(super) fn record(&self, shell: &mut Shell) {
        shell.new_sheet.clear_recorded_input(&self.input);
    }

    fn open(&self, shell: &mut Shell) {
        shell.navigate(Route::Session {
            machine: self.node.clone(),
            id: self.input.id.clone(),
            filters: Default::default(),
        });
    }

    pub(super) fn send(&self, net: &NetWorker, retry: bool) -> Result<(), Error> {
        if net.command(Command::StartSession(self.node.clone(), self.input.clone(), retry)) {
            Ok(())
        } else {
            Err(ErrorKind::Unreachable.into())
        }
    }

    pub(super) fn preserve(&mut self, rows: &mut Vec<SessionRow>) {
        if let Some(row) = rows.iter().find(|row| row.id == self.input.id) {
            self.listed |= row.launch_step != LaunchStep::Pending;
            return;
        }
        let row = self
            .accepted
            .clone()
            .unwrap_or_else(|| self.input.provisional(&self.node));
        rows.insert(0, row);
    }

    pub(super) fn accept(&mut self, row: SessionRow, shell: &mut Shell, store: &mut Store) {
        let route = match &shell.route {
            Route::Session {
                machine,
                id,
                filters,
            } if self.input.id == *id && self.node == *machine && row.node_id != *machine => {
                Some(Route::Session {
                    machine: row.node_id.clone(),
                    id: id.clone(),
                    filters: filters.clone(),
                })
            }
            _ => None,
        };
        if !store.sessions.iter().any(|prior| {
            prior.id == row.id && prior.launch_step != LaunchStep::Pending
        }) {
            upsert(&mut store.sessions, row.clone());
        }
        self.accepted = Some(row);
        shell.new_sheet.finish_start(&self.input.id, Ok(()));
        shell.build.invalidate();
        if let Some(route) = route {
            shell.navigate(route);
        }
    }

    pub(super) fn id(&self) -> &str {
        &self.input.id
    }

    pub(super) fn registered(&self) -> bool {
        self.listed || self.accepted.is_some()
    }

    pub(super) fn settled(&self, store: &Store) -> bool {
        let Some(row) = &self.accepted else { return false };
        self.listed && (self.first.is_none() || store.cached_chats.iter().any(|chat| {
            chat.node == row.node_id && chat.session == row.id && !chat.rows.is_empty()
        }))
    }
}

fn upsert(rows: &mut Vec<SessionRow>, row: SessionRow) {
    if let Some(existing) = rows.iter_mut().find(|existing| existing.id == row.id) {
        *existing = row;
    } else {
        rows.insert(0, row);
    }
}
