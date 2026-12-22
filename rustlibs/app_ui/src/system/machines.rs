use app_core::readers::machines::UpdateStatus;
use app_core::store::{Gateway, Store};
use pxui::ui::{Node, Size};
use pxui::{Button, Label, Ui};

use super::machine_jobs::{MachineAction, Maintenance, MaintenanceUi};
use crate::{Route, SystemQuery};

#[derive(Default)]
pub struct Machines {
    rows: Vec<Machine>,
    loaded: bool,
    requested_mesh: Option<(Box<str>, bool)>,
    mesh: Option<(Box<str>, bool)>,
    maintenance: MaintenanceUi,
    show_healthy: bool,
}

/// The gateway's mesh status and already formatted details from its owning machine.
pub struct Machine {
    pub gateway: Gateway,
    pub behind: Option<Box<str>>,
    pub needs_update: bool,
    pub schema_mismatch: Option<Box<str>>,
    pub removed: bool,
    pub can_change_mesh: bool,
    pub details: Vec<(Box<str>, Box<str>)>,
    pub maintenance: Maintenance,
}

impl Machine {
    fn healthy(&self) -> bool {
        !self.removed
            && self.gateway.online
            && !self.needs_update
            && self.behind.is_none()
            && self.schema_mismatch.is_none()
    }
}

impl Machines {
    pub fn replace(&mut self, rows: Vec<Machine>) {
        for row in &rows {
            self.maintenance.observe(row);
        }
        self.rows = rows;
        self.loaded = true;
    }

    pub fn take_action(&mut self) -> Option<MachineAction> {
        self.maintenance.action.take()
    }

    pub fn take_poll(&mut self) -> Option<Box<str>> {
        self.maintenance.take_poll()
    }

    pub fn update_started(&mut self, node: &str, status: Option<&UpdateStatus>) {
        self.maintenance.start(node, status);
    }

    pub fn update_polled(
        &mut self,
        node: &str,
        status: Option<&UpdateStatus>,
        version: Option<&str>,
    ) {
        self.maintenance.polled(node, status, version);
    }

    pub fn worktree_done(&mut self, node: &str) {
        self.maintenance.worktree_done(node);
    }

    pub(crate) fn confirmation(&self) -> Option<(&'static str, &'static str)> {
        if let Some((_, add)) = &self.requested_mesh {
            return Some(if *add {
                ("Add machine to the mesh?", "The machine receives shared accounts, chat history and Vault connections. Add this machine on that peer to start syncing.")
            } else {
                ("Remove machine from the mesh?", "Sync stops and both machines keep their copies, including Vault connections. Sign out of OAuth logins and rotate other credentials at their providers.")
            });
        }
        self.maintenance.confirmation()
    }

    pub(crate) fn confirm(&mut self, confirmed: bool) {
        if let Some((id, add)) = self.requested_mesh.take() {
            if confirmed && self.rows.iter().any(|row| {
                row.gateway.id == id && row.can_change_mesh && row.removed == add && (!add || row.gateway.online)
            }) {
                self.mesh = Some((id, add));
            }
            return;
        }
        self.maintenance.confirm(&self.rows, confirmed);
    }

    pub(crate) fn schedule(&self, ui: &mut Ui) {
        if let Some(at) = self.maintenance.next_poll() {
            ui.repaint_after(
                at.saturating_duration_since(std::time::Instant::now())
                    .as_secs_f64(),
            );
        }
    }

    pub fn take_mesh_change(&mut self) -> Option<(Box<str>, bool)> {
        self.mesh.take()
    }

