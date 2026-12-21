//! Notifications and URL handling delegated to pxui_host::Platform (ABI 2.22).
use pxui_host::Platform;

pub(crate) const RELEASES_URL: &str = "https://github.com/olegpustovit/agentpack/releases";

pub(crate) fn open_url(platform: &Platform, url: &str) -> Result<(), String> {
    platform.open_url(url).map_err(|error| error.to_string())
}

#[allow(dead_code)]
pub(crate) fn request_permission(platform: &Platform) -> Result<(), String> {
    platform
        .request_notification_permission()
        .map_err(|error| error.to_string())
}

#[allow(dead_code)]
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

/// Extracts the route path from an agentpack:// deep link (never logs credentials or query secrets).
pub(crate) fn parse_deep_link(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("agentpack://")?;
    let path = rest.split(['?', '#']).next().unwrap_or("");
    let trimmed = path.trim_matches('/');
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_agentpack_deep_links_and_strips_query() {
        assert_eq!(
            parse_deep_link("agentpack://sessions/mac/42"),
            Some("sessions/mac/42")
        );
        assert_eq!(
            parse_deep_link("agentpack://system/vault?token=secret#top"),
            Some("system/vault")
        );
        assert_eq!(parse_deep_link("agentpack:///"), None);
        assert_eq!(parse_deep_link("https://example.com/sessions/1"), None);
    }
}
