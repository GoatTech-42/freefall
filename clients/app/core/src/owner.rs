//! The owner token of the brain this app starts. The handshake itself (nonce,
//! HMAC-SHA256 proofs, verifying the brain's answer before anything is sent)
//! is the client core's (`freefall_client_core::owner`, with
//! `ClientConfig::owner_token`); this only makes and holds the token.
//!
//! The token is 32 random bytes from the OS generator, kept in memory: it
//! goes to the brain as an environment variable at start, never into
//! arguments, files or logs, and never over the socket.

pub use freefall_client_core::owner::TOKEN_ENV;

#[derive(Clone)]
pub struct OwnerToken(String);

impl std::fmt::Debug for OwnerToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<owner token>")
    }
}

impl OwnerToken {
    /// A fresh token: 64 hex characters.
    pub fn new() -> Result<Self, String> {
        freefall_client_core::owner::random_hex().map(OwnerToken)
    }

    pub fn from_string(s: &str) -> Self {
        OwnerToken(s.to_string())
    }

    /// The value for the brain's environment and the session's proof. The one place it leaves.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_random_and_long_enough_for_the_brain() {
        let a = OwnerToken::new().unwrap();
        let b = OwnerToken::new().unwrap();
        assert_eq!(a.expose().len(), 64);
        assert!(a.expose().chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a.expose(), b.expose());
    }

    #[test]
    fn the_token_never_prints() {
        let t = OwnerToken::from_string("<SECRET>");
        assert!(!format!("{t:?}").contains("SECRET"));
    }
}
