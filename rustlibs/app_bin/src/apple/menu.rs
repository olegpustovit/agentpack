//! Native macOS menu bar wired through pxui_host::Platform::set_menu_bar.
use crate::apple::service::ServiceStatus;
use pxui::{MenuBarMenu, MenuItem};
use pxui_host::Platform;

pub(crate) const MENU_ABOUT: i64 = 1;
pub(crate) const MENU_UPDATES: i64 = 2;
pub(crate) const MENU_QUIT: i64 = 3;
pub(crate) const MENU_SETTINGS: i64 = 4;
pub(crate) const MENU_RECONNECT: i64 = 10;
pub(crate) const MENU_START_GATEWAY: i64 = 11;
pub(crate) const MENU_REMOVE_SERVICE: i64 = 12;
pub(crate) const MENU_OPEN_LOGIN_ITEMS: i64 = 13;
// `ap_standard_command` in application.m runs these.
const MENU_HIDE: i64 = 20;
const MENU_HIDE_OTHERS: i64 = 21;
const MENU_SHOW_ALL: i64 = 22;
const MENU_MINIMIZE: i64 = 23;
const MENU_ZOOM: i64 = 24;
const MENU_FULL_SCREEN: i64 = 25;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MenuState {
    pub(crate) sparkle_available: bool,
    pub(crate) service_status: ServiceStatus,
    pub(crate) operation_busy: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MenuAction {
    About,
    Updates,
    Quit,
    Settings,
    Reconnect,
    StartGateway,
    RemoveService,
    OpenLoginItems,
    Standard(i64),
}

impl MenuAction {
    pub(crate) fn from_id(id: i64) -> Option<Self> {
        match id {
            MENU_ABOUT => Some(Self::About),
            MENU_UPDATES => Some(Self::Updates),
            MENU_QUIT => Some(Self::Quit),
            MENU_SETTINGS => Some(Self::Settings),
            MENU_RECONNECT => Some(Self::Reconnect),
            MENU_START_GATEWAY => Some(Self::StartGateway),
            MENU_REMOVE_SERVICE => Some(Self::RemoveService),
            MENU_OPEN_LOGIN_ITEMS => Some(Self::OpenLoginItems),
            MENU_HIDE..=MENU_FULL_SCREEN => Some(Self::Standard(id)),
            _ => None,
        }
    }
}

const WINDOW_ITEMS: [MenuItem<'static>; 4] = [
    MenuItem::new("Minimize").shortcut("Cmd+M").id(MENU_MINIMIZE),
    MenuItem::new("Zoom").id(MENU_ZOOM),
    MenuItem::new(""),
    MenuItem::new("Toggle Full Screen").shortcut("Ctrl+Cmd+F").id(MENU_FULL_SCREEN),
];

pub(crate) fn build_app_items(state: MenuState) -> [MenuItem<'static>; 10] {
    let updates_label = if state.sparkle_available {
        "Check for Updates…"
    } else {
        "Download Updates…"
    };
    [
        MenuItem::new("About Agentpack").id(MENU_ABOUT),
        MenuItem::new(""),
        MenuItem::new(updates_label).id(MENU_UPDATES),
        MenuItem::new("Settings…").shortcut("Cmd+,").id(MENU_SETTINGS),
        MenuItem::new(""),
        MenuItem::new("Hide Agentpack").shortcut("Cmd+H").id(MENU_HIDE),
        MenuItem::new("Hide Others").shortcut("Alt+Cmd+H").id(MENU_HIDE_OTHERS),
        MenuItem::new("Show All").id(MENU_SHOW_ALL),
        MenuItem::new(""),
        MenuItem::new("Quit Agentpack")
            .shortcut("Cmd+Q")
            .id(MENU_QUIT),
    ]
}

pub(crate) fn build_gateway_items(state: MenuState) -> [MenuItem<'static>; 4] {
    // Matches AgentpackApp.swift validateMenuItem:
    // Reconnect disabled while busy; Start Gateway enabled when not registered or awaiting approval;
    // Remove Gateway Login Service enabled when enabled or awaiting approval and not busy.
    let reconnect_enabled = !state.operation_busy;
    let start_enabled = !state.operation_busy && state.service_status.can_start();
    let remove_enabled = !state.operation_busy && state.service_status.can_remove();
    [
        MenuItem::new("Reconnect")
            .shortcut("Cmd+R")
            .id(MENU_RECONNECT)
            .disabled(!reconnect_enabled),
        MenuItem::new("Start Gateway")
            .id(MENU_START_GATEWAY)
            .disabled(!start_enabled),
        MenuItem::new("Remove Gateway Login Service…")
            .id(MENU_REMOVE_SERVICE)
            .disabled(!remove_enabled),
        MenuItem::new("Open Login Items Settings…").id(MENU_OPEN_LOGIN_ITEMS),
    ]
}

pub(crate) struct MenuBar {
    state: MenuState,
    installed: bool,
}

impl MenuBar {
    pub(crate) fn new(sparkle_available: bool, service_status: ServiceStatus) -> Self {
        Self {
            state: MenuState {
                sparkle_available,
                service_status,
                operation_busy: false,
            },
            installed: false,
        }
    }

    pub(crate) fn set_service_status(&mut self, status: ServiceStatus) {
        if self.state.service_status != status {
            self.state.service_status = status;
            self.installed = false;
        }
    }

    pub(crate) fn set_busy(&mut self, busy: bool) {
        if self.state.operation_busy != busy {
            self.state.operation_busy = busy;
            self.installed = false;
        }
    }

    pub(crate) fn sync(&mut self, platform: &mut Platform) -> Result<(), String> {
        if self.installed {
            return Ok(());
        }
        let app_items = build_app_items(self.state);
        let gateway_items = build_gateway_items(self.state);
        let menus = [
            MenuBarMenu::new("Agentpack", &app_items),
            MenuBarMenu::new("Gateway", &gateway_items),
            MenuBarMenu::new("Window", &WINDOW_ITEMS),
        ];
        platform
            .set_menu_bar(&menus)
            .map_err(|error| error.to_string())?;
        self.installed = true;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_validation_matches_swift_delegate_rules() {
        let not_reg = MenuState {
            sparkle_available: false,
            service_status: ServiceStatus::NotRegistered,
            operation_busy: false,
        };
        let app = build_app_items(not_reg);
        assert_eq!(app[2].text, "Download Updates…");
        assert_eq!(app[3].id, Some(MENU_SETTINGS));
        assert_eq!(app[3].shortcut, "Cmd+,");
        let gw = build_gateway_items(not_reg);
        assert!(gw[0].enabled); // Reconnect
        assert!(gw[1].enabled); // Start Gateway
        assert!(!gw[2].enabled); // Remove Gateway Login Service
        assert!(gw[3].enabled); // Open Login Items

        let enabled = MenuState {
            sparkle_available: true,
            service_status: ServiceStatus::Enabled,
            operation_busy: false,
        };
        assert_eq!(build_app_items(enabled)[2].text, "Check for Updates…");
        let gw = build_gateway_items(enabled);
        assert!(gw[0].enabled);
        assert!(!gw[1].enabled);
        assert!(gw[2].enabled);

        let approval = MenuState {
            sparkle_available: true,
            service_status: ServiceStatus::RequiresApproval,
            operation_busy: false,
        };
        let gw = build_gateway_items(approval);
        assert!(gw[1].enabled);
        assert!(gw[2].enabled);

        let busy = MenuState {
            sparkle_available: true,
            service_status: ServiceStatus::Enabled,
            operation_busy: true,
        };
        let gw = build_gateway_items(busy);
        assert!(!gw[0].enabled);
        assert!(!gw[1].enabled);
        assert!(!gw[2].enabled);
        assert!(gw[3].enabled);
    }

    #[test]
    fn menu_action_ids_round_trip() {
        assert_eq!(MenuAction::from_id(MENU_ABOUT), Some(MenuAction::About));
        assert_eq!(MenuAction::from_id(MENU_UPDATES), Some(MenuAction::Updates));
        assert_eq!(MenuAction::from_id(MENU_QUIT), Some(MenuAction::Quit));
        assert_eq!(MenuAction::from_id(MENU_SETTINGS), Some(MenuAction::Settings));
        assert_eq!(MenuAction::from_id(MENU_RECONNECT), Some(MenuAction::Reconnect));
        assert_eq!(MenuAction::from_id(MENU_START_GATEWAY), Some(MenuAction::StartGateway));
        assert_eq!(MenuAction::from_id(MENU_REMOVE_SERVICE), Some(MenuAction::RemoveService));
        assert_eq!(MenuAction::from_id(MENU_OPEN_LOGIN_ITEMS), Some(MenuAction::OpenLoginItems));
        for item in build_app_items(MenuState { sparkle_available: true, service_status: ServiceStatus::Enabled, operation_busy: false }).iter().chain(&WINDOW_ITEMS) {
            assert_eq!(item.text.is_empty(), item.id.and_then(MenuAction::from_id).is_none(), "{}", item.text);
        }
        assert_eq!(MenuAction::from_id(999), None);
    }
}
