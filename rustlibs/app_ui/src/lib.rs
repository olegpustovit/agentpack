#![forbid(unsafe_code)]

#[macro_use(text)]
extern crate app_core;

mod catalog;
pub mod chat;
pub mod crew;
#[cfg(test)]
mod doc;
pub mod gateway;
pub mod kit;
mod loading;
mod motion;
mod route;
pub mod settings;
pub mod shell;
pub mod system;
pub mod terminal;
mod theme;

pub use loading::LoadingRows;
pub use route::{login_destination, parse, ParseError, Route, SessionQuery, SystemQuery};
pub use theme::Theme;

use app_core::store::Store;
use pxui::Ui;
use shell::Shell;

pub struct AppUi {
    shell: Shell,
}

impl AppUi {
    pub fn new(route: Route) -> Self {
        Self {
            shell: Shell::new(route),
        }
    }

    pub fn shell_mut(&mut self) -> &mut Shell {
        &mut self.shell
    }

    pub fn shell(&self) -> &Shell {
        &self.shell
    }

    pub fn frame(&mut self, ui: &mut Ui, store: &Store) -> bool {
        self.shell.frame(ui, store)
    }

    pub fn frame_with_session(
        &mut self,
        ui: &mut Ui,
        store: &Store,
        session: &mut dyn FnMut(&mut Ui, &Route, shell::ChatPart<'_>),
    ) -> bool {
        self.shell.frame_with_session(ui, store, Some(session))
    }

    #[cfg(any(test, feature = "fixtures"))]
    pub fn finish_frame(&mut self, ui: &mut Ui, store: &Store) -> bool {
        self.shell.finish_frame(ui, store)
    }

    pub fn warm_build_list(&mut self, ui: &mut Ui, store: &Store) {
        self.shell.warm_build_list(ui, store); // width-agnostic
    }
}
