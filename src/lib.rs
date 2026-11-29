//! Navidrome plugin that records scrobbles to teal.fm.
//!
//! teal.fm stores plays as `fm.teal.feed.play` records in the listener's own
//! AT Protocol repository, so "scrobbling" here means writing a record to the
//! user's PDS.
//!
//! Everything except `plugin` is host-independent and unit-tested natively
//! with `cargo test`; `plugin` is the thin WASM entry point.

mod atproto;
mod config;
mod error;
mod host;
mod play;
mod scrobble;
mod tid;
mod time;

#[cfg(target_arch = "wasm32")]
mod plugin;
