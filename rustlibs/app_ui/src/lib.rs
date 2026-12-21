#![forbid(unsafe_code)]

mod route;
mod theme;
pub mod shell;
pub mod terminal;

pub use route::{parse, ParseError, Route, SessionQuery, SystemQuery};
pub use theme::Theme;

use app_core::store::Store;
use pxui::Ui;
use shell::Shell;

pub struct AppUi {
    shell: Shell,
}

impl AppUi {
    pub fn new(route: Route) -> Self {
        Self { shell: Shell::new(route) }
    }

    pub fn shell_mut(&mut self) -> &mut Shell {
        &mut self.shell
    }

    pub fn frame(&mut self, ui: &mut Ui, store: &Store) -> bool {
        self.shell.frame(ui, store)
    }

    pub fn warm_build_list(&mut self, ui: &mut Ui, store: &Store) {
        self.shell.warm_build_list(ui, store);
    }
}
