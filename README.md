<img src="assets/icon.svg" width="64" height="64" alt="">

# navidrome-teal

Created in [T3 Code](https://t3.codes).

A [Navidrome](https://www.navidrome.org) plugin that scrobbles your plays to
[teal.fm](https://teal.fm).

teal.fm keeps your listening history in **your own** AT Protocol repository as
`fm.teal.feed.play` records. This plugin logs in to your PDS with an app
password and writes one such record each time Navidrome registers a scrobble.

Each record carries the title, artists, album, duration, play time, and
MusicBrainz IDs (when your files are tagged with them).

## Install

Requires a Navidrome with the plugin system (the `[Plugins]` config section).

1. Build the package (see below) or download `teal-scrobbler.ndp`.
2. Enable plugins in `navidrome.toml` and drop the file in the plugins folder:
   ```toml
   [Plugins]
   Enabled = true
   Folder = "/path/to/plugins"   # default: <DataFolder>/plugins
   ```
3. In Navidrome, open **Plugins → teal.fm Scrobbler**.
   - Under **Accounts**, add one entry per Navidrome user: their Navidrome
     username, their AT Protocol handle (or DID), and an
     [app password](https://bsky.app/settings/app-passwords).
   - Assign the plugin to the users it should scrobble for (or enable
     "Allow all users"). Only configured users are sent to teal.fm.
4. Enable the plugin.

Use an **app password**, never your main password. The plugin stores it in
Navidrome's plugin config, so treat the Navidrome database accordingly.

### Self-hosted PDS

The PDS is discovered automatically from your handle or DID (handles are
resolved via `public.api.bsky.app`, DID documents via `plc.directory` or
`did:web`). To skip discovery entirely, for example on a private network, set
the entry's **PDS URL**, e.g. `https://pds.example.com`.

## Behaviour

- Only completed scrobbles are sent. teal.fm has no "now playing" record, so
  now-playing and playback-state events are ignored.
- Records are written with `putRecord` under a key derived from the play time
  and track, so a retried scrobble overwrites itself instead of duplicating.
- The login session is cached in the plugin's key-value store and refreshed
  when it expires, so the plugin does not log in for every scrobble.
- Failures are reported to Navidrome as `not_authorized` (bad
  credentials/handle), `retry_later` (network, 5xx, rate limits; `Retry-After`
  is honoured), or `unrecoverable`. Check Navidrome's log for details.
- Records go to `fm.teal.feed.play`, the current collection. The older
  `fm.teal.alpha.feed.play` is still read by teal but no longer written.

## Build

```sh
rustup target add wasm32-wasip1
make package          # -> dist/teal-scrobbler.ndp
make test             # unit tests run natively, no Navidrome needed
```

`make package` needs `zip`. The Navidrome plugin SDK (`nd-pdk`) is pulled from
Git at the revision pinned in `Cargo.toml`.

## Layout

| File | Purpose |
|------|---------|
| `src/plugin.rs` | WASM entry point; the only code that touches Navidrome |
| `src/scrobble.rs` | Authorization check and the scrobble flow |
| `src/atproto.rs` | PDS discovery, login, token refresh, `putRecord` |
| `src/play.rs` | Track → `fm.teal.feed.play` record |
| `src/tid.rs`, `src/time.rs` | Record keys and timestamps |

## License

Built against the GPL-3.0 Navidrome plugin SDK, so this plugin is
`GPL-3.0-only`.
