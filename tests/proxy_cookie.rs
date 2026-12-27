//! Proxy auth, extra headers and cookie token mode.

use frigate_client::{Client, ProxyAuth, TokenTransport};
use serde_json::json;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

const OLD: &str = "aaa.bbb.ccc";
const NEW: &str = "aaa.bbb.ddd";

fn no_header(name: &'static str) -> impl Fn(&Request) -> bool + Send + Sync {
    move |r: &Request| !r.headers.contains_key(name)
}

#[tokio::test]
async fn proxy_and_extra_headers_on_every_request() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/login"))
        .and(header("x-proxy-secret", "s3"))
        .and(header("cf-access-client-id", "id"))
        .respond_with(
            ResponseTemplate::new(200).insert_header("set-cookie", format!("frigate_token={OLD}")),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/api/version"))
        .and(header("x-proxy-secret", "s3"))
        .and(header("remote-user", "bot"))
        .and(header("remote-groups", "viewer"))
        .and(header("cf-access-client-id", "id"))
        .and(header("authorization", format!("Bearer {OLD}").as_str()))
        .respond_with(ResponseTemplate::new(200).set_body_string("1"))
        .expect(1)
        .mount(&server)
        .await;
    let c = Client::builder(server.uri())
        .proxy_auth(
            ProxyAuth::new()
                .secret(" s3 ")
                .user("Remote-User", "bot")
                .role("Remote-Groups", "viewer"),
        )
        .header("CF-Access-Client-Id", "id")
        .build()
        .unwrap();
    assert_eq!(c.login("u", "p").await.unwrap(), OLD);
    assert_eq!(c.version().await.unwrap(), "1");

    let h = c.request_headers();
    assert_eq!(h["x-proxy-secret"], "s3");
    assert_eq!(h["authorization"], format!("Bearer {OLD}").as_str());
    assert!(h["x-proxy-secret"].is_sensitive());
    let dbg = format!("{c:?} {h:?}");
    assert!(!dbg.contains("s3"), "{dbg}");
}