    pub(super) fn draw(&mut self, ui: &mut Ui, store: &Store) -> Option<Route> {
        ui.label("Machines", Label::TITLE);
        if !self.loaded && store.gateways.is_empty() {
            ui.label("Machines are unavailable.", Label::BODY);
            return None;
        }
        let count = if self.loaded {
            self.rows.iter().filter(|row| row.healthy()).count()
        } else {
            store.gateways.iter().filter(|row| row.online).count()
        };
        ui.label_fmt(format_args!("{count} healthy"), Label::CAPTION);
        if count > 0
            && ui
                .button(
                    "show-healthy",
                    if self.show_healthy {
                        "Hide healthy machines"
                    } else {
                        "Show healthy machines"
                    },
                    &Button::DEFAULT,
                )
                .clicked
        {
            self.show_healthy = !self.show_healthy;
        }
        let mut next = None;
        if self.loaded {
            for (index, row) in self
                .rows
                .iter()
                .enumerate()
                .filter(|(_, row)| !row.removed && (self.show_healthy || !row.healthy()))
            {
                next = machine_row(
                    ui,
                    index,
                    &row.gateway,
                    row.behind.as_deref(),
                    row.schema_mismatch.as_deref(),
                    row.needs_update,
                )
                .or(next);
            }
            if self.rows.iter().any(|row| row.removed) {
                ui.label("Removed from mesh", Label::CAPTION);
                for (index, row) in self.rows.iter().enumerate().filter(|(_, row)| row.removed) {
                    next = machine_row(ui, index, &row.gateway, None, None, false).or(next);
                }
            }
        } else {
            for (index, row) in store
                .gateways
                .iter()
                .enumerate()
                .filter(|(_, row)| self.show_healthy || !row.online)
            {
                next = machine_row(ui, index, row, None, None, row.needs_update).or(next);
            }
        }
        next
    }

    pub(crate) fn draw_detail(&mut self, ui: &mut Ui, store: &Store, id: &str) -> Option<Route> {
        let mut next = None;
        ui.scroll_view(
            "machine-detail",
            Node::column()
                .w(Size::Grow)
                .h(Size::Grow)
                .pad(24.0)
                .gap(12.0),
            |ui| {
                if ui
                    .button("back-to-machines", "Machines", &Button::DEFAULT)
                    .clicked
                {
                    next = Some(Route::System {
                        query: SystemQuery::default(),
                        anchor: Some("machines".into()),
                    });
                }
                let detail = self.rows.iter().find(|row| row.gateway.id.as_ref() == id);
                let gateway = detail
                    .map(|row| &row.gateway)
                    .or_else(|| store.gateways.iter().find(|row| row.id.as_ref() == id));
                let Some(gateway) = gateway else {
                    ui.label("Not on this mesh", Label::TITLE);
                    return;
                };
                ui.label(&gateway.name, Label::TITLE);
                ui.label(
                    if gateway.online { "Online" } else { "Offline" },
                    Label::BODY,
                );
                if gateway.main {
                    ui.label("Main gateway", Label::CAPTION);
                }
                if let Some(detail) = detail {
                    if detail.needs_update {
                        ui.label("Needs update", Label::BODY);
                    }
                    if detail.removed {
                        ui.label("Removed from mesh", Label::CAPTION);
                        if detail.can_change_mesh && gateway.online && ui.button("add-peer", "Add", &Button::DEFAULT).clicked
                        {
                            self.requested_mesh = Some((gateway.id.clone(), true));
                        }
                    } else if detail.can_change_mesh && ui.button("remove-peer", "Remove from mesh…", &Button::DEFAULT).clicked {
                        self.requested_mesh = Some((gateway.id.clone(), false));
                    }
                    for note in [&detail.behind, &detail.schema_mismatch]
                        .into_iter()
                        .flatten()
                    {
                        ui.label(note, Label::BODY);
                    }
                    for (name, value) in &detail.details {
                        ui.row(Node::row().gap(12.0), |ui| {
                            ui.label(name, Label::BODY);
                            ui.label(value, Label::BODY);
                        });
                    }
                    next = self.maintenance.draw(ui, detail).or(next.take());
                }
            },
        );
        next
    }
}

