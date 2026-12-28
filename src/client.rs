use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use base64::Engine as _;
use bytes::{Bytes, BytesMut};
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use reqwest::header::{self, HeaderMap, HeaderName, HeaderValue};
use reqwest::{Method, StatusCode, Url};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::error::{Error, Result};

/// The JWT cookie Frigate sets on login unless `auth.cookie_name` says otherwise.
pub const DEFAULT_COOKIE_NAME: &str = "frigate_token";

const DEFAULT_USER_AGENT: &str = concat!("frigate-client-rs/", env!("CARGO_PKG_VERSION"));
const ERROR_BODY_LIMIT: usize = 64 << 10;
/// Default cap on bodies the client reads into memory: JSON answers, snapshots, thumbnails, the
/// latest frame and the version.
pub const DEFAULT_MAX_RESPONSE_SIZE: usize = 64 << 20;

/// Characters escaped in a path given to [`Client::url`]. `/` and `%` are kept so callers can pass
/// paths with segments they escaped themselves.
const PATH: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'`')
    .add(b'{')
    .add(b'}')
    .add(b'\\')
    .add(b'^')
    .add(b'|');

/// Characters escaped inside one path segment, such as an event ID or a camera name.
const SEGMENT: &AsciiSet = &PATH.add(b'/').add(b'%').add(b';').add(b'[').add(b']');

/// Escapes one path segment, such as an event ID or a camera name. Empty, `.` and `..` are
/// refused, since they would change which endpoint is called.
pub(crate) fn seg(s: &str) -> Result<String> {
    if s.is_empty() || s == "." || s == ".." {
        return Err(Error::Config(format!("bad ID or name {s:?}")));
    }
    Ok(utf8_percent_encode(s, SEGMENT).to_string())
}

/// Borrows owned query pairs.
pub(crate) fn pairs<'a>(q: &'a [(&'static str, String)]) -> Vec<(&'static str, &'a str)> {
    q.iter().map(|(k, v)| (*k, v.as_str())).collect()
}

/// Query parameters as name and value pairs.
pub type Query = Vec<(&'static str, String)>;

/// How the client sends its Frigate token.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TokenTransport {
    /// `Authorization: Bearer <token>`. Frigate never refreshes a token sent this way, so it stops
    /// working when it expires (24 hours by default) and [`ClientBuilder::login`] logs in again.
    #[default]
    Bearer,
    /// Frigate's session cookie (`frigate_token`, or [`ClientBuilder::cookie_name`]). Frigate sends
    /// a fresh token back on calls made within `auth.refresh_time` of expiry, and the client keeps
    /// it, so [`Client::token`] always has the latest one to save. This also leaves `Authorization`
    /// free for a proxy in front of Frigate.
    Cookie,
}

/// Frigate's proxy auth headers, the `proxy:` section of its config.
///
/// When the config sets `proxy.auth_secret`, every authenticated request on port 8971 needs it,
/// even one with a valid token. The user and role headers are for a service that reaches Frigate
/// with Frigate's own auth turned off. Frigate trusts them as sent, so keep the secret set too.
#[derive(Clone, Default)]
#[must_use]
pub struct ProxyAuth {
    secret: Option<String>,
    user: Option<(String, String)>,
    role: Option<(String, String)>,
}

impl ProxyAuth {
    /// No headers yet.
    pub fn new() -> Self {
        ProxyAuth::default()
    }

    /// Sent as `X-Proxy-Secret`. Has to match `proxy.auth_secret`.
    pub fn secret(mut self, secret: impl Into<String>) -> Self {
        self.secret = Some(secret.into());
        self
    }

    /// The user header, named as in `proxy.header_map.user`, such as `Remote-User`.
    pub fn user(mut self, header: impl Into<String>, value: impl Into<String>) -> Self {
        self.user = Some((header.into(), value.into()));
        self
    }

    /// The role header, named as in `proxy.header_map.role`. Several roles go in one value, split
    /// by `proxy.separator`.
    pub fn role(mut self, header: impl Into<String>, value: impl Into<String>) -> Self {
        self.role = Some((header.into(), value.into()));
        self
    }
}

impl fmt::Debug for ProxyAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProxyAuth")
            .field("has_secret", &self.secret.is_some())
            .field("user_header", &self.user.as_ref().map(|(n, _)| n))
            .field("role_header", &self.role.as_ref().map(|(n, _)| n))
            .finish()
    }
}

/// A client for one Frigate instance.
///
/// Cheap to clone; clones share the connection pool and the login token. Safe to use from many
/// tasks at once.
#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