#[tokio::test]
async fn cookie_mode_adopts_refreshed_token() {
    let server = MockServer::start().await;
    Mock::given(path("/api/version"))
        .and(header("cookie", format!("frigate_token={OLD}").as_str()))
        .and(no_header("authorization"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header(
                    "set-cookie",
                    format!("frigate_token={NEW}; HttpOnly; Path=/"),
                )
                .set_body_string("1"),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/api/version"))
        .and(header("cookie", format!("frigate_token={NEW}").as_str()))
        .respond_with(ResponseTemplate::new(200).set_body_string("2"))
        .expect(1)
        .mount(&server)
        .await;
    let c = Client::builder(server.uri())
        .token(OLD)
        .token_transport(TokenTransport::Cookie)
        .build()
        .unwrap();
    assert_eq!(c.version().await.unwrap(), "1");
    assert_eq!(c.token().as_deref(), Some(NEW));
    assert_eq!(c.version().await.unwrap(), "2");
    assert_eq!(
        c.request_headers()["cookie"],
        format!("frigate_token={NEW}").as_str()
    );
}

#[tokio::test]
async fn refresh_ignores_other_cookies_and_bad_values() {
    let server = MockServer::start().await;
    Mock::given(path("/api/version"))
        .respond_with(
            ResponseTemplate::new(200)
                .append_header("set-cookie", "other=x.y.z")
                .append_header("set-cookie", "frigate_token=not-a-jwt")
                .set_body_string("1"),
        )
        .mount(&server)
        .await;
    let c = Client::builder(server.uri())
        .token(OLD)
        .token_transport(TokenTransport::Cookie)
        .build()
        .unwrap();
    c.version().await.unwrap();
    assert_eq!(c.token().as_deref(), Some(OLD));

    // Bearer mode never takes a cookie, since Frigate doesn't refresh those.
    let server2 = MockServer::start().await;
    Mock::given(path("/api/version"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("set-cookie", format!("frigate_token={NEW}"))
                .set_body_string("1"),
        )
        .mount(&server2)
        .await;
    let b2 = Client::builder(server2.uri()).token(OLD).build().unwrap();
    b2.version().await.unwrap();
    assert_eq!(b2.token().as_deref(), Some(OLD));
}

#[tokio::test]
async fn cookie_mode_with_proxy_basic_auth_and_login() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/login"))
        .and(header("authorization", "Basic cHJveHk6cHc="))
        .respond_with(
            ResponseTemplate::new(200)
                .append_header("set-cookie", "proxy_session=a.b.c")
                .append_header("set-cookie", format!("frigate_token={OLD}")),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/api/stats"))
        .and(header("authorization", "Basic cHJveHk6cHc="))
        .and(header(
            "cookie",
            format!("proxy=1; frigate_token={OLD}").as_str(),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/api/stats"))
        .respond_with(ResponseTemplate::new(401))
        .with_priority(10)
        .mount(&server)
        .await;
    let c = Client::builder(server.uri())
        .basic_auth("proxy", Some("pw"))
        .login("u", "p")
        .token_transport(TokenTransport::Cookie)
        .header("Cookie", "proxy=1; ")
        .build()
        .unwrap();
    c.stats().await.unwrap();
    assert_eq!(c.token().as_deref(), Some(OLD));
}

#[tokio::test]
async fn cookie_login_only_takes_the_named_cookie() {
    let server = MockServer::start().await;
    Mock::given(path("/api/login"))
        .respond_with(ResponseTemplate::new(200).insert_header("set-cookie", "other=a.b.c"))
        .mount(&server)
        .await;
    let c = Client::builder(server.uri())
        .token_transport(TokenTransport::Cookie)
        .build()
        .unwrap();
    assert!(matches!(
        c.login("u", "p").await.unwrap_err(),
        frigate_client::Error::NoToken
    ));
    // Bearer mode still falls back to the only JWT-looking cookie.
    let b = Client::new(&server.uri()).unwrap();
    assert_eq!(b.login("u", "p").await.unwrap(), "a.b.c");
}

#[tokio::test]
async fn login_refused_when_authorization_is_taken() {
    let c = Client::builder("http://h")
        .header("Authorization", "Basic eDp5")
        .build()
        .unwrap();
    assert!(matches!(
        c.login("u", "p").await.unwrap_err(),
        frigate_client::Error::Config(_)
    ));
    let c = Client::builder("http://h")
        .basic_auth("x", Some("y"))
        .build()
        .unwrap();
    assert!(matches!(
        c.login("u", "p").await.unwrap_err(),
        frigate_client::Error::Config(_)
    ));
}

#[test]
fn builder_refuses_bad_headers() {
    let err = |b: frigate_client::ClientBuilder| match b.build() {
        Err(frigate_client::Error::Config(m)) => m,
        Err(e) => panic!("other error {e}"),
        Ok(_) => panic!("built"),
    };
    let b = || Client::builder("http://h");
    let cookie = || b().token_transport(TokenTransport::Cookie);

    err(b().header("bad name", "v"));
    let m = err(b().header("X-A", "sec\nret"));
    assert!(!m.contains("sec"), "{m}");
    err(b().header("X-A", "caf\u{e9}"));
    err(b().header("X-A", "1").header("x-a", "2"));
    err(b()
        .proxy_auth(ProxyAuth::new().secret("s"))
        .header("X-Proxy-Secret", "t"));
    err(b().proxy_auth(ProxyAuth::new().secret("  ")));
    err(b().proxy_auth(ProxyAuth::new().user("", "u")));
    for n in [
        "Host",
        "content-type",
        "Content-Length",
        "User-Agent",
        "Connection",
    ] {
        err(b().header(n, "x"));
    }
    err(b().token("a.b.c").header("Authorization", "Basic eA=="));
    err(b().login("u", "p").header("Authorization", "Basic eA=="));
    err(b()
        .basic_auth("u", Some("p"))
        .header("Authorization", "Basic eA=="));
    err(b().basic_auth("u", Some("p")).token("a.b.c"));
    err(cookie().header("Authorization", "Bearer x.y.z"));
    err(cookie().header("Authorization", "bearer\tx"));
    err(cookie().header("Cookie", "a=1; frigate_token=x"));
    err(cookie().cookie_name("my_tok").header("Cookie", "my_tok=x"));
    err(cookie().token("a.b;c"));
    err(b().cookie_name("bad name"));

    // Allowed.
    cookie()
        .header("Authorization", "Basic eA==")
        .token("a.b.c")
        .build()
        .unwrap();
    cookie()
        .basic_auth("u", Some("p"))
        .login("u", "p")
        .build()
        .unwrap();
    cookie()
        .header("Cookie", "frigate_token_x=1")
        .build()
        .unwrap();
    b().header("Authorization", "Basic eA==").build().unwrap();
    b().header("Cookie", "frigate_token=x").build().unwrap();
}
