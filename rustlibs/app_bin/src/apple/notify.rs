//! Notifications and URL handling delegated to pxui_host::Platform (ABI 2.22).
use pxui_host::Platform;

#[cfg(target_os = "macos")]
pub(crate) const RELEASES_URL: &str = "https://github.com/olegpustovit/agentpack/releases";

pub(crate) fn open_url(platform: &Platform, url: &str) -> Result<(), String> {
    platform.open_url(url).map_err(|error| error.to_string())
}

pub(crate) fn request_permission(platform: &Platform) -> Result<(), String> {
    platform
        .request_notification_permission()
        .map_err(|error| error.to_string())
}

pub(crate) fn post(
    platform: &Platform,
    id: &str,
    title: &str,
    body: &str,
    url: Option<&str>,
) -> Result<(), String> {
    platform
        .post_notification(id, title, body, url)
        .map_err(|error| error.to_string())
}