struct Inner {
    base: Url,
    http: reqwest::Client,
    user_agent: String,
    cookie_name: String,
    login: Option<(String, String)>,
    basic: Option<(String, Option<String>)>,
    basic_header: Option<HeaderValue>,
    extra: HeaderMap,
    cookie_mode: bool,
    max_body: Option<usize>,
    token: RwLock<Option<String>>,
    login_lock: tokio::sync::Mutex<()>,
    /// Bumped after every shared re-login, with its error if it failed.
    login_gen: AtomicU64,
    login_err: Mutex<Option<(Option<StatusCode>, String)>>,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("base_url", &self.inner.base.as_str())
            .field("login", &self.inner.login.as_ref().map(|(u, _)| u))
            .field("basic_auth", &self.inner.basic.as_ref().map(|(u, _)| u))
            .field("headers", &self.inner.extra.keys().collect::<Vec<_>>())
            .field("cookie_mode", &self.inner.cookie_mode)
            .field("has_token", &self.token().is_some())
            .finish_non_exhaustive()
    }
}

/// Builds a [`Client`]. Get one from [`Client::builder`].
#[must_use]
pub struct ClientBuilder {
    base: String,
    http: Option<reqwest::Client>,
    token: Option<String>,
    login: Option<(String, String)>,
    basic: Option<(String, Option<String>)>,
    cookie_name: String,
    user_agent: String,
    timeout: Option<Duration>,
    proxy: Option<ProxyAuth>,
    headers: Vec<(String, String)>,
    transport: TokenTransport,
    max_body: Option<usize>,
}

impl fmt::Debug for ClientBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientBuilder")
            .field("base", &self.base)
            .field("login", &self.login.as_ref().map(|(u, _)| u))
            .field("basic_auth", &self.basic.as_ref().map(|(u, _)| u))
            .field("proxy", &self.proxy)
            .field(
                "headers",
                &self.headers.iter().map(|(n, _)| n).collect::<Vec<_>>(),
            )
            .field("transport", &self.transport)
            .field("max_response_size", &self.max_body)
            .field("has_token", &self.token.is_some())
            .finish_non_exhaustive()
    }
}

impl ClientBuilder {
    /// Uses your own reqwest client, for proxies, custom roots or timeouts. [`timeout`](Self::timeout)
    /// is ignored then, and redirects follow your client's policy. The default client only follows
    /// redirects to the same scheme, host and port, so credentials stay with Frigate.
    ///
    /// reqwest's own redirect policy drops `Authorization` and `Cookie` when it follows a redirect to
    /// another host, but not the [`proxy_auth`](Self::proxy_auth) or [`header`](Self::header)
    /// headers. If you use those, build your client with `redirect::Policy::none()` or a policy
    /// that stays on the same host.
    ///
    /// Frigate's authenticated port (8971) serves a self-signed certificate by default. Either put a
    /// real certificate in front of it, or build a client with
    /// `danger_accept_invalid_certs(true)` if you accept the risk.
    pub fn http_client(mut self, client: reqwest::Client) -> Self {
        self.http = Some(client);
        self
    }

    /// Sends this token on every request, as `Authorization: Bearer <token>` or, with
    /// [`TokenTransport::Cookie`], as Frigate's cookie. Use a JWT you got from [`Client::login`]
    /// earlier, or one your proxy hands out.
    pub fn token(mut self, token: impl Into<String>) -> Self {
        self.token = Some(token.into());
        self
    }

    /// Logs in with this user and password the first time Frigate answers 401, and again when the
    /// token expires. The request is retried once after logging in. Concurrent 401s share one login,
    /// since Frigate rate limits `/api/login`.
    ///
    /// The unauthenticated port (5000) never answers 401, so this is harmless there.
    pub fn login(mut self, user: impl Into<String>, password: impl Into<String>) -> Self {
        self.login = Some((user.into(), password.into()));
        self
    }

    /// Sends HTTP basic auth on every request, the login included, for Frigate behind a reverse
    /// proxy that asks for it. To combine it with [`token`](Self::token) or [`login`](Self::login),
    /// send the token as a cookie with [`TokenTransport::Cookie`], since both can't use
    /// `Authorization`.
    pub fn basic_auth(
        mut self,
        user: impl Into<String>,
        password: Option<impl Into<String>>,
    ) -> Self {
        self.basic = Some((user.into(), password.map(Into::into)));
        self
    }

    /// The JWT cookie to read after login, and to send in cookie mode, if `auth.cookie_name` is
    /// changed in the Frigate config.
    pub fn cookie_name(mut self, name: impl Into<String>) -> Self {
        self.cookie_name = name.into();
        self
    }

    /// The User-Agent header.
    pub fn user_agent(mut self, ua: impl Into<String>) -> Self {
        self.user_agent = ua.into();
        self
    }

    /// Timeout for each whole request on the default reqwest client. None by default, because
    /// clips can be large. Connecting always times out after 10 seconds.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// How to send the token. [`TokenTransport::Bearer`] by default.
    pub fn token_transport(mut self, transport: TokenTransport) -> Self {
        self.transport = transport;
        self
    }

    /// Frigate's proxy auth headers, sent on every request, the login included. See [`ProxyAuth`].
    pub fn proxy_auth(mut self, proxy: ProxyAuth) -> Self {
        self.proxy = Some(proxy);
        self
    }

