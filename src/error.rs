//! Failure classification shared by every layer.
//!
//! Navidrome only understands three outcomes from a scrobbler plugin, and it
//! recovers them by searching the error *message* for a token, so [`Display`]
//! must emit exactly those tokens. Anything it cannot recognise is treated as
//! unrecoverable, which silently drops the scrobble.

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// The user's credentials or identity are wrong and need fixing.
    NotAuthorized(String),
    /// A transient problem; Navidrome will retry, optionally after a delay.
    RetryLater {
        after_secs: Option<u64>,
        message: String,
    },
    /// Retrying cannot help; the scrobble is discarded.
    Unrecoverable(String),
}

impl Failure {
    pub fn retry(message: impl Into<String>) -> Self {
        Failure::RetryLater {
            after_secs: None,
            message: message.into(),
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Failure::NotAuthorized(m) => write!(f, "scrobbler(not_authorized): {m}"),
            Failure::RetryLater {
                after_secs: Some(s),
                message,
            } => write!(f, "scrobbler(retry_later:{s}): {message}"),
            Failure::RetryLater {
                after_secs: None,
                message,
            } => write!(f, "scrobbler(retry_later): {message}"),
            Failure::Unrecoverable(m) => write!(f, "scrobbler(unrecoverable): {m}"),
        }
    }
}

impl std::error::Error for Failure {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_match_what_navidrome_parses() {
        assert_eq!(
            Failure::NotAuthorized("x".into()).to_string(),
            "scrobbler(not_authorized): x"
        );
        assert_eq!(Failure::retry("x").to_string(), "scrobbler(retry_later): x");
        assert_eq!(
            Failure::RetryLater {
                after_secs: Some(30),
                message: "x".into()
            }
            .to_string(),
            "scrobbler(retry_later:30): x"
        );
        assert_eq!(
            Failure::Unrecoverable("x".into()).to_string(),
            "scrobbler(unrecoverable): x"
        );
    }
}
