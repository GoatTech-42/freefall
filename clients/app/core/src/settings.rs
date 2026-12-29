//! Settings the app keeps between runs: a JSON file in the app's config
//! folder, written atomically (owner-only on Unix). Nothing secret lives here:
//! keys are in the OS credential store.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::hotkey::Shortcut;
use crate::models;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// "" = follow the OS language, else "en" or "nl".
    pub language: String,
    pub onboarded: bool,
    /// The onboarding page left on, so a first run that is closed resumes.
    pub onboarding_step: String,
    pub provider: String,
    pub model: String,
    /// The address of the user's own server, for the provider of that name.
    pub server_url: String,
    pub default_mode: String,
    /// Talk shortcut, "ctrl+space".
    pub talk_shortcut: String,
    /// Shows the window, and stops the running task; "" = off.
    pub open_shortcut: String,
    pub stop_shortcut: String,
    /// Spoken replies (off: answers are written on screen).
    pub voice_on: bool,
    pub voice_rate: f64,
    /// Speech-to-text: "" = the brain's default, a local model id, or "whisper-local".
    pub stt: String,
    pub stt_language: String,
    /// The microphone by its name, "" = the one the system uses.
    pub microphone: String,
    pub auto_start_brain: bool,
    pub launch_at_login: bool,
    pub update_daily: bool,
    /// The user pressed "I understand" on the disclosure (the first yes is needed even when
    /// everything stays on this computer, as in the client core's consent step).
    pub consent_given: bool,
    /// Who the user accepted to send data to (the disclosure gate).
    pub consent_recipients: Vec<String>,
    /// Private mode scope remembered from the last use.
    pub private_app: String,
    /// The display to share, by its `DisplayEntry::key`; "" = the main one.
    pub display: String,
    /// Programs whose windows are black in every picture the model gets.
    pub hidden_apps: Vec<String>,
    /// "Allow Drive mode": Drive uses the real pointer and keyboard. Off by
    /// default; only the user's explicit action in Settings turns it on.
    pub drive_consent: bool,
    /// Home: "one-box" (the request box on top, the last task under it) or
    /// "conversation" (requests and answers stack up, the box at the bottom).
    pub home_layout: String,
    /// "" = as the system, else "light" or "dark".
    pub theme: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            language: String::new(),
            onboarded: false,
            onboarding_step: "agent".into(),
            provider: "demo".into(),
            model: String::new(),
            server_url: String::new(),
            default_mode: "dry-run".into(),
            talk_shortcut: "ctrl+space".into(),
            open_shortcut: String::new(),
            stop_shortcut: String::new(),
            voice_on: false,
            voice_rate: 0.5,
            stt: String::new(),
            stt_language: String::new(),
            microphone: String::new(),
            auto_start_brain: true,
            launch_at_login: false,
            update_daily: false,
            consent_given: false,
            consent_recipients: Vec::new(),
            private_app: String::new(),
            display: String::new(),
            hidden_apps: Vec::new(),
            drive_consent: false,
            home_layout: "one-box".into(),
            theme: String::new(),
        }
    }
}

impl Settings {
    /// Refuse values that could do harm later (a flag in a command line, a
    /// path in a name) and clamp numbers. Run on every write and every read.
    pub fn validate(&mut self) -> Result<(), String> {
        if !["", "en", "nl"].contains(&self.language.as_str()) {
            return Err("language is en, nl or empty".into());
        }
        models::spec(&self.provider, &self.model)?;
        if !self.server_url.is_empty() || self.provider == models::OWN_SERVER {
            self.server_url = models::server_url(&self.server_url)?;
        }
        if !["dry-run", "background", "guide"].contains(&self.default_mode.as_str()) {
            return Err("default mode is dry-run, background or guide".into());
        }
        if Shortcut::parse(&self.talk_shortcut).is_none() {
            return Err("unknown talk shortcut".into());
        }
        self.extra_shortcuts()?;
        self.voice_rate = self.voice_rate.clamp(0.1, 1.0);
        let stt_ok = self.stt.is_empty()
            || self.stt == models::WHISPER_LOCAL
            || models::SPEECH_MODELS.contains(&self.stt.as_str());
        if !stt_ok {
            return Err("unknown speech-to-text".into());
        }
        if !models::STT_LANGUAGES.contains(&self.stt_language.as_str()) {
            return Err("unknown speech language".into());
        }
        if self.microphone.chars().count() > 200 || self.microphone.chars().any(char::is_control) {
            return Err("bad microphone name".into());
        }
        if self.private_app.chars().count() > 100 || self.private_app.chars().any(char::is_control) {
            return Err("bad app name".into());
        }
        if self.display.chars().count() > 300 || self.display.chars().any(char::is_control) {
            return Err("bad display".into());
        }
        if self.hidden_apps.len() > 100
            || self
                .hidden_apps
                .iter()
                .any(|a| a.trim().is_empty() || a.chars().count() > 100 || a.chars().any(char::is_control))
        {
            return Err("bad app name".into());
        }
        if !["one-box", "conversation"].contains(&self.home_layout.as_str()) {
            return Err("home layout is one-box or conversation".into());
        }
        if !["", "light", "dark"].contains(&self.theme.as_str()) {
            return Err("theme is light, dark or empty".into());
        }
        self.onboarding_step = match self.onboarding_step.as_str() {
            s @ ("agent" | "share" | "ready") => s,
            // Pages of the first guide, now one.
            "permissions" | "voice" | "practice" | "done" => "ready",
            _ => "agent",
        }
        .into();
        self.consent_recipients
            .retain(|r| r.chars().count() <= 100 && !r.chars().any(char::is_control));
        self.consent_recipients.sort();
        self.consent_recipients.dedup();
        self.consent_recipients.truncate(16);
        Ok(())
    }

