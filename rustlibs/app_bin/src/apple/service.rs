use std::ffi::CStr;
use std::os::raw::c_char;

/// Mirrors ServiceManagement's SMAppServiceStatus for the bundled gateway LaunchAgent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ServiceStatus {
    NotRegistered,
    Enabled,
    RequiresApproval,
    NotFound,
}

impl ServiceStatus {
    pub(crate) fn from_raw(raw: i32) -> Self {
        match raw {
            0 => Self::NotRegistered,
            1 => Self::Enabled,
            2 => Self::RequiresApproval,
            _ => Self::NotFound,
        }
    }

    pub(crate) fn can_start(self) -> bool {
        matches!(self, Self::NotRegistered | Self::RequiresApproval)
    }

    pub(crate) fn can_remove(self) -> bool {
        matches!(self, Self::Enabled | Self::RequiresApproval)
    }
}

extern "C" {
    fn ap_service_status() -> i32;
    fn ap_service_register(err_buf: *mut c_char, err_cap: usize) -> i32;
    fn ap_service_unregister(err_buf: *mut c_char, err_cap: usize) -> i32;
    fn ap_service_open_login_items();
    fn ap_service_can_register() -> bool;
    fn ap_service_version_changed() -> bool;
    fn ap_show_about_panel();
    fn ap_set_badge(count: usize);
}

/// The Dock icon counts the chats that need the person; none shows no badge.
pub(crate) fn set_badge(count: usize) {
    // SAFETY: called on the main thread; the count is a plain value.
    unsafe { ap_set_badge(count) }
}

fn read_error(buf: &[c_char]) -> String {
    // SAFETY: service.m always writes a NUL-terminated UTF-8 string within buf.
    let cstr = unsafe { CStr::from_ptr(buf.as_ptr()) };
    let msg = cstr.to_string_lossy();
    if msg.is_empty() {
        "ServiceManagement operation failed".to_owned()
    } else {
        msg.into_owned()
    }
}

pub(crate) fn status() -> ServiceStatus {
    // SAFETY: ap_service_status takes no pointers and reads SMAppService.status.
    ServiceStatus::from_raw(unsafe { ap_service_status() })
}

pub(crate) fn register() -> Result<ServiceStatus, String> {
    let mut err = [0 as c_char; 512];
    // SAFETY: err is a valid writable buffer of err.len() bytes.
    let raw = unsafe { ap_service_register(err.as_mut_ptr(), err.len()) };
    if raw < 0 {
        Err(read_error(&err))
    } else {
        Ok(ServiceStatus::from_raw(raw))
    }
}

pub(crate) fn unregister() -> Result<ServiceStatus, String> {
    let mut err = [0 as c_char; 512];
    // SAFETY: err is a valid writable buffer of err.len() bytes.
    let raw = unsafe { ap_service_unregister(err.as_mut_ptr(), err.len()) };
    if raw < 0 {
        Err(read_error(&err))
    } else {
        Ok(ServiceStatus::from_raw(raw))
    }
}

pub(crate) fn open_login_items() {
    // SAFETY: delegates to [SMAppService openSystemSettingsLoginItems].
    unsafe { ap_service_open_login_items() }
}

#[allow(dead_code)]
pub(crate) fn can_register() -> bool {
    // SAFETY: queries NSBundle.mainBundle.bundleURL read-only volume flag.
    unsafe { ap_service_can_register() }
}

#[allow(dead_code)]
pub(crate) fn version_changed() -> bool {
    // SAFETY: compares Info.plist AgentpackReleaseVersion against NSUserDefaults.
    unsafe { ap_service_version_changed() }
}

pub(crate) fn show_about_panel() {
    // SAFETY: calls [NSApp orderFrontStandardAboutPanel:nil] when NSApp is initialized.
    unsafe { ap_show_about_panel() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_status_mapping_and_menu_eligibility() {
        assert_eq!(ServiceStatus::from_raw(0), ServiceStatus::NotRegistered);
        assert_eq!(ServiceStatus::from_raw(1), ServiceStatus::Enabled);
        assert_eq!(ServiceStatus::from_raw(2), ServiceStatus::RequiresApproval);
        assert_eq!(ServiceStatus::from_raw(3), ServiceStatus::NotFound);
        assert_eq!(ServiceStatus::from_raw(99), ServiceStatus::NotFound);

        assert!(ServiceStatus::NotRegistered.can_start());
        assert!(!ServiceStatus::NotRegistered.can_remove());
        assert!(!ServiceStatus::Enabled.can_start());
        assert!(ServiceStatus::Enabled.can_remove());
        assert!(ServiceStatus::RequiresApproval.can_start());
        assert!(ServiceStatus::RequiresApproval.can_remove());
        assert!(!ServiceStatus::NotFound.can_start());
        assert!(!ServiceStatus::NotFound.can_remove());
    }

    #[test]
    fn unbundled_status_and_metadata_queries_do_not_crash() {
        let s = status();
        assert!(matches!(
            s,
            ServiceStatus::NotRegistered
                | ServiceStatus::Enabled
                | ServiceStatus::RequiresApproval
                | ServiceStatus::NotFound
        ));
        let _ = can_register();
        assert!(!version_changed());
    }
}
