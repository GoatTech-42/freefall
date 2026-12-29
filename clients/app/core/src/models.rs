//! The model providers, speech models and languages the app offers. Mirrors
//! `BrainLaunch.providers` and `LocalSpeechModel` in the Swift app
//! (`app/Sources/FreefallCore`). Provider ids and model names are checked
//! here before they reach the brain's command line.

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Provider {
    /// Stable id stored in settings.
    pub id: &'static str,
    pub name: &'static str,
    /// The brain's spec prefix (`--provider vendor:model`).
    pub vendor: &'static str,
    /// Credential-store account = env var name; None = no key.
    pub key_account: Option<&'static str>,
    pub default_model: &'static str,
    /// The page that makes a key. The one address the UI can have opened, by provider id only.
    pub key_page: Option<&'static str>,
}

impl Provider {
    /// The Demo model replays a script without looking at the screen.
    pub fn scripted(&self) -> bool {
        self.vendor == "fake"
    }
}

pub const PROVIDERS: &[Provider] = &[
    Provider {
        id: "openrouter",
        name: "OpenRouter",
        vendor: "openrouter",
        key_account: Some("OPENROUTER_API_KEY"),
        default_model: "openai/gpt-6.1-terra",
        key_page: Some("https://openrouter.ai/keys"),
    },
    Provider {
        id: "openai",
        name: "OpenAI",
        vendor: "openai",
        key_account: Some("OPENAI_API_KEY"),
        default_model: "gpt-6.1-terra",
        key_page: Some("https://platform.openai.com/api-keys"),
    },
    Provider {
        id: "anthropic",
        name: "Anthropic",
        vendor: "anthropic",
        key_account: Some("ANTHROPIC_API_KEY"),
        default_model: "claude-haiku-5-5",
        key_page: Some("https://console.anthropic.com/settings/keys"),
    },
    Provider {
        id: "gemini",
        name: "Gemini",
        vendor: "gemini",
        key_account: Some("GEMINI_API_KEY"),
        default_model: "gemini-3.1-flash-lite",
        key_page: Some("https://aistudio.google.com/apikey"),
    },
    Provider {
        id: "deepseek",
        name: "DeepSeek",
        vendor: "deepseek",
        key_account: Some("DEEPSEEK_API_KEY"),
        default_model: "deepseek-flash",
        key_page: Some("https://platform.deepseek.com/api_keys"),
    },
    Provider {
        id: "local",
        name: "Local",
        vendor: "ollama",
        key_account: None,
        default_model: "qwen2.5vl:7b",
        key_page: None,
    },
    Provider {
        id: "chatgpt",
        name: "ChatGPT plan",
        vendor: "chatgpt",
        key_account: None,
        default_model: "default",
        key_page: None,
    },
    Provider {
        id: "demo",
        name: "Demo",
        vendor: "fake",
        key_account: None,
        default_model: "demo",
        key_page: None,
    },
];

pub fn provider(id: &str) -> Option<&'static Provider> {
    PROVIDERS.iter().find(|p| p.id == id)
}

/// The brain's `--provider` value: `vendor:model`, the default model when `model` is empty.
/// The model is limited to the characters real model names use, so a stored
/// value can never become another flag.
pub fn spec(provider_id: &str, model: &str) -> Result<String, String> {
    let p = provider(provider_id).ok_or("unknown provider")?;
    let m = model.trim();
    let m = if m.is_empty() { p.default_model } else { m };
    if !good_name(m) {
        return Err("bad model name".into());
    }
    Ok(format!("{}:{m}", p.vendor))
}

fn good_name(m: &str) -> bool {
    !m.is_empty()
        && m.len() <= 100
        && m.chars().all(|c| c.is_ascii_alphanumeric() || "._:/@-".contains(c))
        && !m.starts_with('-')
}

/// Most models a list in Settings shows.
const MOST_MODELS: usize = 100;

/// The names a list of models may offer: those [`spec`] takes.
pub fn nameable(mut names: Vec<String>) -> Vec<String> {
    names.retain(|m| good_name(m));
    names.truncate(MOST_MODELS);
    names
}

/// The mode a session really gets: the Demo model is a dry run or Guide only.
pub fn effective_mode<'a>(provider_id: &str, requested: &'a str) -> &'a str {
    match provider(provider_id) {
        Some(p) if p.scripted() => {
            if requested == "guide" {
                "guide"
            } else {
                "dry-run"
            }
        }
        _ => requested,
    }
}

/// On-device speech models the brain can download (`freefall speech-model`).
pub const SPEECH_MODELS: [&str; 4] = ["parakeet:v3", "canary:180m-flash", "whisper:small", "whisper:turbo"];
pub const DEFAULT_SPEECH_MODEL: &str = "parakeet:v3";
/// Speech-to-text on a Whisper server on this computer (loopback only).
pub const WHISPER_LOCAL: &str = "whisper-local";
pub const WHISPER_LOCAL_URL: &str = "http://127.0.0.1:8178/v1";

/// Whisper language codes offered in Settings (empty = detect).
pub const STT_LANGUAGES: [&str; 13] = [
    "", "en", "nl", "es", "fr", "de", "pt", "ar", "hi", "zh", "ja", "ko", "ru",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specs_use_the_vendor_and_the_default_model() {
        assert_eq!(spec("openai", "").unwrap(), "openai:gpt-6.1-terra");
        assert_eq!(
            spec("openrouter", " google/gemini-3.1-flash-lite ").unwrap(),
            "openrouter:google/gemini-3.1-flash-lite"
        );
        assert_eq!(spec("demo", "").unwrap(), "fake:demo");
        assert_eq!(spec("local", "qwen2.5vl:7b").unwrap(), "ollama:qwen2.5vl:7b");
    }

    #[test]
    fn a_model_name_can_never_become_a_flag_or_a_shell_word() {
        for bad in ["--stt x", "-x", "a b", "a;b", "a$(b)", "a\nb", &"x".repeat(101)] {
            assert!(spec("openai", bad).is_err(), "{bad}");
        }
        assert!(spec("nope", "").is_err());
    }

    #[test]
    fn keys_belong_to_known_accounts_only() {
        for p in PROVIDERS {
            if let Some(a) = p.key_account {
                assert!(crate::keys::KEY_NAMES.contains(&a), "{a}");
                assert!(p.key_page.is_some_and(|u| u.starts_with("https://")), "{}", p.id);
            }
        }
    }

    #[test]
    fn the_demo_model_never_acts() {
        assert_eq!(effective_mode("demo", "background"), "dry-run");
        assert_eq!(effective_mode("demo", "guide"), "guide");
        assert_eq!(effective_mode("openai", "background"), "background");
    }
}