    /// The two extra shortcuts: known, free to take, and no two the same.
    /// The errors are codes the UI has words for.
    fn extra_shortcuts(&self) -> Result<(), String> {
        let mut taken = vec![Shortcut::parse(&self.talk_shortcut)];
        for text in [&self.open_shortcut, &self.stop_shortcut] {
            if text.is_empty() {
                continue;
            }
            let s = Shortcut::parse(text).ok_or("shortcut_unknown")?;
            if s.conflict().is_some() {
                return Err("shortcut_reserved".into());
            }
            if taken.contains(&Some(s.clone())) {
                return Err("shortcut_double".into());
            }
            taken.push(Some(s));
        }
        Ok(())
    }

    /// Extra `serve` arguments for the brain: provider, speech model and
    /// language. Built only from validated values.
    pub fn brain_args(&self) -> Result<Vec<String>, String> {
        let mut out = vec!["--provider".to_string(), models::spec(&self.provider, &self.model)?];
        if !self.stt.is_empty() {
            out.extend(["--stt".to_string(), self.stt.clone()]);
        }
        if !self.stt_language.is_empty() {
            out.extend(["--stt-language".to_string(), self.stt_language.clone()]);
        }
        Ok(out)
    }

    /// Everyone who would receive data with these settings, as the client's
    /// consent step names them (`freefall_client_core::disclosure`): the
    /// planner's company. The live list also names the safety check and
    /// speech service the brain reports; the session asks again for those.
    pub fn recipients(&self) -> Vec<String> {
        let spec = models::spec(&self.provider, &self.model).unwrap_or_default();
        freefall_client_core::disclosure::recipient(&spec, &|vendor| {
            (vendor == "openai-compatible").then(|| self.server_url.clone())
        })
        .into_iter()
        .collect()
    }

    /// The user's own server, when it is the provider in use.
    pub fn own_server(&self) -> Option<&str> {
        (self.provider == models::OWN_SERVER).then_some(self.server_url.as_str())
    }

    /// The accepted consent covers everyone who would receive data now.
    pub fn consent_covered(&self) -> bool {
        self.consent_given && self.recipients().iter().all(|r| self.consent_recipients.contains(r))
    }

    /// Whether voice stays on this computer (a local speech model or Whisper on loopback).
    pub fn voice_local(&self) -> bool {
        self.stt == models::WHISPER_LOCAL || models::SPEECH_MODELS.contains(&self.stt.as_str())
    }
}

/// Who turns speech into text. The brain decides it with the same rules at its
/// start (`serve_notes` and `keep_local` in the Python package).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum Speech {
    /// A model or a Whisper server on this computer.
    Here,
    /// This company gets the recording.
    Service { name: &'static str },
    /// Nobody: talking cannot work yet.
    Off,
    /// The user's own brain or its configuration decides.
    Unknown,
}

impl Settings {
    /// `has_key`: a key the brain would be given, by the name of its variable.
    pub fn speech(&self, has_key: &dyn Fn(&str) -> bool) -> Speech {
        if self.voice_local() {
            Speech::Here
        } else if self.provider == "local" || (self.own_server().is_some() && self.recipients().is_empty()) {
            // A model on this computer keeps the voice here too, whatever keys there are.
            Speech::Off
        } else if has_key("OPENAI_API_KEY") {
            Speech::Service { name: "OpenAI" }
        } else if self.provider == "deepseek" && has_key("DEEPSEEK_API_KEY") {
            Speech::Service { name: "DeepSeek" }
        } else {
            Speech::Off
        }
    }
}