    /// An extra header on every request, the login included, such as a service token for a proxy
    /// in front of Frigate. Call it once per header.
    ///
    /// [`build`](Self::build) checks them all. It refuses a name given twice (in any case), and
    /// names the client or HTTP sets itself: `Host`, `Content-Type`, `Content-Length`,
    /// `User-Agent` (use [`user_agent`](Self::user_agent)), the connection headers, and
    /// `Authorization` when the client sends a bearer token or basic auth. In cookie mode a
    /// `Cookie` here, such as a proxy's session cookie, goes ahead of Frigate's. It can't carry
    /// Frigate's cookie itself, and an `Authorization: Bearer` is refused, since Frigate would read
    /// it before the cookie.
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// The most a call reads into memory: JSON answers, snapshots, thumbnails and the latest frame.
    /// A bigger body fails with [`Error::TooLarge`] instead of filling memory, for example when the
    /// base URL points at the wrong server. 64 MiB by default ([`DEFAULT_MAX_RESPONSE_SIZE`]);
    /// `None` turns the cap off. Clips and [`Client::request`] stream, so the cap doesn't apply to
    /// them.
    pub fn max_response_size(mut self, bytes: Option<usize>) -> Self {
        self.max_body = bytes;
        self
    }

    /// Builds the client.
    pub fn build(self) -> Result<Client> {
        let base = parse_base(&self.base)?;
        let cookie_mode = self.transport == TokenTransport::Cookie;
        if self.basic.is_some() && !cookie_mode && (self.token.is_some() || self.login.is_some()) {
            return Err(Error::Config(
                "basic auth and a bearer token both need Authorization; use TokenTransport::Cookie"
                    .into(),
            ));
        }
        if self.cookie_name.is_empty() {
            return Err(Error::Config("cookie name is empty".into()));
        }
        if !is_cookie_name(&self.cookie_name) {
            return Err(Error::Config(
                "cookie name is not a valid cookie name".into(),
            ));
        }
        HeaderValue::from_str(&self.user_agent)
            .map_err(|_| Error::Config("user agent is not a valid header value".into()))?;
        if let Some(t) = &self.token {
            check_token(t, cookie_mode)?;
        }
        let bearer = !cookie_mode && (self.token.is_some() || self.login.is_some());
        let extra = build_headers(
            self.proxy.as_ref(),
            &self.headers,
            bearer || self.basic.is_some(),
            cookie_mode,
            &self.cookie_name,
        )?;
        let basic_header = self
            .basic
            .as_ref()
            .map(|(u, p)| basic_value(u, p.as_deref()))
            .transpose()?;
        let http = match self.http {
            Some(h) => h,
            None => {
                let mut b = reqwest::Client::builder()
                    .connect_timeout(Duration::from_secs(10))
                    .redirect(same_origin_redirects());
                if let Some(t) = self.timeout {
                    b = b.timeout(t);
                }
                b.build()?
            }
        };
        Ok(Client {
            inner: Arc::new(Inner {
                base,
                http,
                user_agent: self.user_agent,
                cookie_name: self.cookie_name,
                login: self.login,
                basic: self.basic,
                basic_header,
                extra,
                cookie_mode,
                max_body: self.max_body,
                token: RwLock::new(self.token),
                login_lock: tokio::sync::Mutex::new(()),
                login_gen: AtomicU64::new(0),
                login_err: Mutex::new(None),
            }),
        })
    }
}

fn check_token(t: &str, cookie_mode: bool) -> Result<()> {
    if t.is_empty() || HeaderValue::from_str(&format!("Bearer {t}")).is_err() {
        return Err(Error::Config(
            "token is empty or not a valid header value".into(),
        ));
    }
    if cookie_mode && !is_cookie_value(t) {
        return Err(Error::Config(
            "token has characters a Cookie header can't carry".into(),
        ));
    }
    Ok(())
}

/// Headers the client or HTTP itself controls.
const RESERVED: &[&str] = &[
    "host",
    "expect",
    "proxy-authorization",
    "content-type",
    "content-length",
    "user-agent",
    "connection",
    "keep-alive",
    "proxy-connection",
    "transfer-encoding",
    "te",
    "trailer",
    "upgrade",
];

