use super::{Action, Crew};
use crate::Route;
use app_core::client::ErrorKind;
use pxui::ui::{Node, key_of};
use pxui::{Button, Label, Toggle, Ui};

impl Crew {
    pub fn finish_connectors(&mut self) {
        self.connector_change = None;
    }

    pub(super) fn draw_connections(&mut self, ui: &mut Ui, id: &str) -> Option<Route> {
        let agent = self.agents.iter().find(|row| row.id.as_ref() == id)?;
        ui.label("MCP access", Label::TITLE);
        let manage = ui.button("crew-vault", "Manage Vault connections", &Button::DEFAULT).clicked;
        let mut next = None;
        let current = self.connector_change.as_ref().filter(|(owner, _)| owner == &agent.id)
            .map_or(agent.connectors.as_slice(), |(_, ids)| ids.as_slice());
        match &self.connections {
            Some(Ok(rows)) => {
                if rows.is_empty() {
                    ui.label("No remote connections", Label::CAPTION);
                }
                for row in rows {
                    ui.id(key_of(0, &row.id), |ui| {
                        let enabled = current.contains(&row.id);
                        let needs_login = row.status.as_ref() == "needs_login";
                        let label = if row.label.is_empty() { row.server.as_deref().unwrap_or_default() } else { &row.label };
                        if needs_login {
                            ui.label("Sign-in required", Label::CAPTION);
                        }
                        ui.disabled(self.connector_change.is_some() || (needs_login && !enabled), |ui| {
                            if ui.toggle("crew-connection", label, enabled, &Toggle::DEFAULT).changed {
                                next = Some((&row.id, !enabled));
                            }
                        });
                    });
                }
                for missing in current.iter().filter(|id| !rows.iter().any(|row| &row.id == *id)) {
                    ui.id(key_of(0, missing), |ui| {
                        ui.row(Node::row().gap(8.0), |ui| {
                            ui.label("Connection unavailable", Label::CAPTION);
                            if ui.button("remove-grant", "Remove grant", &Button::DEFAULT.disabled(self.connector_change.is_some())).clicked {
                                next = Some((missing, false));
                            }
                        });
                    });
                }
            }
            Some(Err(error)) => {
                ui.label(error.kind.unavailable_label().unwrap_or("Couldn't load MCP connections"), Label::CAPTION);
                if error.kind != ErrorKind::NeedsUpdate && ui.button("retry-connections", "Retry", &Button::DEFAULT).clicked {
                    self.action = Some(Action::ReadConnections);
                }
            }
            None => {}
        }
        if let Some((changed, enabled)) = next {
            let mut ids = current.to_vec();
            if enabled {
                ids.push(changed.clone());
            } else {
                ids.retain(|id| id != changed);
            }
            self.connector_change = Some((agent.id.clone(), ids.clone()));
            self.action = Some(Action::ChangeConnectors { agent: agent.id.clone(), rev: agent.rev, ids });
        }
        manage.then(|| Route::System { query: Default::default(), anchor: Some("connections".into()) })
    }
}

#[test]
fn older_peer_crew_connections_keep_vault_navigation() {
    use pxui::{Role, doc, testing};
    let mut crew = super::crew_fixture();
    crew.connections = Some(Err(ErrorKind::NeedsUpdate.into()));
    let ui = doc::frames(2, &mut |ui| { crew.draw_connections(ui, "fixture-agent"); });
    assert!(testing::find(&ui, Role::Label, "Needs update").is_some());
    assert!(testing::find(&ui, Role::Button, "Retry").is_none());
    assert!(testing::find(&ui, Role::Button, "Manage Vault connections").is_some());
}
