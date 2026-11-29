//! The plugin's behaviour, independent of how Navidrome calls it.

use crate::atproto::Client;
use crate::config::{self, UserConfig};
use crate::error::Failure;
use crate::host::Host;
use crate::play;
use nd_pdk::scrobbler::ScrobbleRequest;

/// Navidrome asks this before every event, so it must not touch the network.
/// Bad credentials surface later, as `not_authorized` from [`scrobble`].
pub fn is_authorized(users_json: &str, username: &str) -> bool {
    config::parse_users(users_json)
        .ok()
        .and_then(|users| config::find(&users, username).map(UserConfig::is_complete))
        .unwrap_or(false)
}

pub fn scrobble<H: Host>(host: &H, users_json: &str, req: &ScrobbleRequest) -> Result<(), Failure> {
    let users = config::parse_users(users_json).map_err(Failure::NotAuthorized)?;
    let user = config::find(&users, &req.username)
        .filter(|u| u.is_complete())
        .ok_or_else(|| {
            Failure::NotAuthorized(format!("no teal.fm account configured for {:?}", req.username))
        })?;

    let timestamp = if req.timestamp > 0 { req.timestamp } else { now_secs() };
    let play = play::build(&req.track, timestamp)?;
    Client::new(host).put_play(user, &play.rkey, &play.record)
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{HttpRequest, HttpResponse};
    use nd_pdk::scrobbler::TrackInfo;
    use std::cell::RefCell;

    const USERS: &str = r#"[{"username":"alice","identifier":"alice.test","appPassword":"pw","pds":"https://pds.test"},
                            {"username":"nopw","identifier":"nopw.test","appPassword":""}]"#;

    #[derive(Default)]
    struct Fake {
        bodies: RefCell<Vec<String>>,
    }
    impl Host for Fake {
        fn http(&self, req: HttpRequest) -> Result<HttpResponse, String> {
            let body = if req.url.ends_with("createSession") {
                r#"{"did":"did:plc:abc","accessJwt":"A","refreshJwt":"R"}"#
            } else {
                self.bodies.borrow_mut().push(String::from_utf8(req.body).unwrap());
                "{}"
            };
            Ok(HttpResponse { status: 200, headers: vec![], body: body.into() })
        }
        fn kv_get(&self, _: &str) -> Option<Vec<u8>> { None }
        fn kv_set(&self, _: &str, _: Vec<u8>) {}
    }

    fn req(username: &str) -> ScrobbleRequest {
        ScrobbleRequest {
            username: username.into(),
            track: TrackInfo { id: "t".into(), title: "Song".into(), artist: "Band".into(), ..Default::default() },
            timestamp: 1_703_270_400,
        }
    }

    #[test]
    fn authorization_is_config_only() {
        assert!(is_authorized(USERS, "alice"));
        assert!(is_authorized(USERS, "ALICE"));
        assert!(!is_authorized(USERS, "nopw"), "missing password");
        assert!(!is_authorized(USERS, "bob"), "not configured");
        assert!(!is_authorized("", "alice"));
        assert!(!is_authorized("garbage", "alice"));
    }

    #[test]
    fn writes_a_play_for_a_configured_user() {
        let f = Fake::default();
        scrobble(&f, USERS, &req("alice")).unwrap();
        let sent: serde_json::Value = serde_json::from_str(&f.bodies.borrow()[0]).unwrap();
        assert_eq!(sent["record"]["trackName"], "Song");
        assert_eq!(sent["record"]["playedTime"], "2023-12-22T18:40:00Z");
        assert_eq!(sent["collection"], "fm.teal.feed.play");
    }

    #[test]
    fn unconfigured_or_misconfigured_users_are_not_authorized() {
        for (cfg, user) in [(USERS, "bob"), (USERS, "nopw"), ("garbage", "alice")] {
            let err = scrobble(&Fake::default(), cfg, &req(user)).unwrap_err();
            assert!(matches!(err, Failure::NotAuthorized(_)), "{user}: {err}");
        }
    }
}