#[derive(Clone)]
pub struct SettingsStore {
    path: Option<PathBuf>,
    value: Arc<Mutex<Settings>>,
}

impl SettingsStore {
    /// In memory only (`--fake` runs and tests).
    pub fn memory() -> Self {
        SettingsStore {
            path: None,
            value: Arc::default(),
        }
    }

    /// `dir/settings.json`; a missing or unreadable file gives the defaults.
    pub fn open(dir: &Path) -> Self {
        let path = dir.join("settings.json");
        let mut s: Settings = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        if s.validate().is_err() {
            s = Settings::default();
        }
        SettingsStore {
            path: Some(path),
            value: Arc::new(Mutex::new(s)),
        }
    }

    pub fn get(&self) -> Settings {
        self.value.lock().unwrap().clone()
    }

    /// Change and save. A change that does not validate is refused and nothing is written.
    pub fn update(&self, f: impl FnOnce(&mut Settings)) -> Result<Settings, String> {
        let mut guard = self.value.lock().unwrap();
        let mut next = guard.clone();
        f(&mut next);
        next.validate()?;
        if let Some(path) = &self.path {
            write_private(path, &serde_json::to_vec_pretty(&next).map_err(|e| e.to_string())?)?;
        }
        *guard = next.clone();
        Ok(next)
    }
}

