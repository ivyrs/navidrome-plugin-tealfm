//! Turning a Navidrome track into an `fm.teal.feed.play` record.
//!
//! Field semantics follow the lexicon at
//! <https://tangled.org/teal.fm/teal/blob/main/lexicons/fm.teal/feed/play.json>.

use crate::error::Failure;
use crate::{tid, time};
use nd_pdk::scrobbler::TrackInfo;
use serde_json::{json, Map, Value};

/// The stable collection. `fm.teal.alpha.feed.play` is the legacy name that
/// teal's ingest still reads but new clients no longer write.
pub const COLLECTION: &str = "fm.teal.feed.play";

const CLIENT_AGENT: &str = concat!("navidrome-teal/", env!("CARGO_PKG_VERSION"));

/// Lexicon `maxLength` on names, which atproto counts in bytes.
const MAX_NAME_BYTES: usize = 256;

pub struct Play {
    pub rkey: String,
    pub record: Value,
}

/// `timestamp` is when playback began, in Unix seconds.
pub fn build(track: &TrackInfo, timestamp: i64) -> Result<Play, Failure> {
    let title = clip(track.title.trim());
    if title.is_empty() {
        return Err(Failure::Unrecoverable("track has no title".into()));
    }

    let mut rec = Map::new();
    rec.insert("$type".into(), COLLECTION.into());
    rec.insert("trackName".into(), title.into());

    let artists = artists(track);
    if !artists.is_empty() {
        rec.insert("artists".into(), Value::Array(artists));
    }

    let album = clip(track.album.trim());
    if !album.is_empty() {
        rec.insert("releaseName".into(), album.into());
    }
    if track.duration >= 1.0 {
        rec.insert("duration".into(), (track.duration.round() as i64).into());
    }
    for (key, mbid) in [
        ("recordingMbId", &track.mbz_recording_id),
        ("releaseMbId", &track.mbz_album_id),
        ("trackMbId", &track.mbz_release_track_id),
    ] {
        if let Some(uri) = mbid_uri(mbid) {
            rec.insert(key.into(), uri.into());
        }
    }

    rec.insert("submissionClientAgent".into(), CLIENT_AGENT.into());
    rec.insert("playedTime".into(), time::rfc3339_utc(timestamp).into());

    // Key on the play, not the clock: a retry rewrites the same record.
    let micros = timestamp.max(0) as u64 * 1_000_000;
    let rkey = tid::encode(micros, tid::clock_id(&track.id));

    Ok(Play {
        rkey,
        record: Value::Object(rec),
    })
}

fn artists(track: &TrackInfo) -> Vec<Value> {
    let mut out: Vec<Value> = track
        .artists
        .iter()
        .filter(|a| !a.name.trim().is_empty())
        .map(|a| {
            let mut o = Map::new();
            o.insert("artistName".into(), clip(a.name.trim()).into());
            if let Some(uri) = mbid_uri(&a.mbid) {
                o.insert("artistMbId".into(), uri.into());
            }
            Value::Object(o)
        })
        .collect();

    // Untagged files may have no participant list but still have a display name.
    if out.is_empty() && !track.artist.trim().is_empty() {
        out.push(json!({ "artistName": clip(track.artist.trim()) }));
    }
    out
}

/// `mbid:<uuid>` as the lexicon asks, or `None` if the tag isn't a UUID.
/// Navidrome passes through whatever is in the file's tags.
fn mbid_uri(raw: &str) -> Option<String> {
    let id = raw.trim().to_ascii_lowercase();
    let id = id.strip_prefix("mbid:").unwrap_or(&id);
    let ok = id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        });
    ok.then(|| format!("mbid:{id}"))
}

/// Truncate to the lexicon's byte limit on a char boundary.
fn clip(s: &str) -> String {
    if s.len() <= MAX_NAME_BYTES {
        return s.to_string();
    }
    let mut end = MAX_NAME_BYTES;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use nd_pdk::types::ArtistRef;

    const REC: &str = "5e1f3b6c-9d52-4f0a-8a53-0c8b9f0a1d11";
    const ALB: &str = "11111111-2222-3333-4444-555555555555";
    const ART: &str = "AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEEEEEE";

    fn track() -> TrackInfo {
        TrackInfo {
            id: "nd-1".into(),
            title: "Song".into(),
            album: "Album".into(),
            artist: "A • B".into(),
            artists: vec![
                ArtistRef {
                    name: "A".into(),
                    mbid: ART.into(),
                    ..Default::default()
                },
                ArtistRef {
                    name: "B".into(),
                    ..Default::default()
                },
            ],
            duration: 180.4,
            mbz_recording_id: REC.into(),
            mbz_album_id: ALB.into(),
            ..Default::default()
        }
    }

    #[test]
    fn full_record() {
        let p = build(&track(), 1_703_270_400).unwrap();
        assert_eq!(
            p.record,
            json!({
                "$type": "fm.teal.feed.play",
                "trackName": "Song",
                "artists": [
                    {"artistName": "A", "artistMbId": format!("mbid:{}", ART.to_lowercase())},
                    {"artistName": "B"}
                ],
                "releaseName": "Album",
                "duration": 180,
                "recordingMbId": format!("mbid:{REC}"),
                "releaseMbId": format!("mbid:{ALB}"),
                "submissionClientAgent": CLIENT_AGENT,
                "playedTime": "2023-12-22T18:40:00Z",
            })
        );
    }

    #[test]
    fn rkey_is_deterministic_per_play_and_differs_per_track() {
        let a = build(&track(), 1_703_270_400).unwrap().rkey;
        assert_eq!(a, build(&track(), 1_703_270_400).unwrap().rkey);
        let mut other = track();
        other.id = "nd-2".into();
        assert_ne!(a, build(&other, 1_703_270_400).unwrap().rkey);
        assert_ne!(a, build(&track(), 1_703_270_401).unwrap().rkey);
    }

    #[test]
    fn falls_back_to_display_artist_and_drops_junk() {
        let mut t = track();
        t.artists.clear();
        t.mbz_recording_id = "not-a-uuid".into();
        t.album.clear();
        t.duration = 0.0;
        let r = build(&t, 10).unwrap().record;
        assert_eq!(r["artists"], json!([{"artistName": "A • B"}]));
        for k in ["recordingMbId", "releaseName", "duration"] {
            assert!(r.get(k).is_none(), "{k} should be omitted");
        }
    }

    #[test]
    fn empty_title_is_unrecoverable() {
        let mut t = track();
        t.title = "  ".into();
        assert!(matches!(build(&t, 10), Err(Failure::Unrecoverable(_))));
    }

    #[test]
    fn clips_on_char_boundary() {
        let mut t = track();
        t.title = "é".repeat(200); // 400 bytes
        let name = build(&t, 10).unwrap().record["trackName"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(name.len(), 256);
        assert_eq!(name.chars().count(), 128);
    }

    #[test]
    fn accepts_already_prefixed_mbid() {
        assert_eq!(mbid_uri(&format!("mbid:{REC}")), Some(format!("mbid:{REC}")));
        assert_eq!(mbid_uri(""), None);
    }
}
