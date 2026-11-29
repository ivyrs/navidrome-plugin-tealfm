//! WASM entry point: wires the Navidrome host services into [`crate::scrobble`].

use crate::error::Failure;
use crate::host::{Host, HttpRequest, HttpResponse};
use crate::scrobble;
use extism_pdk::{config, error, info, warn};
use nd_pdk::host::{http, kvstore};
use nd_pdk::scrobbler::{
    Error, IsAuthorizedRequest, NowPlayingRequest, PlaybackReportRequest, ScrobbleRequest,
    Scrobbler,
};

nd_pdk::register_scrobbler!(TealPlugin);

#[derive(Default)]
struct TealPlugin;

fn users_config() -> String {
    config::get("users").ok().flatten().unwrap_or_default()
}

impl Scrobbler for TealPlugin {
    fn is_authorized(&self, req: IsAuthorizedRequest) -> Result<bool, Error> {
        Ok(scrobble::is_authorized(&users_config(), &req.username))
    }

    // teal.fm has no "now playing" record, so only completed plays are sent.
    fn now_playing(&self, _: NowPlayingRequest) -> Result<(), Error> {
        Ok(())
    }

    fn playback_report(&self, _: PlaybackReportRequest) -> Result<(), Error> {
        Ok(())
    }

    fn scrobble(&self, req: ScrobbleRequest) -> Result<(), Error> {
        match scrobble::scrobble(&NavidromeHost, &users_config(), &req) {
            Ok(()) => {
                info!("scrobbled {:?} for {}", req.track.title, req.username);
                Ok(())
            }
            Err(failure) => {
                match &failure {
                    Failure::RetryLater { .. } => warn!("{failure}"),
                    _ => error!("{failure}"),
                }
                // Navidrome reads the outcome from the `scrobbler(...)` token.
                Err(Error::new(failure.to_string()))
            }
        }
    }
}

struct NavidromeHost;

impl Host for NavidromeHost {
    fn http(&self, req: HttpRequest) -> Result<HttpResponse, String> {
        let resp = http::send(http::HTTPRequest {
            method: req.method.into(),
            url: req.url,
            headers: req.headers.into_iter().collect(),
            body: req.body,
            ..Default::default()
        })
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "empty response from host".to_string())?;

        Ok(HttpResponse {
            status: u16::try_from(resp.status_code).unwrap_or(0),
            headers: resp.headers.into_iter().collect(),
            body: resp.body,
        })
    }

    fn kv_get(&self, key: &str) -> Option<Vec<u8>> {
        kvstore::get(key).ok().flatten()
    }

    fn kv_set(&self, key: &str, value: Vec<u8>) {
        if let Err(e) = kvstore::set(key, value) {
            warn!("could not cache session: {e}");
        }
    }
}
