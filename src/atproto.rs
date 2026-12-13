//! A small AT Protocol client: find the PDS, log in with an app password,
//! keep the session alive, and write one record.

use crate::config::UserConfig;
use crate::error::Failure;
use crate::host::{Host, HttpRequest, HttpResponse};
use crate::play;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Used only to turn a handle into a DID. Skipped when `pds` is configured.
const HANDLE_RESOLVER: &str = "https://public.api.bsky.app";
const PLC_DIRECTORY: &str = "https://plc.directory";

/// What we keep between scrobbles so we don't log in every time (createSession
/// is rate limited per account).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct Session {
    /// The config this session was created for. If any of these change, the
    /// session is stale.
    identifier: String,
    pds_override: Option<String>,
    #[serde(default)]
    password_hash: Option<u64>,

    pds: String,
    did: String,
    access_jwt: String,
    refresh_jwt: String,
}

/// Stable FNV-1a 64-bit fingerprint so changing `appPassword` invalidates
/// the cached session without storing the raw password in kvstore.
fn password_hash(secret: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in secret.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// The fields we read from createSession / refreshSession responses.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionResponse {
    did: String,
    access_jwt: String,
    refresh_jwt: String,
}

#[derive(Debug)]
enum ApiError {
    /// The request never completed.
    Transport(String),
    Status {
        status: u16,
        error: Option<String>,
        message: Option<String>,
        retry_after: Option<u64>,
    },
}

impl ApiError {
    /// `bad_config`: any client error means the user's setup is wrong (an
    /// unknown handle, a bad password) rather than a bug in the request.
    fn into_failure(self, what: &str, bad_config: bool) -> Failure {
        match self {
            ApiError::Transport(m) => Failure::retry(format!("{what}: {m}")),
            ApiError::Status {
                status,
                error,
                message,
                retry_after,
            } => {
                let detail = format!(
                    "{what}: HTTP {status} {} {}",
                    error.as_deref().unwrap_or(""),
                    message.as_deref().unwrap_or("")
                );
                let detail = detail.trim().to_string();
                match status {
                    429 => Failure::RetryLater {
                        after_secs: retry_after,
                        message: detail,
                    },
                    500..=599 => Failure::retry(detail),
                    401 | 403 => Failure::NotAuthorized(detail),
                    400..=499 if bad_config => Failure::NotAuthorized(detail),
                    _ => Failure::Unrecoverable(detail),
                }
            }
        }
    }

    /// An expired or revoked access token, as opposed to a real failure.
    /// PDSes answer 400 `ExpiredToken` for an expired access token.
    fn is_token_problem(&self) -> bool {
        match self {
            ApiError::Status { status, error, .. } => {
                *status == 401
                    || matches!(error.as_deref(), Some("ExpiredToken" | "InvalidToken"))
            }
            ApiError::Transport(_) => false,
        }
    }

    /// After a PDS migration, the old PDS returns `AccountDeactivated` (401).
    /// Refreshing against the old PDS can keep returning a token bound to the
    /// deactivated repo, so force a fresh login + DID/PDS re-resolution.
    fn is_account_deactivated(&self) -> bool {
        matches!(
            self,
            ApiError::Status { error, .. } if error.as_deref() == Some("AccountDeactivated")
        )
    }
}

pub struct Client<'a, H: Host> {
    host: &'a H,
}

impl<'a, H: Host> Client<'a, H> {
    pub fn new(host: &'a H) -> Self {
        Self { host }
    }

