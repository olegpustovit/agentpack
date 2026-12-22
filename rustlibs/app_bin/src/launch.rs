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
            let projects = client.projects(Some(node))?;
            let agents = client.agents(Some(node), false).unwrap_or_default();
            let identities = client.start_identities().unwrap_or_default();
            Ok(Data::Recent(projects, agents, identities))
        }
        Read::Browse(path) => client.browse_folders(node, path).map(Data::Browse),
        Read::CreateFolder { parent, name } => client.create_start_folder(node, parent, name).map(Data::CreatedFolder),
        Read::Found => client.found_folders(node).map(Data::Found),
        Read::Options(target) => client.start_options(node, target).map(Data::Options),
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
        let first = input.first_row();
        let pending = Self {
            node,
            input,
            first,
            failed: false,
            accepted: None,
            listed: false,
        };
        pending.send(net, false)?;
        store
            .sessions
            .insert(0, pending.input.provisional(&pending.node));
        shell.new_sheet.record_start(pending.input.id.clone(), pending.input.transport == "terminal");
        shell.navigate(Route::Session {
            machine: pending.node.clone(),
            id: pending.input.id.clone(),
            filters: Default::default(),
        });
        shell.build.invalidate();
        Ok(pending)
    }

    pub(super) fn send(&self, net: &NetWorker, retry: bool) -> Result<(), Error> {
        if net.command(Command::StartSession(self.node.clone(), self.input.clone(), retry)) {
            Ok(())
        } else {
            Err(ErrorKind::Unreachable.into())
        }
    }

    pub(super) fn preserve(&mut self, rows: &mut Vec<SessionRow>) {
        if rows.iter().any(|row| row.id == self.input.id) {
            self.listed = true;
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
        shell.new_sheet.finish_start(Ok(()));
        shell.build.invalidate();
        if let Some(route) = route {
            shell.navigate(route);
        }
    }

    pub(super) fn id(&self) -> &str {
        &self.input.id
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
