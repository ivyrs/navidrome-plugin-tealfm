//! The slice of the Navidrome host that the plugin needs, as a trait.
//!
//! Keeping this behind a trait lets the AT Protocol client be unit-tested
//! natively with a fake, while the real WASM implementation lives in
//! `plugin.rs`.

pub struct HttpRequest {
    pub method: &'static str,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    /// Case-insensitive header lookup.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

pub trait Host {
    /// Perform an HTTP request. `Err` means the request never completed
    /// (DNS, connect, timeout, host permission); any HTTP status is `Ok`.
    fn http(&self, req: HttpRequest) -> Result<HttpResponse, String>;

    fn kv_get(&self, key: &str) -> Option<Vec<u8>>;
    /// Best effort: the cache is an optimisation, so failures are ignored.
    fn kv_set(&self, key: &str, value: Vec<u8>);
}
