#[cfg(any(test, feature = "fixtures"))]
mod fixtures;
mod machines;
mod machine_jobs;
pub mod problems;
mod usage;

#[cfg(any(test, feature = "fixtures"))]
pub use fixtures::{machines_fixture, usage_fixture};

pub use machines::{Machine, Machines};
pub use machine_jobs::{MachineAction, Maintenance};
pub use usage::{AgentLimit, Hour, Period, UsageReport, Window};

use crate::{
    settings::{Pane, Settings},
    Route, SystemQuery,
};
use app_core::store::Store;
use pxui::ui::{Node, Segment, Size};
use pxui::{Button, Segmented, Ui};
use usage::{Range, Usage};

#[derive(Clone, Copy, Eq, PartialEq)]
enum SettingsSection {
    Notifications,
    Sharing,
    Agents,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct SettingsReveal {
    section: SettingsSection,
    sign_ins: Option<usize>,
    account: bool,
    notifications: bool,
    network: (bool, bool),
}

#[derive(Default)]
pub struct System {
    usage: Usage,
    pub machines: Machines,
    pub settings: Settings,
    pub problems: problems::Problems,
    pub memory_available: bool,
    revealed: Option<SettingsReveal>,
}

impl System {
    pub fn set_usage(&mut self, report: UsageReport) {
        self.usage = Usage::new(report);
    }

    pub(crate) fn reset_reveal(&mut self) {
        self.revealed = None;
    }

    pub(crate) fn draw(
        &mut self,
        ui: &mut Ui,
        store: &Store,
        query: &SystemQuery,
        anchor: Option<&str>,
    ) -> Option<Route> {
        let (sections, anchors): (&[Segment], &[&str]) = if self.memory_available {
            (
                &[
                    Segment::new("Usage"),
                    Segment::new("Machines"),
                    Segment::new("Memory"),
                    Segment::new("Settings"),
                ],
                &["usage", "machines", "memory", "settings"],
            )
        } else {
            (
                &[
                    Segment::new("Usage"),
                    Segment::new("Machines"),
                    Segment::new("Settings"),
                ],
                &["usage", "machines", "settings"],
            )
        };
        let selected = match anchor {
            None | Some("usage") => 0,
            Some("machines") => 1,
            Some("memory") if self.memory_available => 2,
            _ => sections.len() - 1,
        };
        let section = match anchor {
            Some("notifications") => Some(SettingsSection::Notifications),
            Some("sharing") => Some(SettingsSection::Sharing),
            Some("agents") => Some(SettingsSection::Agents),
            _ => None,
        };
        let requested = section.map(|section| SettingsReveal {
            section,
            sign_ins: self.settings.agents.as_ref().map(Vec::len),
            account: self.settings.account.is_some(),
            notifications: self.settings.notifications.is_some(),
            network: (self.settings.network.is_some(), self.settings.network_needs_update),
        });
        if requested.is_none() { self.reset_reveal(); }
        let mut next = None;
        ui.column(
            Node::column()
                .w(Size::Grow)
                .h(Size::Grow)
                .pad(24.0)
                .gap(16.0),
            |ui| {
                let choice = ui.segmented(
                    "system-section",
                    sections,
                    Some(selected),
                    &Segmented::DEFAULT.name("System"),
                );
                if let Some(chosen) = choice.chosen.filter(|chosen| *chosen != selected) {
                    let anchor = anchors[chosen];
                    next = Some(Route::System {
                        query: query.clone(),
                        anchor: Some(anchor.into()),
                    });
                }
                let mut heading = None;
                let content = ui.scroll_view(
                    "system-content",
                    Node::column().w(Size::Grow).h(Size::Grow).gap(12.0),
                    |ui| {
                        if selected == 0 {
                            let range = Range::from_query(query.range.as_deref());
                            if let Some(chosen) = self.usage.draw(ui, range) {
                                let mut query = query.clone();
                                query.range = Some(chosen.parameter().into());
                                next = Some(Route::System {
                                    query,
                                    anchor: Some("usage".into()),
                                });
                            }
                        } else if selected == 1 {
                            next = self.machines.draw(ui, store).or(next.take());
                        } else if anchor == Some("problems") {
                            if let Some(query) = self.problems.draw(ui, query) {
                                next = Some(Route::System { query, anchor: Some("problems".into()) });
                            }
                        } else if let Some(pane) = anchor
                            .and_then(Pane::from_anchor)
                            .filter(|pane| *pane != Pane::Memory || self.memory_available)
                        {
                            if matches!(pane, Pane::Vault | Pane::Git) {
                                self.settings.draw_git_login(ui);
                            }
                            if pane == Pane::Vault {
                                self.settings.draw_shared_agents(ui);
                            }
                            let linked_connection = matches!(pane, Pane::Vault | Pane::Connections);
                            if linked_connection && self.settings.panes.draw_connection_return(ui, query.oauth_login.as_deref(), query.callback.as_deref()) {
                                next = Some(Route::System {
                                    query: SystemQuery { callback: None, oauth_login: None, connection: None, ..query.clone() },
                                    anchor: Some(pane.anchor().into()),
                                });
                            }
                            let displayed = if pane == Pane::Vault && query.connection.is_some() { Pane::Connections } else { pane };
                            if let Some(pane) = self.settings.panes.draw(ui, displayed, query.connection.as_deref()) {
                                next = Some(Route::System {
                                    query: query.clone(),
                                    anchor: Some(pane.anchor().into()),
                                });
                            }
                            if let Some(id) = self.settings.panes.take_memory_source() {
                                next = Some(Route::Thread { id, context: None });
                            }
                        } else {
                            if ui.button("open-problems", "Problems", &Button::DEFAULT).clicked {
                                next = Some(Route::System {
                                    query: SystemQuery::default(),
                                    anchor: Some("problems".into()),
                                });
                            }
                            let headings = self.settings.draw(ui);
                            heading = match section {
                                Some(SettingsSection::Notifications) => headings.notifications,
                                Some(SettingsSection::Sharing) => headings.sharing,
                                Some(SettingsSection::Agents) => headings.agents,
                                None => None,
                            };
                            if ui.button("open-vault", "Vault", &Button::DEFAULT).clicked {
                                next = Some(Route::System {
                                    query: query.clone(),
                                    anchor: Some("vault".into()),
                                });
                            }
                            if ui.button("open-omp", "Oh My Pi", &Button::DEFAULT).clicked {
                                next = Some(Route::System {
                                    query: query.clone(),
                                    anchor: Some("omp".into()),
                                });
                            }
                        }
                    },
                );
                if self.revealed != requested {
                    if let Some(heading) = heading {
                        ui.reveal_descendant(&content, &heading);
                        self.revealed = requested;
                    }
                }
            },
        );
        next
    }
}
