//! OS side effects of a settings change: the theme, launch at login.

use std::sync::Arc;

use freefall_app_core::autostart::system_autostart;
use freefall_app_core::settings::Settings;
use tauri::{AppHandle, Theme};

use crate::App;

/// Every window, title bars and dialogs too; the pages follow the system's word for it.
pub fn show_theme(handle: &AppHandle, s: &Settings) {
    handle.set_theme(match s.theme.as_str() {
        "light" => Some(Theme::Light),
        "dark" => Some(Theme::Dark),
        _ => None,
    });
}

pub fn apply(handle: &AppHandle, app: &Arc<App>, before: &Settings, after: &Settings) {
    if before.theme != after.theme {
        show_theme(handle, after);
    }
    if before.launch_at_login == after.launch_at_login || app.fake {
        return;
    }
    let Some(auto) = system_autostart() else { return };
    let exe = std::env::current_exe().unwrap_or_default();
    let result = if after.launch_at_login {
        auto.enable(&exe)
    } else {
        auto.disable()
    };
    if let Err(e) = result {
        app.log.line(&format!("launch at login: {e}"));
        // The setting must say what is true.
        let actual = auto.is_enabled();
        let _ = app.settings.update(|s| s.launch_at_login = actual);
    }
}