/// Proxy headers first, then the extra ones, checked and trimmed. Errors name the header but never
/// repeat its value, which may be a secret.
fn build_headers(
    proxy: Option<&ProxyAuth>,
    extra: &[(String, String)],
    own_auth: bool,
    cookie_mode: bool,
    cookie_name: &str,
) -> Result<HeaderMap> {
    let mut pairs: Vec<(&str, &str, bool)> = Vec::new();
    if let Some(p) = proxy {
        if let Some(s) = &p.secret {
            pairs.push(("X-Proxy-Secret", s, true));
        }
        for (n, v) in [&p.user, &p.role].into_iter().flatten() {
            pairs.push((n, v, true));
        }
    }
    pairs.extend(extra.iter().map(|(n, v)| (n.as_str(), v.as_str(), false)));
    let mut out = HeaderMap::new();
    for (name, raw, from_proxy) in pairs {
        let key = HeaderName::from_bytes(name.as_bytes()).map_err(|_| {
            Error::Config(format!("{} is not a valid header name", short_name(name)))
        })?;
        let value = raw.trim_matches([' ', '\t']);
        if from_proxy && value.is_empty() {
            return Err(Error::Config(format!("proxy header {name} is empty")));
        }
        let mut hv = HeaderValue::from_str(value).map_err(|_| {
            Error::Config(format!(
                "header {name} has a line break, a control character or a non-ASCII character"
            ))
        })?;
        hv.set_sensitive(true);
        if RESERVED.contains(&key.as_str()) || (key == header::AUTHORIZATION && own_auth) {
            return Err(Error::Config(format!(
                "header {name} is set by the client and can't be replaced"
            )));
        }
        if cookie_mode && key == header::AUTHORIZATION && is_bearer(value) {
            return Err(Error::Config(format!(
                "header {name} carries a bearer token, which Frigate would use instead of the cookie"
            )));
        }
        if cookie_mode && key == header::COOKIE && cookie_names(value).any(|n| n == cookie_name) {
            return Err(Error::Config(format!(
                "header {name} already has {cookie_name}, which the client sends itself"
            )));
        }
        if out.contains_key(&key) {
            return Err(Error::Config(format!("header {name} is given twice")));
        }
        out.insert(key, hv);
    }
    Ok(out)
}

fn is_bearer(v: &str) -> bool {
    v.get(..6).is_some_and(|p| p.eq_ignore_ascii_case("bearer"))
        && v.as_bytes().get(6).is_some_and(u8::is_ascii_whitespace)
}

/// A header name for an error message, cut short in case a whole header line was passed as the
/// name.
fn short_name(name: &str) -> String {
    let mut n: String = name.chars().take(40).collect();
    if n.len() < name.len() {
        n.push_str("...");
    }
    format!("{n:?}")
}

fn cookie_names(header: &str) -> impl Iterator<Item = &str> {
    header
        .split(';')
        .map(|p| p.split('=').next().unwrap_or_default().trim())
        .filter(|n| !n.is_empty())
}

fn basic_value(user: &str, pass: Option<&str>) -> Result<HeaderValue> {
    let raw = format!("{user}:{}", pass.unwrap_or_default());
    let enc = base64::engine::general_purpose::STANDARD.encode(raw);
    let mut v = HeaderValue::from_str(&format!("Basic {enc}"))
        .map_err(|_| Error::Config("basic auth is not a valid header value".into()))?;
    v.set_sensitive(true);
    Ok(v)
}

/// RFC 6265 token (cookie name) rules.
fn is_cookie_name(s: &str) -> bool {
    !s.is_empty() && HeaderName::from_bytes(s.as_bytes()).is_ok()
}

/// RFC 6265 cookie-octet rules for a cookie value.
fn is_cookie_value(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| matches!(b, 0x21 | 0x23..=0x2b | 0x2d..=0x3a | 0x3c..=0x5b | 0x5d..=0x7e))
}

