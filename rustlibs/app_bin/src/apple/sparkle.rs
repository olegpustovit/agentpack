#[cfg(feature = "sparkle")]
extern "C" {
    fn ap_sparkle_start() -> bool;
    fn ap_sparkle_available() -> bool;
    fn ap_sparkle_check() -> bool;
}

/// Starts Sparkle when compiled with feature "sparkle" and Info.plist defines SUFeedURL + SUPublicEDKey.
pub(crate) fn start() -> bool {
    #[cfg(feature = "sparkle")]
    {
        // SAFETY: ap_sparkle_start checks main thread and Info.plist keys before instantiating SPUStandardUpdaterController.
        unsafe { ap_sparkle_start() }
    }
    #[cfg(not(feature = "sparkle"))]
    {
        false
    }
}

pub(crate) fn available() -> bool {
    #[cfg(feature = "sparkle")]
    {
        // SAFETY: reads static controller pointer initialized on main thread.
        unsafe { ap_sparkle_available() }
    }
    #[cfg(not(feature = "sparkle"))]
    {
        false
    }
}

pub(crate) fn check_for_updates() -> bool {
    #[cfg(feature = "sparkle")]
    {
        // SAFETY: checks main thread and controller non-null before invoking checkForUpdates:.
        unsafe { ap_sparkle_check() }
    }
    #[cfg(not(feature = "sparkle"))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparkle_reports_unavailable_without_bundle_keys() {
        assert!(!start());
        assert!(!available());
        assert!(!check_for_updates());
    }
}
