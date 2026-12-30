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

/// A server of the user's own that speaks the OpenAI API.
pub const OWN_SERVER: &str = "server";
/// Its key; it may have none. Stored with the address it belongs to (`KeyStore::set_server`).
pub const SERVER_KEY: &str = "OPENAI_COMPATIBLE_API_KEY";
/// Where the brain reads the address.
pub const SERVER_URL_ENV: &str = "FREEFALL_OPENAI_COMPATIBLE_BASE_URL";

/// Why an address cannot be used, as codes the UI translates.
pub const BAD_ADDRESS: &str = "bad_address";
pub const OPEN_ADDRESS: &str = "open_address";

/// The address as it is stored: https, or http on this computer only (keys and
/// screenshots go there), without credentials, a query or anything odd.
pub fn server_url(text: &str) -> Result<String, &'static str> {
    let text = text.trim().trim_end_matches('/');
    let (scheme, rest) = text.split_once("://").ok_or(BAD_ADDRESS)?;
    let scheme = scheme.to_ascii_lowercase();
    if text.len() > 200 || !["http", "https"].contains(&scheme.as_str()) {
        return Err(BAD_ADDRESS);
    }
    let (server, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let server = server.to_ascii_lowercase();
    let (host, port) = match server.strip_prefix('[').and_then(|s| s.split_once(']')) {
        Some((v6, "")) => (v6, None),
        Some((v6, port)) => (v6, Some(port.strip_prefix(':').ok_or(BAD_ADDRESS)?)),
        None => match server.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (server.as_str(), None),
        },
    };
    let ip = host.parse::<std::net::IpAddr>().ok();
    // Brackets hold an IPv6 address and nothing else.
    let host_ok = if server.starts_with('[') {
        host.parse::<std::net::Ipv6Addr>().is_ok()
    } else {
        !host.is_empty()
            && !host.starts_with(['.', '-'])
            && host.chars().all(|c| c.is_ascii_alphanumeric() || ".-".contains(c))
    };
    let port_ok = port.is_none_or(|p| p.chars().all(|c| c.is_ascii_digit()) && p.parse::<u16>().is_ok_and(|n| n > 0));
    let path_ok = path.chars().all(|c| c.is_ascii_alphanumeric() || "/._~-".contains(c));
    if !port_ok || !path_ok || !host_ok {
        return Err(BAD_ADDRESS);
    }
    if scheme == "http" && host != "localhost" && !ip.is_some_and(|ip| ip.is_loopback()) {
        return Err(OPEN_ADDRESS);
    }
    Ok(format!("{scheme}://{server}{path}"))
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
    // An address, a model and perhaps a key, all of the user's own (`Settings::server_url`).
    Provider {
        id: OWN_SERVER,
        name: "Your own server",
        vendor: "openai-compatible",
        key_account: None,
        default_model: "",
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
    fn an_own_server_is_https_or_on_this_computer() {
        for (typed, kept) in [
            (" https://AI.example.com/v1/ ", "https://ai.example.com/v1"),
            ("https://10.0.0.4:8443", "https://10.0.0.4:8443"),
            ("http://localhost:8000/v1", "http://localhost:8000/v1"),
            ("http://127.0.0.1:1234", "http://127.0.0.1:1234"),
            ("http://[::1]:8000/v1", "http://[::1]:8000/v1"),
        ] {
            assert_eq!(server_url(typed).as_deref(), Ok(kept), "{typed}");
        }
        for open in [
            "http://ai.example.com/v1",
            "http://192.168.1.5:8000",
            "http://localhost.evil.com",
            "http://127.1",
        ] {
            assert_eq!(server_url(open), Err(OPEN_ADDRESS), "{open}");
        }
        for bad in [
            "",
            "ai.example.com",
            "ftp://a.b",
            "https://",
            "https://user:pw@example.com",
            "https://a.b/v1?key=x",
            "https://a.b/#x",
            "https://a b",
            "https://a.b:0",
            "https://a.b:99999",
            "https://a.b:80:80",
            "https://[::1",
            "https://[a.b]",
            "http://localhost\\@a.b",
        ] {
            assert_eq!(server_url(bad), Err(BAD_ADDRESS), "{bad}");
        }
        assert!(spec(OWN_SERVER, "").is_err(), "its model has no default");
        assert_eq!(spec(OWN_SERVER, "qwen3-vl").unwrap(), "openai-compatible:qwen3-vl");
    }

    #[test]
    fn the_demo_model_never_acts() {
        assert_eq!(effective_mode("demo", "background"), "dry-run");
        assert_eq!(effective_mode("demo", "guide"), "guide");
        assert_eq!(effective_mode("openai", "background"), "background");
    }
}
