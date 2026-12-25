//! The plugin's settings.

use flux_plugin_api::{setting, settings};

const AUTO_LOCK: &str = "auto-lock";

/// The choices of `auto-lock`: minutes, and by hand only.
pub(crate) const AUTO_LOCKS: [&str; 4] = ["5", "15", "60", "never"];

pub(crate) fn auto_lock() -> String {
    setting(AUTO_LOCK).unwrap_or_else(|| "15".to_string())
}

/// Seconds without a touch after which the notes lock; none — by hand only.
pub(crate) fn auto_lock_seconds() -> Option<i64> {
    auto_lock().parse::<i64>().ok().map(|minutes| minutes * 60)
}

pub(crate) fn set_auto_lock(choice: &str) {
    settings::set(AUTO_LOCK, choice).ok();
}

/// Agents may suggest notes.
pub(crate) fn suggestions() -> bool {
    setting("suggestions").unwrap_or(true)
}
