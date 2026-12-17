fn main() {
    // Only these commands exist for the webview; capabilities/default.json
    // grants exactly them (allow-list, nothing else).
    let app = tauri_build::AppManifest::new().commands(&[
        "boot",
        "ask",
        "stop_task",
        "list_tasks",
        "brain_status",
        "key_status",
        "key_set",
        "key_remove",
        "list_apps",
        "confirm_answer",
        "overlay_model",
        "settings_get",
        "settings_set",
        "accept_consent",
        "set_context",
        "ptt_press",
        "ptt_release",
        "speech_status",
        "speech_install",
        "speech_cancel",
        "speech_remove",
        "history_list",
        "history_clear",
        "notes",
        "update_check",
        "permissions_check",
        "chatgpt_check",
        "onboarding",
        "ollama_models",
        "fit_popover",
        "hide_popover",
    ]);
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(app)).expect("tauri build");
}