/// A JWT is three base64url parts.
fn looks_like_jwt(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    parts.len() == 3
        && !parts[0].is_empty()
        && !parts[1].is_empty()
        && !parts[2].is_empty()
        && parts.iter().all(|p| {
            p.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
}

fn parse_base(raw: &str) -> Result<Url> {
    // Errors here never repeat the URL, since it may hold a password or token.
    let raw = raw.trim();
    let mut u = Url::parse(raw).map_err(|e| Error::Config(format!("bad base URL: {e}")))?;
    if u.scheme() != "http" && u.scheme() != "https" {
        return Err(Error::Config("base URL needs http or https".into()));
    }
    if u.host_str().is_none_or(str::is_empty) {
        return Err(Error::Config("base URL has no host".into()));
    }
    if !u.username().is_empty() || u.password().is_some() {
        return Err(Error::Config(
            "put credentials in basic_auth, login or token, not in the base URL".into(),
        ));
    }
    let mut path = u.path().trim_end_matches('/').to_owned();
    if !path.ends_with("/api") {
        path.push_str("/api");
    }
    u.set_path(&path);
    u.set_query(None);
    u.set_fragment(None);
    Ok(u)
}

impl Client {
    /// A client for the Frigate instance at `base_url`, such as `http://frigate:5000` or
    /// `https://frigate.example.com:8971`. A trailing `/api` is optional.
    pub fn new(base_url: &str) -> Result<Client> {
        Client::builder(base_url).build()
    }

    /// A builder for auth and HTTP settings.
    pub fn builder(base_url: impl Into<String>) -> ClientBuilder {
        ClientBuilder {
            base: base_url.into(),
            http: None,
            token: None,
            login: None,
            basic: None,
            cookie_name: DEFAULT_COOKIE_NAME.to_owned(),
            user_agent: DEFAULT_USER_AGENT.to_owned(),
            timeout: None,
            proxy: None,
            headers: Vec::new(),
            transport: TokenTransport::Bearer,
            max_body: Some(DEFAULT_MAX_RESPONSE_SIZE),
        }
    }

    /// The API root, ending in `/api`.
    pub fn base_url(&self) -> &str {
        self.inner.base.as_str()
    }

    /// The current JWT, if any.
    pub fn token(&self) -> Option<String> {
        self.inner
            .token
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn set_token(&self, token: Option<String>) {
        *self.inner.token.write().unwrap_or_else(|e| e.into_inner()) = token;
    }

    /// The headers an authenticated request carries right now: proxy and extra headers, basic auth,
    /// and the token as `Authorization` or, in cookie mode, `Cookie`. For players and image loaders
    /// that fetch URLs from [`clip_url`](Self::clip_url), [`snapshot_url`](Self::snapshot_url) and the like
    /// themselves. The token in them is a copy, and a refresh the player gets back doesn't reach the
    /// client, so take fresh headers after [`token`](Self::token) changes. Values are marked
    /// sensitive, so they don't show in `Debug` output.
    pub fn request_headers(&self) -> HeaderMap {
        self.headers_for(self.token().as_deref())
    }

    fn headers_for(&self, token: Option<&str>) -> HeaderMap {
        let mut h = self.inner.extra.clone();
        if let Some(b) = &self.inner.basic_header {
            h.insert(header::AUTHORIZATION, b.clone());
        }
        let Some(t) = token else { return h };
        let (key, raw) = if self.inner.cookie_mode {
            let own = format!("{}={t}", self.inner.cookie_name);
            let v = match h.get(header::COOKIE).and_then(|c| c.to_str().ok()) {
                Some(c) => format!("{}; {own}", c.trim_end_matches([';', ' ', '\t'])),
                None => own,
            };
            (header::COOKIE, v)
        } else if self.inner.basic_header.is_none() {
            (header::AUTHORIZATION, format!("Bearer {t}"))
        } else {
            return h;
        };
        if let Ok(mut v) = HeaderValue::from_str(&raw) {
            v.set_sensitive(true);
            h.insert(key, v);
        }
        h
    }

    /// In cookie mode Frigate answers a call near the token's expiry with a new one. Take it only
    /// from the named cookie, and only while the token sent is still the current one, so an older
    /// refresh never replaces a newer login.
    fn adopt_refreshed(&self, from: &Url, headers: &HeaderMap, sent: Option<&str>) {
        let Some(sent) = sent else { return };
        if !self.inner.cookie_mode || !same_origin(from, &self.inner.base) {
            return;
        }
        let Some(fresh) = named_cookie(headers, &self.inner.cookie_name) else {
            return;
        };
        if fresh == sent || !is_cookie_value(&fresh) || !looks_like_jwt(&fresh) {
            return;
        }
        let mut cur = self.inner.token.write().unwrap_or_else(|e| e.into_inner());
        if cur.as_deref() == Some(sent) {
            *cur = Some(fresh);
        }
    }

    /// The absolute URL for an API path such as `/events/<id>/snapshot.jpg`, handy for links in
    /// notifications. Spaces and other characters that can't appear in a path are escaped for you,
    /// including `?`, so pass query parameters in `query`. `/` and `%` are kept as they are, so
    /// escape a segment that contains them yourself.
    pub fn url(&self, path: &str, query: &[(&str, &str)]) -> String {
        let mut s = self.inner.base.as_str().to_owned();
        if !path.starts_with('/') {
            s.push('/');
        }
        s.extend(utf8_percent_encode(path, PATH));
        if !query.is_empty() {
            let mut ser = reqwest::Url::parse("http://x/").expect("static URL");
            ser.query_pairs_mut().extend_pairs(query.iter().copied());
            s.push('?');
            s.push_str(ser.query().unwrap_or_default());
        }
        s
    }

    /// The server root for a path Frigate serves outside `/api`, such as `/exports/<file>.mp4`.
    pub(crate) fn root_url(&self, path: &str) -> String {
        let base = self.inner.base.as_str();
        let root = base.strip_suffix("/api").unwrap_or(base);
        let mut s = root.to_owned();
        s.extend(utf8_percent_encode(path, PATH));
        s
    }

    /// Logs in and keeps the JWT Frigate returns for later requests. Returns the token so you can
    /// store it and pass it to [`ClientBuilder::token`] next time.
    pub async fn login(&self, user: &str, password: &str) -> Result<String> {
        if !self.inner.cookie_mode
            && self.inner.basic_header.is_none()
            && self.inner.extra.contains_key(header::AUTHORIZATION)
        {
            return Err(Error::Config(
                "an Authorization header is set, so a bearer token has nowhere to go; use TokenTransport::Cookie"
                    .into(),
            ));
        }
        if !self.inner.cookie_mode && self.inner.basic_header.is_some() {
            return Err(Error::Config(
                "basic auth uses Authorization, so a bearer token has nowhere to go; use TokenTransport::Cookie"
                    .into(),
            ));
        }
        let body = serde_json::json!({ "user": user, "password": password });
        let resp = self
            .inner
            .http
            .post(self.url("/login", &[]))
            .headers(self.headers_for(None))
            .header(header::USER_AGENT, &self.inner.user_agent)
            .json(&body)
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(api_error(resp).await);
        }
        let token = if self.inner.cookie_mode {
            named_cookie(resp.headers(), &self.inner.cookie_name)
        } else {
            token_from_cookies(resp.headers(), &self.inner.cookie_name)
        }
        .ok_or(Error::NoToken)?;
        check_token(&token, self.inner.cookie_mode).map_err(|_| Error::NoToken)?;
        self.set_token(Some(token.clone()));
        Ok(token)
    }

    /// Sends a request to an API path such as `/events` and returns the response when the status is
    /// 2xx. Use it for endpoints this crate does not wrap, or to stream a large download with
    /// [`reqwest::Response::bytes_stream`]. The body is not read, so
    /// [`max_response_size`](ClientBuilder::max_response_size) doesn't apply.
    pub async fn request(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<reqwest::Response> {
        self.send(method, path, query, None).await
    }

    /// Like [`request`](Self::request), with `body` sent as JSON.
    pub async fn request_json<B: Serialize + ?Sized>(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: &B,
    ) -> Result<reqwest::Response> {
        let raw = serde_json::to_vec(body).map_err(|e| Error::Decode {
            context: format!("encode {method} {path}"),
            source: e,
        })?;
        self.send(method, path, query, Some(Bytes::from(raw))).await
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: Option<Bytes>,
    ) -> Result<reqwest::Response> {
        self.send_url(method, &self.url(path, query), body, false)
            .await
    }

    /// Sends to a full URL, logging in again once on a 401 when credentials are set. `fresh` skips
    /// the 5 second cache Frigate's nginx keeps for JSON GETs, so a change made a moment ago shows.
    pub(crate) async fn send_url(
        &self,
        method: Method,
        url: &str,
        body: Option<Bytes>,
        fresh: bool,
    ) -> Result<reqwest::Response> {
        let mut attempt = 0;
        loop {
            let sent = self.token();
            let generation = self.inner.login_gen.load(Ordering::SeqCst);
            let mut req = self
                .inner
                .http
                .request(method.clone(), url)
                .headers(self.headers_for(sent.as_deref()))
                .header(header::USER_AGENT, &self.inner.user_agent);
            if fresh {
                req = req.header("x-cache-bypass", "1");
            }
            if let Some(b) = &body {
                req = req
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(b.clone());
            }
            let resp = req.send().await?;
            self.adopt_refreshed(resp.url(), resp.headers(), sent.as_deref());
            if resp.status().is_success() {
                return Ok(resp);
            }
            if resp.status() == StatusCode::UNAUTHORIZED && attempt == 0 {
                if let Some((user, pass)) = &self.inner.login {
                    drop(resp);
                    self.relogin(generation, sent.as_deref(), user, pass)
                        .await?;
                    attempt += 1;
                    continue;
                }
            }
            return Err(api_error(resp).await);
        }
    }

    /// Logs in after a 401. Tasks that hit 401 together share one login: if another task logged in
    /// while this one waited, its result is reused, so a wrong password costs one failed login, not
    /// one per task. Frigate rate limits failed logins.
    async fn relogin(
        &self,
        generation: u64,
        rejected: Option<&str>,
        user: &str,
        pass: &str,
    ) -> Result<()> {
        let _guard = self.inner.login_lock.lock().await;
        if self.inner.login_gen.load(Ordering::SeqCst) != generation {
            let err = self
                .inner
                .login_err
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            return match err {
                None => Ok(()),
                Some((Some(status), msg)) => Err(Error::Api {
                    status,
                    message: Some(msg),
                    body: Bytes::new(),
                }),
                Some((None, msg)) => Err(Error::LoginFailed(msg)),
            };
        }
        if let Some(t) = self.token() {
            if Some(t.as_str()) != rejected {
                return Ok(());
            }
        }
        let res = self.login(user, pass).await.map(drop);
        *self
            .inner
            .login_err
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = match &res {
            Ok(()) => None,
            Err(Error::Api {
                status, message, ..
            }) => Some((
                Some(*status),
                message.clone().unwrap_or_else(|| "login failed".into()),
            )),
            Err(e) => Some((e.status(), e.to_string())),
        };
        self.inner.login_gen.fetch_add(1, Ordering::SeqCst);
        res
    }

    /// Fetches an API path and decodes the JSON body. Use it for endpoints this crate does not wrap.
    /// Reads at most [`max_response_size`](ClientBuilder::max_response_size) bytes; a bigger body
    /// gives [`Error::TooLarge`].
    pub async fn get_json<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<T> {
        self.send_json(Method::GET, path, query, None).await
    }

    /// Like [`get_json`](Self::get_json), skipping Frigate's short API cache.
    pub(crate) async fn get_json_fresh<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<T> {
        let resp = self
            .send_url(Method::GET, &self.url(path, query), None, true)
            .await?;
        let bytes = self.read_body(resp, &Method::GET, path).await?;
        serde_json::from_slice(&bytes).map_err(|e| Error::Decode {
            context: format!("GET {path}"),
            source: e,
        })
    }

    pub(crate) async fn send_json<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: Option<&serde_json::Value>,
    ) -> Result<T> {
        let resp = match body {
            Some(b) => self.request_json(method.clone(), path, query, b).await?,
            None => self.send(method.clone(), path, query, None).await?,
        };
        let bytes = self.read_body(resp, &method, path).await?;
        serde_json::from_slice(&bytes).map_err(|e| Error::Decode {
            context: format!("{method} {path}"),
            source: e,
        })
    }

    /// Calls a write endpoint that answers `{"success": bool, "message": string}`.
    pub(crate) async fn action(
        &self,
        method: Method,
        path: &str,
        body: Option<&serde_json::Value>,
    ) -> Result<serde_json::Value> {
        let v: serde_json::Value = self.send_json(method, path, &[], body).await?;
        if v.get("success").and_then(serde_json::Value::as_bool) == Some(false) {
            let msg = v
                .get("message")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("request failed")
                .to_owned();
            return Err(Error::Rejected(msg));
        }
        Ok(v)
    }

    pub(crate) async fn get_bytes(&self, path: &str, query: &[(&str, &str)]) -> Result<Bytes> {
        let resp = self.request(Method::GET, path, query).await?;
        self.read_body(resp, &Method::GET, path).await
    }

    /// Reads a 2xx body into memory, up to the configured cap.
    pub(crate) async fn read_body(
        &self,
        mut resp: reqwest::Response,
        method: &Method,
        path: &str,
    ) -> Result<Bytes> {
        let Some(limit) = self.inner.max_body else {
            return Ok(resp.bytes().await?);
        };
        let too_large = || Error::TooLarge {
            context: format!("{method} {path}"),
            limit,
        };
        if resp.content_length().is_some_and(|n| n > limit as u64) {
            return Err(too_large());
        }
        let Some(first) = resp.chunk().await? else {
            return Ok(Bytes::new());
        };
        if first.len() > limit {
            return Err(too_large());
        }
        let Some(second) = resp.chunk().await? else {
            // Most bodies arrive in one chunk; hand it back without copying.
            return Ok(first);
        };
        // Pre-size from Content-Length, but not past 1 MiB so a bogus header can't force a big
        // allocation.
        let hint = resp.content_length().map_or(0, |n| n.min(1 << 20) as usize);
        let mut buf = BytesMut::with_capacity(hint.max(first.len() + second.len()));
        let mut next = Some(second);
        buf.extend_from_slice(&first);
        while let Some(c) = next {
            if c.len() > limit - buf.len() {
                return Err(too_large());
            }
            buf.extend_from_slice(&c);
            next = resp.chunk().await?;
        }
        Ok(buf.freeze())
    }
}

fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}

/// Follows up to 5 redirects, only within the same scheme, host and port, so the token, basic auth
/// and login body never go anywhere else.
fn same_origin_redirects() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        let first = &attempt.previous()[0];
        let next = attempt.url();
        if next.scheme() != first.scheme()
            || next.host_str() != first.host_str()
            || next.port_or_known_default() != first.port_or_known_default()
        {
            attempt.stop()
        } else if attempt.previous().len() > 5 {
            attempt.error("too many redirects")
        } else {
            attempt.follow()
        }
    })
}