/// Write `bytes` to `path` through a temp file, owner-only on Unix.
pub fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    let tmp = path.with_extension("tmp");
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&tmp).map_err(|e| format!("cannot write settings: {e}"))?;
    f.write_all(bytes)
        .and_then(|()| f.sync_all())
        .map_err(|e| format!("cannot write settings: {e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("cannot save settings: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ff-settings-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn speech_needs_a_key_for_it_or_a_model_here() {
        let with = |provider: &str, stt: &str, keys: &[&str]| {
            Settings {
                provider: provider.into(),
                stt: stt.into(),
                ..Default::default()
            }
            .speech(&|k| keys.contains(&k))
        };
        assert_eq!(with("anthropic", "", &["ANTHROPIC_API_KEY"]), Speech::Off);
        let openai = Speech::Service { name: "OpenAI" };
        assert_eq!(with("anthropic", "", &["ANTHROPIC_API_KEY", "OPENAI_API_KEY"]), openai);
        assert_eq!(with("deepseek", "", &["DEEPSEEK_API_KEY", "OPENAI_API_KEY"]), openai);
        let deepseek = Speech::Service { name: "DeepSeek" };
        assert_eq!(with("deepseek", "", &["DEEPSEEK_API_KEY"]), deepseek);
        assert_eq!(
            with("anthropic", "", &["DEEPSEEK_API_KEY"]),
            Speech::Off,
            "not the planner"
        );
        assert_eq!(with("local", "", &["OPENAI_API_KEY"]), Speech::Off);
        assert_eq!(with("local", "whisper-local", &[]), Speech::Here);
    }

    #[test]
    fn defaults_are_safe() {
        let s = Settings::default();
        assert_eq!((s.provider.as_str(), s.default_mode.as_str()), ("demo", "dry-run"));
        assert!(!s.voice_on, "spoken replies are off until turned on");
        assert!(!s.onboarded && s.auto_start_brain && !s.launch_at_login && !s.update_daily);
        assert!(!s.drive_consent, "Drive is off until the user allows it");
        assert_eq!(s.talk_shortcut, "ctrl+space");
        assert_eq!(s.home_layout, "one-box");
        assert_eq!(s.theme, "", "as the system");
        assert_eq!(s.microphone, "", "the microphone the system uses");
    }

    #[test]
    fn a_file_from_before_the_home_layout_and_the_short_guide_still_opens() {
        let d = dir("older");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            d.join("settings.json"),
            r#"{"provider":"openai","onboarding_step":"practice"}"#,
        )
        .unwrap();
        let s = SettingsStore::open(&d).get();
        assert_eq!(
            (s.provider.as_str(), s.home_layout.as_str(), s.onboarding_step.as_str()),
            ("openai", "one-box", "ready")
        );
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn settings_survive_a_restart_and_the_file_is_private() {
        let d = dir("persist");
        let store = SettingsStore::open(&d);
        store
            .update(|s| {
                s.provider = "openai".into();
                s.voice_on = true;
                s.stt_language = "nl".into();
            })
            .unwrap();
        let again = SettingsStore::open(&d).get();
        assert_eq!(
            (again.provider.as_str(), again.voice_on, again.stt_language.as_str()),
            ("openai", true, "nl")
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(d.join("settings.json")).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_bad_change_is_refused_and_not_written() {
        let d = dir("bad");
        let store = SettingsStore::open(&d);
        for f in [
            (|s: &mut Settings| s.provider = "evil".into()) as fn(&mut Settings),
            |s| s.model = "--stt x".into(),
            |s| s.language = "fr".into(),
            |s| s.stt = "whisper:../../x".into(),
            |s| s.stt_language = "--x".into(),
            |s| s.talk_shortcut = "banana".into(),
            |s| s.default_mode = "drive".into(),
            |s| s.home_layout = "three-boxes".into(),
            |s| s.microphone = "a\nb".into(),
            |s| s.theme = "sepia".into(),
            |s| s.hidden_apps = vec![" ".into()],
            |s| s.display = "a\nb".into(),
        ] {
            assert!(store.update(f).is_err());
        }
        assert!(!d.join("settings.json").exists());
        assert_eq!(store.get(), Settings::default());
    }

    #[test]
    fn a_corrupt_or_hostile_file_falls_back_to_the_defaults() {
        let d = dir("corrupt");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("settings.json"), "{not json").unwrap();
        assert_eq!(SettingsStore::open(&d).get(), Settings::default());
        std::fs::write(
            d.join("settings.json"),
            r#"{"provider":"openai","model":"--evil flag"}"#,
        )
        .unwrap();
        assert_eq!(SettingsStore::open(&d).get(), Settings::default());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn the_brain_gets_only_validated_arguments() {
        let mut s = Settings {
            provider: "openrouter".into(),
            stt: "parakeet:v3".into(),
            stt_language: "nl".into(),
            ..Default::default()
        };
        s.validate().unwrap();
        assert_eq!(
            s.brain_args().unwrap(),
            [
                "--provider",
                "openrouter:openai/gpt-6.1-terra",
                "--stt",
                "parakeet:v3",
                "--stt-language",
                "nl"
            ]
        );
        assert!(s.voice_local());
        s.stt.clear();
        assert!(!s.voice_local());
    }

    #[test]
    fn an_own_server_is_named_by_its_address_and_a_new_one_asks_again() {
        let mut s = Settings {
            provider: models::OWN_SERVER.into(),
            model: "qwen3-vl".into(),
            server_url: "https://a.example/v1".into(),
            consent_given: true,
            ..Default::default()
        };
        s.validate().unwrap();
        assert_eq!(s.recipients(), ["the OpenAI-compatible server at a.example"]);
        s.consent_recipients = s.recipients();
        assert!(s.consent_covered());
        s.server_url = "https://b.example/v1".into();
        assert!(!s.consent_covered());
        s.server_url = "http://localhost:8000/v1".into();
        assert!(s.recipients().is_empty(), "it stays on this computer");
        assert_eq!(s.speech(&|_| true), Speech::Off, "and so does the voice");
        for (url, model) in [("", "m"), ("http://a.example", "m"), ("https://a.example", "")] {
            (s.server_url, s.model) = (url.into(), model.into());
            assert!(s.validate().is_err(), "{url} {model}");
        }
    }

    #[test]
    fn the_extra_shortcuts_are_off_and_never_taken_twice() {
        let mut s = Settings::default();
        assert_eq!((s.open_shortcut.as_str(), s.stop_shortcut.as_str()), ("", ""));
        s.open_shortcut = "ctrl+alt+f".into();
        s.stop_shortcut = "ctrl+alt+s".into();
        assert!(s.validate().is_ok());
        for (open, stop, why) in [
            ("ctrl+alt+f", "Alt+Ctrl+F", "shortcut_double"),
            ("ctrl+space", "", "shortcut_double"),
            ("", "ctrl+c", "shortcut_reserved"),
            ("banana", "", "shortcut_unknown"),
        ] {
            (s.open_shortcut, s.stop_shortcut) = (open.into(), stop.into());
            assert_eq!(s.validate(), Err(why.to_string()), "{open} {stop}");
        }
    }

    #[test]
    fn consent_must_cover_every_recipient() {
        let mut s = Settings {
            provider: "openai".into(),
            ..Default::default()
        };
        assert_eq!(s.recipients(), ["OpenAI"]);
        assert!(!s.consent_covered());
        s.consent_given = true;
        s.consent_recipients = vec!["OpenAI".into()];
        assert!(s.consent_covered());
        s.provider = "anthropic".into();
        assert_eq!(s.recipients(), ["Anthropic"]);
        assert!(!s.consent_covered(), "a new company asks again");
        s.provider = "demo".into();
        assert!(
            s.consent_covered(),
            "nothing leaves this computer once the first yes is given"
        );
        s.consent_given = false;
        assert!(!s.consent_covered(), "the first yes is needed even then");
        s.provider = "openrouter".into();
        assert_eq!(s.recipients(), ["OpenRouter (OpenAI model)"]);
    }
}