fn machine_row(
    ui: &mut Ui,
    index: usize,
    gateway: &Gateway,
    behind: Option<&str>,
    schema: Option<&str>,
    needs_update: bool,
) -> Option<Route> {
    let mut next = None;
    ui.row(Node::row().gap(12.0), |ui| {
        if ui
            .button(index as u64, &gateway.name, &Button::DEFAULT)
            .clicked
        {
            next = Some(Route::Machine {
                id: gateway.id.clone(),
            });
        }
        if !gateway.online {
            ui.label("Offline", Label::CAPTION);
        }
        if needs_update {
            ui.label("Needs update", Label::CAPTION);
        }
        for note in [behind, schema].into_iter().flatten() {
            ui.label(note, Label::CAPTION);
        }
    });
    next
}

#[cfg(test)]
mod tests {
    use super::*;
    use pxui::ui::Role;
    use pxui::{FrameIn, testing};

    #[test]
    fn machines_keeps_the_healthy_list_silent() {
        let mut store = app_core::fixtures::store();
        store.gateways.retain(|gateway| gateway.online);
        let mut machines = Machines::default();
        let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
        ui.set_a11y(true);
        ui.frame(&FrameIn::new(900.0, 620.0), &mut |ui| {
            machines.draw(ui, &store);
        })
        .unwrap();
        assert!(testing::find(&ui, Role::Label, "2 healthy").is_some());
        assert!(testing::find(&ui, Role::Button, "Desk Mac").is_none());
        assert!(testing::find(&ui, Role::Button, "Build Mac").is_none());
    }

    #[test]
    fn older_machine_keeps_base_details_without_unsupported_actions() {
        let mut machines = Machines::default();
        let mut rows = crate::system::machines_fixture();
        let older = rows.iter_mut().find(|row| row.gateway.id.as_ref() == "fixture-build").unwrap();
        older.needs_update = true;
        older.maintenance.update = None;
        machines.replace(rows);
        let store = Store::default();
        let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
        ui.set_a11y(true);
        ui.frame(&FrameIn::new(900.0, 620.0), &mut |ui| {
            machines.draw_detail(ui, &store, "fixture-build");
        }).unwrap();
        assert!(testing::find(&ui, Role::Label, "Needs update").is_some());
        assert!(testing::find(&ui, Role::Label, "0.15.0").is_some());
        assert!(testing::find(&ui, Role::Button, "Update Agentpack").is_none());
    }

    #[test]
    fn machine_worktree_removal_needs_confirmation_and_keeps_discard_explicit() {
        use app_core::readers::machines::WorktreeAction;
        let mut machines = Machines::default();
        machines.replace(crate::system::machines_fixture());
        let store = Store::default();
        let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
        ui.set_a11y(true);
        let mut draw = |ui: &mut Ui| {
            machines.draw_detail(ui, &store, "fixture-build");
        };
        ui.frame(&FrameIn::new(900.0, 620.0), &mut draw).unwrap();
        assert!(testing::find(&ui, Role::Button, "Update Agentpack").is_some());
        let remove = testing::find(&ui, Role::Button, "Remove…").unwrap();
        for kind in [pxui::Event::POINTER_PRESSED, pxui::Event::POINTER_RELEASED] {
            let event = pxui::Event::pointer(
                kind,
                0,
                f64::from(remove.x + remove.w / 2.0),
                f64::from(remove.y + remove.h / 2.0),
            );
            ui.frame(&FrameIn::new(900.0, 620.0).events(&[event]), &mut draw)
                .unwrap();
        }
        assert!(machines.take_action().is_none());
        assert_eq!(
            machines.confirmation().unwrap().0,
            "Discard changes and remove the worktree?"
        );
        machines.confirm(true);
        assert!(
            matches!(machines.take_action(), Some(MachineAction::Worktrees(node, WorktreeAction::Remove { path, discard: true }))
            if node.as_ref() == "fixture-build" && path.as_ref() == "/tmp/worktrees/review")
        );
    }

