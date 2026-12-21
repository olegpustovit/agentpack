use pxui::ui::int_key;
use pxui::{SearchField, Ui};

use crate::route::Route;

#[derive(Clone, Copy, Debug)]
pub struct PackageRow {
    pub name: &'static str,
    pub installed: bool,
}

const FIXTURE_PACKAGES: [PackageRow; 2] = [
    PackageRow { name: "ponytail", installed: true },
    PackageRow { name: "deploy", installed: false },
];

pub struct ProjectPage {
    pub install_focus: bool,
    pub find: [u8; 64],
    pub find_len: usize,
    pub rows: [PackageRow; 2],
    pub mcp_signed_in: bool,
    pub app_running: bool,
}

impl ProjectPage {
    pub fn fixture() -> Self {
        Self {
            install_focus: false,
            find: [0; 64],
            find_len: 0,
            rows: FIXTURE_PACKAGES,
            mcp_signed_in: false,
            app_running: false,
        }
    }

    pub fn sync(&mut self, route: &Route) {
        if let Route::Project { install, find, .. } = route {
            self.install_focus = *install;
            if let Some(find) = find {
                let bytes = find.as_bytes();
                let len = bytes.len().min(self.find.len());
                self.find[..len].copy_from_slice(&bytes[..len]);
                self.find_len = len;
            }
        }
    }

    pub fn draw(&mut self, ui: &mut Ui) -> bool {
        let mut dirty = false;
        let title = ui.label("Project", pxui::Label::TITLE);
        ui.a11y_name(&title, "Project page");
        let find = std::str::from_utf8(&self.find[..self.find_len]).unwrap_or("");
        let field = SearchField::DEFAULT.name("Install package").placeholder("Search packages");
        let search = ui.search_field("project-install", find, &field);
        if let Some(value) = search.changed {
            let bytes = value.as_bytes();
            let len = bytes.len().min(self.find.len());
            self.find[..len].copy_from_slice(&bytes[..len]);
            self.find_len = len;
            dirty = true;
        }
        if self.install_focus {
            ui.label("Install", pxui::Label::BODY);
        }
        for (index, row) in self.rows.iter().enumerate() {
            ui.label(row.name, pxui::Label::BODY);
            let label = if row.installed { "Remove" } else { "Install" };
            if ui.button(int_key(index as i64, 11), label, &pxui::Button::DEFAULT).clicked {
                dirty = true;
            }
        }
        let sign = if self.mcp_signed_in { "Signed in" } else { "Sign in" };
        if ui.button("mcp-sign-in", sign, &pxui::Button::DEFAULT).clicked {
            self.mcp_signed_in = !self.mcp_signed_in;
            dirty = true;
        }
        let app = if self.app_running { "Stop app" } else { "Start app" };
        if ui.button("project-app", app, &pxui::Button::DEFAULT).clicked {
            self.app_running = !self.app_running;
            dirty = true;
        }
        dirty
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::route::Route;
    use pxui::{doc, testing};
    use pxui::ui::Role;

    #[test]
    fn install_focus_and_mcp_sign_in_states() {
        let mut page = ProjectPage::fixture();
        page.sync(&Route::Project {
            machine: Box::from("fixture-desk"),
            folder: Box::from("agentpack"),
            install: true,
            find: None,
        });
        let mut build = |ui: &mut pxui::Ui| { let _ = page.draw(ui); };
        let ui = doc::frames(1, &mut build);
        assert!(testing::find(&ui, Role::Label, "Project page").is_some());
        assert!(testing::find(&ui, Role::Label, "Install").is_some());
        assert!(testing::find(&ui, Role::Button, "Sign in").is_some());
    }
}