    /// Write (create or overwrite) a play record. Idempotent for a given rkey.
    pub fn put_play(
        &self,
        user: &UserConfig,
        rkey: &str,
        record: &Value,
    ) -> Result<(), Failure> {
        let key = session_key(&user.username);

        let session = match self.load_session(&key, user) {
            Some(s) => s,
            None => self.login(user, &key)?,
        };

        match self.put_record(&session, rkey, record) {
            Ok(()) => Ok(()),
            Err(e) if e.is_account_deactivated() => {
                let session = self.login(user, &key)?;
                self.put_record(&session, rkey, record)
                    .map_err(|e| e.into_failure("putRecord", false))
            }
            Err(e) if e.is_token_problem() => {
                // Refresh tokens rotate, so a concurrent scrobble may have
                // already used ours; falling back to a fresh login covers that.
                let session = match self.refresh(&session, &key) {
                    Ok(s) => s,
                    Err(_) => self.login(user, &key)?,
                };
                self.put_record(&session, rkey, record)
                    .map_err(|e| e.into_failure("putRecord", false))
            }
            Err(e) => Err(e.into_failure("putRecord", false)),
        }
    }

    // ---- sessions ---------------------------------------------------------

    fn load_session(&self, key: &str, user: &UserConfig) -> Option<Session> {
        let s: Session = serde_json::from_slice(&self.host.kv_get(key)?).ok()?;
        let pw_matches = s.password_hash == Some(password_hash(&user.app_password));
        (s.identifier == user.identifier && s.pds_override == user.pds && pw_matches).then_some(s)
    }

    fn save_session(&self, key: &str, session: &Session) {
        if let Ok(bytes) = serde_json::to_vec(session) {
            self.host.kv_set(key, bytes);
        }
    }

    fn login(&self, user: &UserConfig, key: &str) -> Result<Session, Failure> {
        let pds = self.resolve_pds(user)?;
        let resp = self
            .call(HttpRequest {
                method: "POST",
                url: format!("{pds}/xrpc/com.atproto.server.createSession"),
                headers: vec![json_header()],
                body: serde_json::to_vec(&json!({
                    "identifier": user.identifier,
                    "password": user.app_password,
                }))
                .expect("json"),
            })
            .map_err(|e| e.into_failure("createSession", true))?;

        let s: SessionResponse = parse(&resp, "createSession")?;
        let session = Session {
            identifier: user.identifier.clone(),
            pds_override: user.pds.clone(),
            password_hash: Some(password_hash(&user.app_password)),
            pds,
            did: s.did,
            access_jwt: s.access_jwt,
            refresh_jwt: s.refresh_jwt,
        };
        self.save_session(key, &session);
        Ok(session)
    }

    fn refresh(&self, old: &Session, key: &str) -> Result<Session, ApiError> {
        let resp = self.call(HttpRequest {
            method: "POST",
            url: format!("{}/xrpc/com.atproto.server.refreshSession", old.pds),
            headers: vec![bearer(&old.refresh_jwt)],
            body: Vec::new(),
        })?;
        let s: SessionResponse = serde_json::from_slice(&resp.body)
            .map_err(|e| ApiError::Transport(format!("bad refreshSession response: {e}")))?;
        let session = Session {
            did: s.did,
            access_jwt: s.access_jwt,
            refresh_jwt: s.refresh_jwt,
            ..old.clone()
        };
        self.save_session(key, &session);
        Ok(session)
    }

    // ---- writing ----------------------------------------------------------

    fn put_record(&self, s: &Session, rkey: &str, record: &Value) -> Result<(), ApiError> {
        self.call(HttpRequest {
            method: "POST",
            url: format!("{}/xrpc/com.atproto.repo.putRecord", s.pds),
            headers: vec![json_header(), bearer(&s.access_jwt)],
            body: serde_json::to_vec(&json!({
                "repo": s.did,
                "collection": play::COLLECTION,
                "rkey": rkey,
                "record": record,
                // The PDS has no copy of teal's lexicon to validate against.
                "validate": false,
            }))
            .expect("json"),
        })
        .map(|_| ())
    }

    // ---- identity ---------------------------------------------------------

