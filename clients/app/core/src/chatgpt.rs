//! "Use my ChatGPT plan": the brain plans through the Codex CLI the user
//! installed and signed in with (`codex login`). Freefall never installs Codex
//! and never opens its credential files.
//!
//! The brain answers whether it can be used (`codex.py`, run by
//! [`crate::brain_cli::BrainCli::chatgpt_check`]): it knows the folders of each
//! OS, refuses a CLI another account can change, and gives an npm install the
//! Node beside it. A second search here once read such an install as signed out.

use serde::{Deserialize, Serialize};

/// The questions, in the brain's Python. Fixed text of this app, no value in it.
pub const SCRIPT: &str = include_str!("codex.py");

/// One category of `codex login status`; its words are never kept (with an
/// API key sign-in they hold a masked key).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SignIn {
    Missing,
    Chatgpt,
    ApiKey,
    SignedOut,
    Unknown,
}

/// The brain's answer; anything else says nothing about the sign-in.
pub fn sign_in(answer: &str) -> SignIn {
    serde_json::from_str(answer.trim()).unwrap_or(SignIn::Unknown)
}

/// The plan's models for the picker. Only names the brain's command line takes.
pub fn models(answer: &str) -> Vec<String> {
    let all: Vec<String> = serde_json::from_str(answer.trim()).unwrap_or_default();
    crate::models::nameable(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_brains_answer_is_one_category_or_nothing() {
        assert_eq!(sign_in("\"chatgpt\"\n"), SignIn::Chatgpt);
        assert_eq!(sign_in("\"api-key\""), SignIn::ApiKey);
        assert_eq!(sign_in("\"signed-out\""), SignIn::SignedOut);
        assert_eq!(sign_in("\"missing\""), SignIn::Missing);
        for odd in ["", "chatgpt", "\"yes\"", "Traceback (most recent call last):"] {
            assert_eq!(sign_in(odd), SignIn::Unknown, "{odd}");
        }
    }

    #[test]
    fn only_names_a_command_line_takes_reach_the_list() {
        assert_eq!(models(r#"["gpt-a", "--evil", "b c", "gpt-b"]"#), ["gpt-a", "gpt-b"]);
        assert!(models("error").is_empty());
    }
}
