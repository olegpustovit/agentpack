#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) mod keychain;
#[cfg(target_os = "macos")]
pub(crate) mod menu;
pub(crate) mod notify;
#[cfg(target_os = "macos")]
pub(crate) mod service;
#[cfg(target_os = "macos")]
pub(crate) mod sparkle;
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) mod usage_calendar;