    fn resolve_pds(&self, user: &UserConfig) -> Result<String, Failure> {
        if let Some(pds) = &user.pds {
            return normalize_base_url(pds).ok_or_else(|| {
                Failure::NotAuthorized(format!("`pds` must be an http(s) URL, got {pds:?}"))
            });
        }

        let did = if user.identifier.starts_with("did:") {
            user.identifier.clone()
        } else {
            self.resolve_handle(&user.identifier)?
        };

        let doc_url = did_document_url(&did)?;
        let resp = self
            .call(HttpRequest {
                method: "GET",
                url: doc_url,
                headers: vec![],
                body: Vec::new(),
            })
            .map_err(|e| e.into_failure("resolving DID document", true))?;
        let doc: Value = parse(&resp, "DID document")?;

        pds_from_did_doc(&doc).ok_or_else(|| {
            Failure::NotAuthorized(format!("{did} has no #atproto_pds service in its DID document"))
        })
    }

    fn resolve_handle(&self, handle: &str) -> Result<String, Failure> {
        if handle.is_empty()
            || !handle
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        {
            return Err(Failure::NotAuthorized(format!("invalid handle {handle:?}")));
        }
        let resp = self
            .call(HttpRequest {
                method: "GET",
                url: format!("{HANDLE_RESOLVER}/xrpc/com.atproto.identity.resolveHandle?handle={handle}"),
                headers: vec![],
                body: Vec::new(),
            })
            .map_err(|e| e.into_failure("resolving handle", true))?;

        #[derive(Deserialize)]
        struct R {
            did: String,
        }
        Ok(parse::<R>(&resp, "resolveHandle")?.did)
    }

    // ---- transport --------------------------------------------------------

    /// Send a request, turning non-2xx answers into [`ApiError::Status`].
    fn call(&self, req: HttpRequest) -> Result<HttpResponse, ApiError> {
        let resp = self.host.http(req).map_err(ApiError::Transport)?;
        if (200..300).contains(&resp.status) {
            return Ok(resp);
        }
        #[derive(Deserialize, Default)]
        struct Body {
            error: Option<String>,
            message: Option<String>,
        }
        let body: Body = serde_json::from_slice(&resp.body).unwrap_or_default();
        Err(ApiError::Status {
            status: resp.status,
            error: body.error,
            message: body.message,
            retry_after: resp
                .header("retry-after")
                .and_then(|v| v.trim().parse::<u64>().ok())
                .map(|s| s.max(1)),
        })
    }
}

// ---- helpers --------------------------------------------------------------

fn session_key(username: &str) -> String {
    format!("session:{}", username.trim().to_ascii_lowercase())
}

fn json_header() -> (String, String) {
    ("Content-Type".into(), "application/json".into())
}

fn bearer(token: &str) -> (String, String) {
    ("Authorization".into(), format!("Bearer {token}"))
}

fn parse<T: serde::de::DeserializeOwned>(resp: &HttpResponse, what: &str) -> Result<T, Failure> {
    serde_json::from_slice(&resp.body)
        .map_err(|e| Failure::retry(format!("{what}: unexpected response: {e}")))
}

/// `https://host` with no trailing slash, or `None` if it isn't http(s).
fn normalize_base_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))?;
    (!rest.is_empty()).then(|| trimmed.to_string())
}

/// Where to fetch a DID document for `did:plc` and `did:web`.
fn did_document_url(did: &str) -> Result<String, Failure> {
    if let Some(id) = did.strip_prefix("did:plc:") {
        if !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Ok(format!("{PLC_DIRECTORY}/{did}"));
        }
    } else if let Some(rest) = did.strip_prefix("did:web:") {
        let mut parts = rest.split(':').map(|p| p.replace("%3A", ":").replace("%3a", ":"));
        let host = parts.next().unwrap_or_default();
        let path: Vec<String> = parts.collect();
        if !host.is_empty() && !host.contains('/') {
            return Ok(if path.is_empty() {
                format!("https://{host}/.well-known/did.json")
            } else {
                format!("https://{host}/{}/did.json", path.join("/"))
            });
        }
    }
    Err(Failure::NotAuthorized(format!("unsupported or malformed DID {did:?}")))
}