async fn api_error(mut resp: reqwest::Response) -> Error {
    let status = resp.status();
    let mut buf = BytesMut::new();
    while buf.len() < ERROR_BODY_LIMIT {
        match resp.chunk().await {
            Ok(Some(c)) => buf.extend_from_slice(&c[..c.len().min(ERROR_BODY_LIMIT - buf.len())]),
            _ => break,
        }
    }
    Error::from_body(status, buf.freeze())
}

/// The value of the named cookie in Set-Cookie headers, if it is set and not empty.
fn named_cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(|v| v.split(';').next()?.split_once('='))
        .filter(|(k, _)| k.trim() == name)
        .map(|(_, v)| v.trim().trim_matches('"'))
        .find(|v| !v.is_empty())
        .map(str::to_owned)
}

/// Finds the JWT in Set-Cookie headers: the named cookie, or else the only cookie that looks like a
/// JWT.
fn token_from_cookies(headers: &HeaderMap, name: &str) -> Option<String> {
    let mut jwts = Vec::new();
    for v in headers.get_all(header::SET_COOKIE) {
        let Ok(v) = v.to_str() else { continue };
        let pair = v.split(';').next().unwrap_or_default();
        let Some((k, val)) = pair.split_once('=') else {
            continue;
        };
        let (k, val) = (k.trim(), val.trim().trim_matches('"'));
        if val.is_empty() {
            continue;
        }
        if k == name {
            return Some(val.to_owned());
        }
        if val.matches('.').count() == 2 {
            jwts.push(val.to_owned());
        }
    }
    if jwts.len() == 1 { jwts.pop() } else { None }
}

