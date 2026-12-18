//! "Use my ChatGPT plan": the brain plans through the Codex CLI the user
//! installed and signed in with (`codex login`). Ported from
//! `ChatGPTPlan.swift`. Freefall never installs Codex and never opens its
//! credential files: it only runs `codex login status`, and keeps one category
//! of the answer (with an API key sign-in the text holds a masked key).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SignIn {
    Missing,
    Chatgpt,
    ApiKey,
    SignedOut,
    Unknown,
}

impl SignIn {
    /// The option can be turned on only with a ChatGPT sign-in.
    pub fn usable(self) -> bool {
        self == SignIn::Chatgpt
    }
}

// Discovery and login status belong to the brain. The UI receives only the
// category, never a CLI path, raw output or account information.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_chatgpt_login_enables_the_plan() {
        for category in ["missing", "unknown", "api-key", "signed-out", "chatgpt"] {
            let status: SignIn = serde_json::from_value(category.into()).unwrap();
            assert_eq!(status.usable(), category == "chatgpt");
        }
        assert!(serde_json::from_str::<SignIn>("null").is_err());
    }
}
