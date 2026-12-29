//! OS side effects of a settings change: launch at login.

use std::sync::Arc;

use freefall_app_core::autostart::system_autostart;
use freefall_app_core::settings::Settings;

use crate::App;

pub fn apply(app: &Arc<App>, before: &Settings, after: &Settings) {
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
