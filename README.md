# frigate-client

Async Rust client for the [Frigate](https://frigate.video) NVR HTTP API.

Unofficial. Not affiliated with Frigate or its authors.

[![CI](https://github.com/happyx94/frigate-client-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/happyx94/frigate-client-rs/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/frigate-client.svg)](https://crates.io/crates/frigate-client)
[![docs.rs](https://docs.rs/frigate-client/badge.svg)](https://docs.rs/frigate-client)

Typed, hand-written client for the parts of the API people script against:
events, review items, recordings, snapshots and stats. Built on reqwest and
tokio, rustls by default. Tested in CI against a real Frigate 0.18 container.

Same surface as [frigate-client-go](https://github.com/happyx94/frigate-client-go)
and [frigate-client](https://github.com/happyx94/frigate-client-js) for TypeScript.

## Install

```toml
[dependencies]
frigate-client = "0.1"
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
```

Use `default-features = false, features = ["native-tls"]` for the platform TLS
library instead of rustls. MSRV is Rust 1.85.

## Usage

```rust
use frigate_client::{Client, EventsQuery, SnapshotOptions, Timestamp};

#[tokio::main]
async fn main() -> frigate_client::Result<()> {
    // Port 5000 needs no auth. On 8971, add .login(user, password).
    let frigate = Client::builder("http://frigate.local:5000").build()?;
    println!("Frigate {}", frigate.version().await?);

    let q = EventsQuery::new()
        .labels(["person"])
        .after(Timestamp::now().offset(-3600.0))
        .has_snapshot(true);
    for ev in frigate.events(&q).await? {
        let jpg = frigate
            .event_snapshot(&ev.id, &SnapshotOptions::new().crop(true))
            .await?;
        println!("{} {} on {}: {} bytes", ev.id, ev.label, ev.camera, jpg.len());
    }
    Ok(())
}
```

More in [examples/](examples).

### Auth

Frigate's internal port (5000) has no auth. The main port (8971) wants a JWT:

- `.login(user, password)` logs in on the first 401 and again when the token
  expires, then retries the request once. Concurrent 401s share one login,
  since Frigate rate limits `/api/login`.
- `.token(jwt)` sends a token you stored earlier (`client.token()` after a login).
- `.basic_auth(user, password)` is for a reverse proxy that wants it.

Port 8971 uses a self-signed certificate out of the box. Put a real one in
front of it, or pass your own reqwest client with `.http_client(...)`. The
default client only follows redirects to the same scheme, host and port, so
the token and password never go anywhere else.

### Errors

Failed calls return `frigate_client::Error`. Non-2xx responses keep the status
and Frigate's message:

```rust,ignore
match frigate.event(id).await {
    Err(e) if e.is_not_found() => println!("gone"),
    Err(e) => return Err(e),
    Ok(ev) => println!("{}", ev.label),
}
```

### Big downloads

`event_clip`, `review_clip` and `recording_clip` return the `reqwest::Response`
so you can stream it with `bytes_stream()` instead of holding the MP4 in memory.

## What's covered

| Group | Calls |
|---|---|
| System | `version`, `config` (raw JSON), `camera_names`, `stats` |
| Events | `events` (cameras, labels, sub labels, zones, time range, clip/snapshot/in progress/retained, score, sort, paging), `event`, `delete_event`, `set_sub_label`, `set_description`, `retain_event`, `create_event`, `end_event` |
| Review | `reviews` (cameras, labels, zones, severity, reviewed, time range), `review`, `review_for_event`, `mark_reviewed`, `mark_unreviewed` |
| Recordings | `recordings`, `recordings_summary` (by hour), `recording_days`, `recording_clip`, `recording_clip_url` |
| Media | `event_snapshot`, `snapshot_url`, `event_thumbnail`, `event_clip`, `clip_url`, `review_clip`, `latest_frame` |
| Anything else | `get_json`, `request` |

Response types keep fields this version doesn't know about in `extra`, so a new
Frigate release doesn't break decoding. Times are `Timestamp` (Unix seconds as
`f64`, like Frigate) and convert to and from `SystemTime`.

## License

Apache-2.0
