use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use reqwest::header::{self, HeaderValue};
use reqwest::{Method, StatusCode, Url};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::error::{Error, Result};

/// The JWT cookie Frigate sets on login unless `auth.cookie_name` says otherwise.
pub const DEFAULT_COOKIE_NAME: &str = "frigate_token";

const DEFAULT_USER_AGENT: &str = concat!("frigate-client-rs/", env!("CARGO_PKG_VERSION"));
const ERROR_BODY_LIMIT: usize = 64 << 10;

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
}

impl fmt::Debug for ClientBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientBuilder")
            .field("base", &self.base)
            .field("login", &self.login.as_ref().map(|(u, _)| u))
            .field("basic_auth", &self.basic.as_ref().map(|(u, _)| u))
            .field("has_token", &self.token.is_some())
            .finish_non_exhaustive()
    }
}

impl ClientBuilder {
    /// Uses your own reqwest client, for proxies, custom roots or timeouts. [`timeout`](Self::timeout)
    /// is ignored then, and redirects follow your client's policy. The default client only follows
    /// redirects to the same scheme, host and port, so credentials stay with Frigate.
    ///
    /// Frigate's authenticated port (8971) serves a self-signed certificate by default. Either put a
    /// real certificate in front of it, or build a client with
    /// `danger_accept_invalid_certs(true)` if you accept the risk.
    pub fn http_client(mut self, client: reqwest::Client) -> Self {
        self.http = Some(client);
        self
    }

    /// Sends `Authorization: Bearer <token>` on every request. Use a JWT you got from
    /// [`Client::login`] earlier, or one your proxy hands out.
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

    /// Sends HTTP basic auth on every request, for Frigate behind a reverse proxy that asks for it.
    /// Cannot be combined with [`token`](Self::token) or [`login`](Self::login), which use the same
    /// header.
    pub fn basic_auth(
        mut self,
        user: impl Into<String>,
        password: Option<impl Into<String>>,
    ) -> Self {
        self.basic = Some((user.into(), password.map(Into::into)));
        self
    }

    /// The JWT cookie to read after login, if `auth.cookie_name` is changed in the Frigate config.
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

    /// Builds the client.
    pub fn build(self) -> Result<Client> {
        let base = parse_base(&self.base)?;
        if self.basic.is_some() && (self.token.is_some() || self.login.is_some()) {
            return Err(Error::Config(
                "basic auth cannot be combined with a token or login".into(),
            ));
        }
        if self.cookie_name.is_empty() {
            return Err(Error::Config("cookie name is empty".into()));
        }
        HeaderValue::from_str(&self.user_agent)
            .map_err(|_| Error::Config("user agent is not a valid header value".into()))?;
        if let Some(t) = &self.token {
            check_token(t)?;
        }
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
                token: RwLock::new(self.token),
                login_lock: tokio::sync::Mutex::new(()),
                login_gen: AtomicU64::new(0),
                login_err: Mutex::new(None),
            }),
        })
    }
}

fn check_token(t: &str) -> Result<()> {
    if t.is_empty() || HeaderValue::from_str(&format!("Bearer {t}")).is_err() {
        return Err(Error::Config(
            "token is empty or not a valid header value".into(),
        ));
    }
    Ok(())
}

fn parse_base(raw: &str) -> Result<Url> {
    let raw = raw.trim();
    let mut u = Url::parse(raw).map_err(|e| Error::Config(format!("bad base URL {raw:?}: {e}")))?;
    if u.scheme() != "http" && u.scheme() != "https" {
        return Err(Error::Config(format!(
            "base URL needs http or https, got {raw:?}"
        )));
    }
    if u.host_str().is_none_or(str::is_empty) {
        return Err(Error::Config(format!("base URL has no host: {raw:?}")));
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

    /// Logs in and keeps the JWT Frigate returns for later requests. Returns the token so you can
    /// store it and pass it to [`ClientBuilder::token`] next time.
    pub async fn login(&self, user: &str, password: &str) -> Result<String> {
        let body = serde_json::json!({ "user": user, "password": password });
        let resp = self
            .inner
            .http
            .post(self.url("/login", &[]))
            .header(header::USER_AGENT, &self.inner.user_agent)
            .json(&body)
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(api_error(resp).await);
        }
        let token =
            token_from_cookies(resp.headers(), &self.inner.cookie_name).ok_or(Error::NoToken)?;
        check_token(&token).map_err(|_| Error::NoToken)?;
        self.set_token(Some(token.clone()));
        Ok(token)
    }

    /// Sends a request to an API path such as `/events` and returns the response when the status is
    /// 2xx. Use it for endpoints this crate does not wrap, or to stream a large download with
    /// [`reqwest::Response::bytes_stream`].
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
        let url = self.url(path, query);
        let mut attempt = 0;
        loop {
            let sent = self.token();
            let generation = self.inner.login_gen.load(Ordering::SeqCst);
            let mut req = self
                .inner
                .http
                .request(method.clone(), &url)
                .header(header::USER_AGENT, &self.inner.user_agent);
            if let Some((user, pass)) = &self.inner.basic {
                req = req.basic_auth(user, pass.as_ref());
            } else if let Some(t) = &sent {
                req = req.bearer_auth(t);
            }
            if let Some(b) = &body {
                req = req
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(b.clone());
            }
            let resp = req.send().await?;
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
    pub async fn get_json<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<T> {
        self.send_json(Method::GET, path, query, None).await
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
        let bytes = resp.bytes().await?;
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
        Ok(self
            .request(Method::GET, path, query)
            .await?
            .bytes()
            .await?)
    }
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

/// Finds the JWT in Set-Cookie headers: the named cookie, or else the only cookie that looks like a
/// JWT.
fn token_from_cookies(headers: &header::HeaderMap, name: &str) -> Option<String> {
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