fn pds_from_did_doc(doc: &Value) -> Option<String> {
    doc.get("service")?
        .as_array()?
        .iter()
        .find(|s| {
            s.get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| id.ends_with("#atproto_pds"))
        })?
        .get("serviceEndpoint")?
        .as_str()
        .and_then(normalize_base_url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::{HashMap, VecDeque};

    /// A scripted fake: each request is matched against the next queued
    /// response, and recorded for assertions.
    #[derive(Default)]
    struct Fake {
        script: RefCell<VecDeque<Result<(u16, String), String>>>,
        requests: RefCell<Vec<(String, String, Vec<(String, String)>, String)>>,
        kv: RefCell<HashMap<String, Vec<u8>>>,
    }

    impl Fake {
        fn reply(&self, status: u16, body: &str) -> &Self {
            self.script.borrow_mut().push_back(Ok((status, body.into())));
            self
        }
        fn transport_error(&self, msg: &str) -> &Self {
            self.script.borrow_mut().push_back(Err(msg.into()));
            self
        }
        fn urls(&self) -> Vec<String> {
            self.requests.borrow().iter().map(|r| format!("{} {}", r.0, r.1)).collect()
        }
    }

    impl Host for Fake {
        fn http(&self, req: HttpRequest) -> Result<HttpResponse, String> {
            self.requests.borrow_mut().push((
                req.method.into(),
                req.url,
                req.headers.clone(),
                String::from_utf8_lossy(&req.body).into(),
            ));
            let next = self.script.borrow_mut().pop_front().expect("unexpected request");
            next.map(|(status, body)| HttpResponse {
                status,
                headers: vec![("Retry-After".into(), "7".into())],
                body: body.into_bytes(),
            })
        }
        fn kv_get(&self, key: &str) -> Option<Vec<u8>> {
            self.kv.borrow().get(key).cloned()
        }
        fn kv_set(&self, key: &str, value: Vec<u8>) {
            self.kv.borrow_mut().insert(key.into(), value);
        }
    }

    fn user() -> UserConfig {
        UserConfig {
            username: "alice".into(),
            identifier: "alice.example.com".into(),
            app_password: "app-pass".into(),
            pds: None,
        }
    }

    const SESSION: &str =
        r#"{"did":"did:plc:abc","handle":"alice.example.com","accessJwt":"A1","refreshJwt":"R1"}"#;
    const DID_DOC: &str = r##"{"id":"did:plc:abc","service":[
        {"id":"#atproto_pds","type":"AtprotoPersonalDataServer","serviceEndpoint":"https://pds.example.com/"}]}"##;

    fn record() -> Value {
        json!({"trackName": "Song"})
    }

    #[test]
    fn first_scrobble_resolves_logs_in_and_writes() {
        let f = Fake::default();
        f.reply(200, r#"{"did":"did:plc:abc"}"#)
            .reply(200, DID_DOC)
            .reply(200, SESSION)
            .reply(200, "{}");

        Client::new(&f).put_play(&user(), "3kxxxxxxxxxxx", &record()).unwrap();

        assert_eq!(
            f.urls(),
            [
                "GET https://public.api.bsky.app/xrpc/com.atproto.identity.resolveHandle?handle=alice.example.com",
                "GET https://plc.directory/did:plc:abc",
                "POST https://pds.example.com/xrpc/com.atproto.server.createSession",
                "POST https://pds.example.com/xrpc/com.atproto.repo.putRecord",
            ]
        );
        let reqs = f.requests.borrow();
        let login: Value = serde_json::from_str(&reqs[2].3).unwrap();
        assert_eq!(login, json!({"identifier": "alice.example.com", "password": "app-pass"}));

        let put: Value = serde_json::from_str(&reqs[3].3).unwrap();
        assert_eq!(put["repo"], "did:plc:abc");
        assert_eq!(put["collection"], "fm.teal.feed.play");
        assert_eq!(put["rkey"], "3kxxxxxxxxxxx");
        assert_eq!(put["validate"], false);
        assert!(reqs[3].2.contains(&("Authorization".into(), "Bearer A1".into())));
    }

    #[test]
    fn second_scrobble_reuses_cached_session() {
        let f = Fake::default();
        f.reply(200, r#"{"did":"did:plc:abc"}"#).reply(200, DID_DOC).reply(200, SESSION).reply(200, "{}");
        let c = Client::new(&f);
        c.put_play(&user(), "k1", &record()).unwrap();

        f.reply(200, "{}");
        c.put_play(&user(), "k2", &record()).unwrap();
        assert_eq!(f.urls().len(), 5);
        assert!(f.urls()[4].ends_with("repo.putRecord"));
    }

    #[test]
    fn changed_config_invalidates_cached_session() {
        let f = Fake::default();
        f.reply(200, r#"{"did":"did:plc:abc"}"#).reply(200, DID_DOC).reply(200, SESSION).reply(200, "{}");
        Client::new(&f).put_play(&user(), "k1", &record()).unwrap();

        let mut moved = user();
        moved.pds = Some("https://other.example.org/".into());
        f.reply(200, SESSION).reply(200, "{}");
        Client::new(&f).put_play(&moved, "k2", &record()).unwrap();
        // pds override skips discovery: createSession then putRecord, against the new host.
        assert_eq!(
            &f.urls()[4..],
            [
                "POST https://other.example.org/xrpc/com.atproto.server.createSession",
                "POST https://other.example.org/xrpc/com.atproto.repo.putRecord",
            ]
        );
    }

    #[test]
    fn expired_access_token_is_refreshed_and_retried() {
        let f = Fake::default();
        f.reply(200, r#"{"did":"did:plc:abc"}"#).reply(200, DID_DOC).reply(200, SESSION).reply(200, "{}");
        let c = Client::new(&f);
        c.put_play(&user(), "k1", &record()).unwrap();

        f.reply(400, r#"{"error":"ExpiredToken","message":"Token has expired"}"#)
            .reply(200, r#"{"did":"did:plc:abc","accessJwt":"A2","refreshJwt":"R2"}"#)
            .reply(200, "{}");
        c.put_play(&user(), "k2", &record()).unwrap();

        let reqs = f.requests.borrow();
        assert!(reqs[5].1.ends_with("refreshSession"));
        assert!(reqs[5].2.contains(&("Authorization".into(), "Bearer R1".into())));
        assert!(reqs[6].2.contains(&("Authorization".into(), "Bearer A2".into())));
        // The rotated tokens were persisted.
        let saved: Session = serde_json::from_slice(&f.kv.borrow()["session:alice"]).unwrap();
        assert_eq!((saved.access_jwt.as_str(), saved.refresh_jwt.as_str()), ("A2", "R2"));
    }

    #[test]
    fn failed_refresh_falls_back_to_login() {
        let f = Fake::default();
        f.reply(200, r#"{"did":"did:plc:abc"}"#).reply(200, DID_DOC).reply(200, SESSION).reply(200, "{}");
        let c = Client::new(&f);
        c.put_play(&user(), "k1", &record()).unwrap();

        f.reply(401, r#"{"error":"InvalidToken"}"#)
            .reply(400, r#"{"error":"ExpiredToken"}"#) // refresh token also dead
            // A fresh login rediscovers the PDS too, in case the account moved.
            .reply(200, r#"{"did":"did:plc:abc"}"#)
            .reply(200, DID_DOC)
            .reply(200, SESSION)
            .reply(200, "{}");
        c.put_play(&user(), "k2", &record()).unwrap();
        let urls = f.urls();
        assert!(urls[5].ends_with("refreshSession"));
        assert!(urls[6].contains("resolveHandle"));
        assert!(urls[8].ends_with("createSession"));
        assert!(urls[9].ends_with("putRecord"));
    }

    #[test]
    fn account_deactivated_skips_refresh_and_rediscovers_pds() {
        let f = Fake::default();
        f.reply(200, r#"{"did":"did:plc:abc"}"#)
            .reply(200, DID_DOC)
            .reply(200, SESSION)
            .reply(200, "{}");
        let c = Client::new(&f);
        c.put_play(&user(), "k1", &record()).unwrap();

        let moved_doc = r##"{"id":"did:plc:abc","service":[
        {"id":"#atproto_pds","type":"AtprotoPersonalDataServer","serviceEndpoint":"https://new-pds.example.com/"}]}"##;
        f.reply(401, r#"{"error":"AccountDeactivated","message":"Account is deactivated"}"#)
            .reply(200, r#"{"did":"did:plc:abc"}"#)
            .reply(200, moved_doc)
            .reply(200, r#"{"did":"did:plc:abc","accessJwt":"A2","refreshJwt":"R2"}"#)
            .reply(200, "{}");
        c.put_play(&user(), "k2", &record()).unwrap();

        assert_eq!(
            &f.urls()[4..],
            [
                "POST https://pds.example.com/xrpc/com.atproto.repo.putRecord",
                "GET https://public.api.bsky.app/xrpc/com.atproto.identity.resolveHandle?handle=alice.example.com",
                "GET https://plc.directory/did:plc:abc",
                "POST https://new-pds.example.com/xrpc/com.atproto.server.createSession",
                "POST https://new-pds.example.com/xrpc/com.atproto.repo.putRecord",
            ]
        );
        let saved: Session = serde_json::from_slice(&f.kv.borrow()["session:alice"]).unwrap();
        assert_eq!(saved.pds, "https://new-pds.example.com");
    }

    #[test]
    fn changed_password_invalidates_cached_session() {
        let f = Fake::default();
        f.reply(200, r#"{"did":"did:plc:abc"}"#)
            .reply(200, DID_DOC)
            .reply(200, SESSION)
            .reply(200, "{}");
        Client::new(&f).put_play(&user(), "k1", &record()).unwrap();

        let mut rotated = user();
        rotated.app_password = "new-app-pass".into();
        f.reply(200, r#"{"did":"did:plc:abc"}"#)
            .reply(200, DID_DOC)
            .reply(200, SESSION)
            .reply(200, "{}");
        Client::new(&f).put_play(&rotated, "k2", &record()).unwrap();

        assert!(f.urls()[4].contains("resolveHandle"));
        assert!(f.urls()[6].ends_with("createSession"));
    }

    #[test]
    fn legacy_cached_session_without_password_hash_is_invalidated() {
        let f = Fake::default();
        let legacy = json!({
            "identifier": "alice.example.com",
            "pds_override": null,
            "pds": "https://old-pds.example.com",
            "did": "did:plc:abc",
            "access_jwt": "OLD_A",
            "refresh_jwt": "OLD_R",
        });
        f.kv.borrow_mut().insert("session:alice".into(), serde_json::to_vec(&legacy).unwrap());

        f.reply(200, r#"{"did":"did:plc:abc"}"#)
            .reply(200, DID_DOC)
            .reply(200, SESSION)
            .reply(200, "{}");
        Client::new(&f).put_play(&user(), "k1", &record()).unwrap();

        assert!(f.urls()[0].contains("resolveHandle"));
        assert_eq!(f.urls()[2], "POST https://pds.example.com/xrpc/com.atproto.server.createSession");
    }

    #[test]
    fn wrong_password_is_not_authorized() {
        let f = Fake::default();
        f.reply(200, r#"{"did":"did:plc:abc"}"#).reply(200, DID_DOC)
            .reply(401, r#"{"error":"AuthenticationRequired","message":"Invalid identifier or password"}"#);
        let err = Client::new(&f).put_play(&user(), "k", &record()).unwrap_err();
        assert!(matches!(err, Failure::NotAuthorized(_)), "{err}");
        assert!(f.kv.borrow().is_empty());
    }

    #[test]
    fn unknown_handle_is_not_authorized() {
        let f = Fake::default();
        f.reply(400, r#"{"error":"InvalidRequest","message":"Unable to resolve handle"}"#);
        let err = Client::new(&f).put_play(&user(), "k", &record()).unwrap_err();
        assert!(matches!(err, Failure::NotAuthorized(_)), "{err}");
    }

    #[test]
    fn rate_limit_honours_retry_after() {
        let f = Fake::default();
        f.reply(200, r#"{"did":"did:plc:abc"}"#).reply(200, DID_DOC).reply(200, SESSION)
            .reply(429, r#"{"error":"RateLimitExceeded"}"#);
        let err = Client::new(&f).put_play(&user(), "k", &record()).unwrap_err();
        assert_eq!(
            err,
            Failure::RetryLater {
                after_secs: Some(7),
                message: "putRecord: HTTP 429 RateLimitExceeded".into()
            }
        );
    }

    #[test]
    fn network_and_server_errors_are_retryable() {
        let f = Fake::default();
        f.transport_error("connection refused");
        let err = Client::new(&f).put_play(&user(), "k", &record()).unwrap_err();
        assert!(matches!(err, Failure::RetryLater { after_secs: None, .. }), "{err}");

        let f = Fake::default();
        f.reply(200, r#"{"did":"did:plc:abc"}"#).reply(200, DID_DOC).reply(200, SESSION).reply(502, "bad gateway");
        let err = Client::new(&f).put_play(&user(), "k", &record()).unwrap_err();
        assert!(matches!(err, Failure::RetryLater { .. }), "{err}");
    }

    #[test]
    fn other_client_errors_on_write_are_unrecoverable() {
        let f = Fake::default();
        f.reply(200, r#"{"did":"did:plc:abc"}"#).reply(200, DID_DOC).reply(200, SESSION)
            .reply(400, r#"{"error":"InvalidRequest","message":"bad record"}"#);
        let err = Client::new(&f).put_play(&user(), "k", &record()).unwrap_err();
        assert!(matches!(err, Failure::Unrecoverable(_)), "{err}");
    }

    #[test]
    fn did_identifier_skips_handle_resolution() {
        let mut u = user();
        u.identifier = "did:plc:abc".into();
        let f = Fake::default();
        f.reply(200, DID_DOC).reply(200, SESSION).reply(200, "{}");
        Client::new(&f).put_play(&u, "k", &record()).unwrap();
        assert!(f.urls()[0].starts_with("GET https://plc.directory/"));
    }

    #[test]
    fn configured_pds_skips_all_discovery() {
        let mut u = user();
        u.pds = Some("http://localhost:2583/".into());
        let f = Fake::default();
        f.reply(200, SESSION).reply(200, "{}");
        Client::new(&f).put_play(&u, "k", &record()).unwrap();
        assert_eq!(f.urls()[0], "POST http://localhost:2583/xrpc/com.atproto.server.createSession");
    }

    #[test]
    fn did_document_urls() {
        assert_eq!(did_document_url("did:plc:abc123").unwrap(), "https://plc.directory/did:plc:abc123");
        assert_eq!(did_document_url("did:web:example.com").unwrap(), "https://example.com/.well-known/did.json");
        assert_eq!(did_document_url("did:web:example.com:u:alice").unwrap(), "https://example.com/u/alice/did.json");
        assert_eq!(did_document_url("did:web:localhost%3A3000").unwrap(), "https://localhost:3000/.well-known/did.json");
        assert!(did_document_url("did:key:z6Mk").is_err());
        assert!(did_document_url("did:plc:a/../b").is_err());
    }

    #[test]
    fn handle_must_be_plain() {
        let f = Fake::default();
        let mut u = user();
        u.identifier = "evil.com/../x?y=z".into();
        let err = Client::new(&f).put_play(&u, "k", &record()).unwrap_err();
        assert!(matches!(err, Failure::NotAuthorized(_)));
        assert!(f.requests.borrow().is_empty());
    }
}