pub(crate) fn push_list(q: &mut Query, key: &'static str, list: &[String]) {
    if !list.is_empty() {
        q.push((key, list.join(",")));
    }
}

pub(crate) fn push_bool(q: &mut Query, key: &'static str, b: Option<bool>) {
    if let Some(b) = b {
        q.push((key, if b { "1" } else { "0" }.to_owned()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_urls() {
        let c = Client::new("http://frigate:5000").unwrap();
        assert_eq!(c.base_url(), "http://frigate:5000/api");
        let c = Client::new(" https://nvr.example.com:8971/api/ ").unwrap();
        assert_eq!(c.base_url(), "https://nvr.example.com:8971/api");
        let c = Client::new("http://h/frigate/?x=1#y").unwrap();
        assert_eq!(c.base_url(), "http://h/frigate/api");
        assert!(Client::new("ftp://h").is_err());
        assert!(Client::new("frigate:5000").is_err());
        assert!(Client::new("http://user:pw@h").is_err());
        assert!(Client::new("not a url").is_err());
    }

    #[test]
    fn base_url_errors_never_repeat_the_url() {
        for raw in [
            "nvr:hunter2@frigate:5000",
            "ftp://u:hunter2@h",
            "http://u:hunter2@",
            "http://u:hunter2@[::1",
            "hunter2 not a url",
        ] {
            let err = Client::new(raw).unwrap_err().to_string();
            assert!(!err.contains("hunter2"), "{raw:?} gave {err:?}");
        }
    }

    #[test]
    fn builder_checks() {
        assert!(
            Client::builder("http://h")
                .basic_auth("u", Some("p"))
                .login("u", "p")
                .build()
                .is_err()
        );
        assert!(
            Client::builder("http://h")
                .basic_auth("u", Some("p"))
                .token("t")
                .build()
                .is_err()
        );
        assert!(
            Client::builder("http://h")
                .token("bad\ntoken")
                .build()
                .is_err()
        );
        assert!(Client::builder("http://h").cookie_name("").build().is_err());
        assert!(
            Client::builder("http://h")
                .user_agent("x\r\ny")
                .build()
                .is_err()
        );
        let c = Client::builder("http://h")
            .login("u", "secret")
            .build()
            .unwrap();
        assert!(!format!("{c:?}").contains("secret"));
    }

    #[test]
    fn urls() {
        let c = Client::new("http://h:5000").unwrap();
        assert_eq!(c.url("/events", &[]), "http://h:5000/api/events");
        assert_eq!(c.url("version", &[]), "http://h:5000/api/version");
        assert_eq!(
            c.url("/my cam/latest.jpg", &[("h", "180"), ("q", "a b&c")]),
            "http://h:5000/api/my%20cam/latest.jpg?h=180&q=a+b%26c"
        );
        assert_eq!(
            c.url(&format!("/events/{}", seg("a/b%c d").unwrap()), &[]),
            "http://h:5000/api/events/a%2Fb%25c%20d"
        );
        assert_eq!(
            seg("1734567890.123456-abc123").unwrap(),
            "1734567890.123456-abc123"
        );
        assert_eq!(seg(".x").unwrap(), ".x");
        for bad in ["", ".", ".."] {
            assert!(seg(bad).is_err());
        }
    }

    #[test]
    fn cookies() {
        let mut h = header::HeaderMap::new();
        h.append(
            header::SET_COOKIE,
            HeaderValue::from_static("other=1; Path=/"),
        );
        h.append(
            header::SET_COOKIE,
            HeaderValue::from_static("frigate_token=a.b.c; HttpOnly; Path=/"),
        );
        assert_eq!(
            token_from_cookies(&h, DEFAULT_COOKIE_NAME).as_deref(),
            Some("a.b.c")
        );
        assert_eq!(token_from_cookies(&h, "custom").as_deref(), Some("a.b.c"));
        h.append(header::SET_COOKIE, HeaderValue::from_static("x=d.e.f"));
        assert_eq!(token_from_cookies(&h, "custom"), None);
        assert_eq!(
            token_from_cookies(&header::HeaderMap::new(), DEFAULT_COOKIE_NAME),
            None
        );
    }
}
