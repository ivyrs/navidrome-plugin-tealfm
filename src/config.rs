//! Plugin configuration: which AT Protocol account each Navidrome user maps to.

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UserConfig {
    /// The Navidrome username.
    pub username: String,
    /// An AT Protocol handle (`alice.bsky.social`) or DID.
    pub identifier: String,
    pub app_password: String,
    /// Optional PDS base URL; skips automatic discovery when set.
    #[serde(default)]
    pub pds: Option<String>,
}

impl UserConfig {
    /// Config is stored as strings, so be forgiving about stray whitespace and
    /// a leading `@` on handles.
    fn normalized(mut self) -> Self {
        self.username = self.username.trim().to_string();
        self.identifier = self.identifier.trim().trim_start_matches('@').to_string();
        self.app_password = self.app_password.trim().to_string();
        self.pds = self
            .pds
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty());
        self
    }

    pub fn is_complete(&self) -> bool {
        !self.identifier.is_empty() && !self.app_password.is_empty()
    }
}

/// Parse the `users` config value, which Navidrome hands over as a JSON string.
pub fn parse_users(raw: &str) -> Result<Vec<UserConfig>, String> {
    if raw.trim().is_empty() {
        return Ok(Vec::new());
    }
    let users: Vec<UserConfig> =
        serde_json::from_str(raw).map_err(|e| format!("invalid `users` config: {e}"))?;
    Ok(users.into_iter().map(UserConfig::normalized).collect())
}

/// Navidrome treats usernames case-insensitively.
pub fn find<'a>(users: &'a [UserConfig], username: &str) -> Option<&'a UserConfig> {
    users
        .iter()
        .find(|u| u.username.eq_ignore_ascii_case(username.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const RAW: &str = r#"[
        {"username":"Alice","identifier":" @alice.bsky.social ","appPassword":"abcd-efgh-ijkl-mnop"},
        {"username":"bob","identifier":"did:plc:abc","appPassword":"x","pds":" https://pds.example.com "},
        {"username":"carol","identifier":"carol.test","appPassword":"x","pds":"  "}
    ]"#;

    #[test]
    fn parses_and_normalizes() {
        let users = parse_users(RAW).unwrap();
        assert_eq!(users[0].identifier, "alice.bsky.social");
        assert_eq!(users[0].pds, None);
        assert_eq!(users[1].pds.as_deref(), Some("https://pds.example.com"));
        assert_eq!(users[2].pds, None);
    }

    #[test]
    fn finds_case_insensitively() {
        let users = parse_users(RAW).unwrap();
        assert_eq!(find(&users, "alice").unwrap().username, "Alice");
        assert_eq!(find(&users, "BOB").unwrap().identifier, "did:plc:abc");
        assert!(find(&users, "mallory").is_none());
    }

    #[test]
    fn empty_and_invalid() {
        assert!(parse_users("").unwrap().is_empty());
        assert!(parse_users("{not json").is_err());
    }

    #[test]
    fn completeness() {
        let mut u = parse_users(RAW).unwrap().remove(0);
        assert!(u.is_complete());
        u.app_password.clear();
        assert!(!u.is_complete());
    }
}