    #[test]
    fn machines_shows_the_behind_peer_and_its_details() {
        let mut app = crate::AppUi::new(Route::System {
            query: SystemQuery::default(),
            anchor: Some("machines".into()),
        });
        app.shell_mut()
            .system
            .machines
            .replace(crate::system::machines_fixture());
        let store = Store::default();
        let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
        ui.set_a11y(true);
        ui.frame(&FrameIn::new(900.0, 620.0), &mut |ui| {
            app.frame(ui, &store);
        })
        .unwrap();
        assert!(testing::find(&ui, Role::Label, "1 healthy").is_some());
        assert!(testing::find(&ui, Role::Label, "2 batches behind").is_some());
        assert!(testing::find(&ui, Role::Button, "Build Mac").is_some());
        let peer = testing::find(&ui, Role::Button, "Build Mac").unwrap();
        let x = f64::from(peer.x + peer.w / 2.0);
        let y = f64::from(peer.y + peer.h / 2.0);
        for kind in [pxui::Event::POINTER_PRESSED, pxui::Event::POINTER_RELEASED] {
            let event = pxui::Event::pointer(kind, 0, x, y);
            ui.frame(&FrameIn::new(900.0, 620.0).events(&[event]), &mut |ui| {
                app.frame(ui, &store);
            })
            .unwrap();
        }
        ui.frame(&FrameIn::new(900.0, 620.0), &mut |ui| {
            app.frame(ui, &store);
        })
        .unwrap();
        assert!(testing::find(&ui, Role::Label, "0.15.0").is_some());
        assert!(testing::find(&ui, Role::Button, "Add").is_none());
    }

    #[test]
    fn machines_add_is_available_only_for_a_removed_reachable_peer() {
        let mut machines = Machines::default();
        let mut rows = crate::system::machines_fixture();
        rows[1].removed = true;
        machines.replace(rows);
        let store = Store::default();
        let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
        ui.set_a11y(true);
        ui.frame(&FrameIn::new(900.0, 620.0), &mut |ui| {
            machines.draw_detail(ui, &store, "fixture-build");
        })
        .unwrap();
        assert!(testing::find(&ui, Role::Button, "Add").is_some());
        machines.requested_mesh = Some(("fixture-build".into(), true));
        machines.confirm(true);
        assert_eq!(machines.take_mesh_change(), Some(("fixture-build".into(), true)));

        machines.rows[1].gateway.online = false;
        ui.frame(&FrameIn::new(900.0, 620.0), &mut |ui| {
            machines.draw_detail(ui, &store, "fixture-build");
        })
        .unwrap();
        assert!(testing::find(&ui, Role::Button, "Add").is_none());
        machines.requested_mesh = Some(("fixture-build".into(), true));
        machines.confirm(true);
        assert!(machines.take_mesh_change().is_none());
    }

    #[test]
    fn machines_confirms_removing_an_enrolled_peer_even_when_offline() {
        let mut machines = Machines::default();
        let mut rows = crate::system::machines_fixture();
        rows[1].gateway.online = false;
        rows[1].schema_mismatch = Some("schema 7".into());
        machines.replace(rows);
        let store = Store::default();
        let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
        ui.set_a11y(true);
        let draw = &mut |ui: &mut Ui| { machines.draw_detail(ui, &store, "fixture-build"); };
        testing::frame(&mut ui, &[], draw);
        assert!(testing::find(&ui, Role::Label, "Offline").is_some());
        assert!(testing::find(&ui, Role::Label, "schema 7").is_some());
        let remove = testing::find(&ui, Role::Button, "Remove from mesh…").unwrap();
        testing::click(&mut ui, f64::from(remove.x + remove.w / 2.0), f64::from(remove.y + remove.h / 2.0), draw);
        assert!(machines.take_mesh_change().is_none());
        assert_eq!(machines.confirmation().unwrap().0, "Remove machine from the mesh?");
        machines.confirm(true);
        assert_eq!(machines.take_mesh_change(), Some(("fixture-build".into(), false)));
        assert!(!machines.rows[1].removed);
    }
}
