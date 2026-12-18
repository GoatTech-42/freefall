//! Settings the app keeps between runs: a JSON file in the app's config
//! folder, written atomically (owner-only on Unix). Nothing secret lives here:
//! keys are in the OS credential store.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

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
    pub default_mode: String,
    /// Talk shortcut, "ctrl+space".
    pub talk_shortcut: String,
    /// Spoken replies (off: answers are written on screen).
    pub voice_on: bool,
    pub voice_rate: f64,
    /// Speech-to-text: "" = the brain's default, a local model id, or "whisper-local".
    pub stt: String,
    pub stt_language: String,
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
    /// Input device by name; "" = the system default (Windows only).
    pub mic_device: String,
    /// "Allow Drive mode": Drive uses the real pointer and keyboard. Off by
    /// default; only the user's explicit action in Settings turns it on.
    pub drive_consent: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            language: String::new(),
            onboarded: false,
            onboarding_step: "agent".into(),
            provider: "demo".into(),
            model: String::new(),
            default_mode: "dry-run".into(),
            talk_shortcut: "ctrl+space".into(),
            voice_on: false,
            voice_rate: 0.5,
            stt: String::new(),
            stt_language: String::new(),
            auto_start_brain: true,
            launch_at_login: false,
            update_daily: false,
            consent_given: false,
            consent_recipients: Vec::new(),
            private_app: String::new(),
            mic_device: String::new(),
            drive_consent: false,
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
        if !["dry-run", "background", "guide"].contains(&self.default_mode.as_str()) {
            return Err("default mode is dry-run, background or guide".into());
        }
        if crate::hotkey::Shortcut::parse(&self.talk_shortcut).is_none() {
            return Err("unknown talk shortcut".into());
        }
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
        if self.mic_device.chars().count() > 200 || self.mic_device.chars().any(char::is_control) {
            return Err("bad microphone name".into());
        }
        if self.private_app.chars().count() > 100 || self.private_app.chars().any(char::is_control) {
            return Err("bad app name".into());
        }
        if !["agent", "share", "permissions", "voice", "practice", "done"].contains(&self.onboarding_step.as_str()) {
            self.onboarding_step = "agent".into();
        }
        self.consent_recipients
            .retain(|r| r.chars().count() <= 100 && !r.chars().any(char::is_control));
        self.consent_recipients.sort();
        self.consent_recipients.dedup();
        self.consent_recipients.truncate(16);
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
        freefall_client_core::disclosure::recipient(&spec, &|_| None)
            .into_iter()
            .collect()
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
    fn defaults_are_safe() {
        let s = Settings::default();
        assert_eq!((s.provider.as_str(), s.default_mode.as_str()), ("demo", "dry-run"));
        assert!(!s.voice_on, "spoken replies are off until turned on");
        assert!(!s.onboarded && s.auto_start_brain && !s.launch_at_login && !s.update_daily);
        assert!(!s.drive_consent, "Drive is off until the user allows it");
        assert_eq!(s.talk_shortcut, "ctrl+space");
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
            |s| s.mic_device = "mic\nname".into(),
            |s| s.talk_shortcut = "banana".into(),
            |s| s.default_mode = "drive".into(),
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
                "openrouter:google/gemini-3.1-flash-lite",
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
        assert_eq!(s.recipients(), ["OpenRouter (Google model)"]);
    }
}
