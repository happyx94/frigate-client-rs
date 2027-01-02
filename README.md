# frigate-client

Async Rust client for the [Frigate](https://frigate.video) NVR HTTP API.

Unofficial. Not affiliated with Frigate or its authors.

[![CI](https://github.com/happyx94/frigate-client-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/happyx94/frigate-client-rs/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/frigate-client.svg)](https://crates.io/crates/frigate-client)
[![docs.rs](https://docs.rs/frigate-client/badge.svg)](https://docs.rs/frigate-client)

Typed, hand-written client for the parts of the API people script against:
events, review items, recordings, snapshots and stats. Built on reqwest and
tokio, rustls by default. Tested in CI against a real Frigate 0.18 container.

Also in Go, TypeScript and Swift, see [Other languages](#other-languages).

## Install

```toml
[dependencies]
frigate-client = "0.8"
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

### Sessions that refresh themselves

Frigate only refreshes a token that comes in its session cookie. With
`TokenTransport::Cookie` the client sends the token that way, and a call made
within `auth.refresh_time` (30 minutes by default) of expiry gets a new token
back. The client switches to it, so `client.token()` always has the latest one
to save:

```rust,ignore
use frigate_client::{Client, TokenTransport};

let frigate = Client::builder("https://frigate.example.com:8971")
    .token(saved)
    .token_transport(TokenTransport::Cookie)
    .build()?;
frigate.stats().await?;
let saved = frigate.token();
```

Add `.login(user, password)` too if the client may sit idle past the session
length. After a password change Frigate won't refresh a cookie token issued
before it, so that token gets a 401 once it's inside the refresh window.
Refreshes only happen on the authenticated port (8971, or a proxy in front of
it), never on 5000.

### Proxies

If the Frigate config sets `proxy.auth_secret`, pass it with `.proxy_auth(...)`.
Every authenticated request on 8971 needs it, even one with a valid token. A
service that reaches Frigate directly with Frigate's own auth turned off can
send the user and role headers from `proxy.header_map` too. Frigate trusts
those as sent, so keep the secret set.

```rust,ignore
use frigate_client::{Client, ProxyAuth};

let frigate = Client::builder("https://nvr.internal:8971")
    .proxy_auth(
        ProxyAuth::new()
            .secret(std::env::var("FRIGATE_PROXY_SECRET")?)
            .user("Remote-User", "nvr-bot")
            .role("Remote-Groups", "viewer"),
    )
    .login(user, password)
    .build()?;
```

Anything else a proxy in front of Frigate wants, like an access service token,
goes in `.header(name, value)`. Both go on every request, the login included.
`build()` refuses a header given twice and names the client sets itself
(`Host`, `Content-Type`, `Content-Length`, `User-Agent`, the connection
headers, and `Authorization` when the client sends a bearer token or basic
auth). Errors name the header but never repeat its value.
If you pass your own reqwest client, give it `redirect::Policy::none()` or a
same-host policy: reqwest's default follows redirects anywhere and only drops
`Authorization` and `Cookie` on the way.

A proxy that wants basic auth needs `Authorization` for itself, so send the
Frigate token as a cookie:

```rust,ignore
let frigate = Client::builder("https://nvr.example.com")
    .basic_auth("proxyuser", Some(proxy_password))
    .login(user, password)
    .token_transport(TokenTransport::Cookie)
    .build()?;
```

In cookie mode a `Cookie` from `.header(...)`, such as a proxy's session
cookie, goes ahead of Frigate's. It can't carry Frigate's cookie itself, and an
`Authorization: Bearer` there is refused, since Frigate would read it before
the cookie. If you pass your own reqwest client with a cookie store, reqwest
only adds its stored cookies to requests where the client sets no `Cookie`.

Players and image loaders fetch URLs from `clip_url`, `snapshot_url` and the
like themselves. `client.request_headers()` gives them the same headers, token
included. It's a copy, and a refresh the player gets back doesn't reach the
client, so take fresh headers after `client.token()` changes.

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

`event_clip`, `review_clip`, `recording_clip` and `export_video` return the `reqwest::Response`
so you can stream it with `bytes_stream()` instead of holding the MP4 in memory.

Everything else is read into memory, up to 64 MiB per response by default. A
bigger body fails with `Error::TooLarge` instead of using up memory, say when
the base URL points at the wrong server. Change it with
`ClientBuilder::max_response_size`, or pass `None` for no cap.

### Exports

Frigate keeps exports as saved MP4s. Starting one returns at once; the file is
written in the background.

```rust
use std::time::Duration;
use frigate_client::{Client, ExportOptions, Timestamp};

async fn last_minute(frigate: &Client) -> frigate_client::Result<()> {
    let end = Timestamp::now();
    let opts = ExportOptions::new().name("Porch");
    let id = frigate
        .start_export("front_door", end.offset(-60.0), end, &opts)
        .await?;
    let export = frigate
        .wait_for_export(&id, Duration::from_secs(1), Duration::from_secs(300))
        .await?;
    let mut mp4 = frigate.export_video(&export).await?;
    while let Some(chunk) = mp4.chunk().await? {
        // write chunk somewhere
    }
    frigate.delete_export(&id).await
}
```

Drop the `wait_for_export` future to cancel it. Renaming and deleting need an
admin. Frigate 0.18 moved timelapse, delete and the export jobs to new
endpoints; the client falls back to the older ones by itself. On Frigate 0.19,
`.stream(ExportStream::Sub)` (or `Main`, `Auto`) on `ExportOptions` or
`BatchExportOptions` picks the recorded stream. Older servers ignore it.

### Export cases

Frigate 0.18 can group exports into cases, start many exports in one call and
delete or move them in bulk.

```rust,ignore
use frigate_client::{BatchExportItem, BatchExportOptions, ExportsQuery};

let res = frigate
    .start_exports(
        &[
            BatchExportItem::new("front_door", t1, t2).name("Arrives"),
            BatchExportItem::new("driveway", t3, t4).name("Leaves"),
        ],
        &BatchExportOptions::new().new_case("Package drop", None),
    )
    .await?;
// wait on each of res.export_ids, then:
let case_id = res.case_id.unwrap();
let zip = frigate.export_case_archive(&case_id).await?; // every finished export, streamed
let mine = frigate.find_exports(&ExportsQuery::new().case_id(&case_id)).await?;
```

`export_cases`, `export_case`, `create_export_case`, `update_export_case` and
`delete_export_case` manage cases, `assign_exports` moves exports in or out of
one, `delete_exports` deletes several at once, `export_jobs` lists queued and
running exports and `export_thumbnail` fetches an export's preview image.
Changing cases, filing exports into an existing case and deleting need an
admin; any user can start a batch into a new case. On older servers the case,
batch and job calls return `Error::Unsupported`. `delete_exports` deletes one
export at a time there, `find_exports` filters on the client and the thumbnail
works as before.

Frigate 0.18.4 answers 500 to `GET /exports/{id}` for an export that is in a
case, because it can't encode the case's dates. `export` and `wait_for_export`
then find the export in the list instead.

## MQTT and websocket

`messages::decode_mqtt` turns a Frigate MQTT message into a typed value. It works
with any MQTT client, for example [rumqttc](https://crates.io/crates/rumqttc):

```rust,ignore
use frigate_client::messages::{decode_mqtt, Message};

match decode_mqtt("frigate", &publish.topic, &publish.payload) {
    Ok(Message::Review(r)) if r.became_alert() => notify(&r.after.camera, &r.after.data.objects),
    Ok(Message::Event(e)) => {
        for zone in e.zones_entered() {
            println!("{} entered {zone}", e.after.label);
        }
    }
    Ok(_) => {}
    // err.is_unhandled_topic() for counts, ON/OFF states and so on
    Err(_) => {}
}
```

Handled topics: `events`, `reviews`, `tracked_object_update`, `triggers` and
`available`. For Frigate's websocket at `/ws`, pass each text frame to
`messages::decode_ws`. No extra dependencies either way.

## What's covered

| Group | Calls |
|---|---|
| System | `version`, `config` (raw JSON), `camera_names`, `stats` |
| Events | `events` (cameras, labels, sub labels, zones, time range, clip/snapshot/in progress/retained, score, sort, paging), `event`, `delete_event`, `set_sub_label`, `set_recognized_license_plate` (Frigate 0.16+), `set_description`, `retain_event` (removed in Frigate 0.19), `create_event`, `end_event`, `timeline` (what happened to an object: seen, entered a zone, stopped, gone) |
| Filter values | `labels`, `sub_labels`, `recognized_license_plates` (Frigate 0.16+) |
| Review | `reviews` (cameras, labels, zones, severity, reviewed, time range), `review`, `review_for_event`, `mark_reviewed`, `mark_unreviewed`, `review_summary` (alert and detection counts for the last 24 hours and per day), `delete_reviews` (admin, also deletes the recordings in them, so their clips stop playing) |
| Recordings | `recordings`, `recordings_summary` (by hour), `recording_days`, `recording_gaps` (Frigate 0.17+), `recording_clip`, `recording_clip_url` |
| Exports | `exports`, `find_exports`, `export`, `start_export` (preview, 25x timelapse, case), `wait_for_export`, `export_job` (Frigate 0.18+), `rename_export`, `delete_export`, `delete_exports`, `export_video`, `export_video_url`, `export_thumbnail`, `export_thumbnail_url` |
| Export cases (Frigate 0.18+) | `export_cases`, `export_case`, `create_export_case`, `update_export_case`, `delete_export_case`, `assign_exports`, `start_exports` (batch), `export_jobs`, `export_case_archive`, `export_case_archive_url` |
| Media | `event_snapshot`, `snapshot_url`, `event_thumbnail`, `event_clip`, `clip_url`, `review_clip`, `latest_frame` |
| Anything else | `get_json`, `request` |

Response types keep fields this version doesn't know about in `extra`, so a new
Frigate release doesn't break decoding. They are `#[non_exhaustive]`, so to
build one for a test, start from `Default::default()` and set the fields. Times
are `Timestamp` (Unix seconds as `f64`, like Frigate) and convert to and from
`SystemTime`.

Review marks are per user. Frigate queues its database writes, so a mark can
take a few seconds to show up in `reviews`.

Unreviewed alerts in the last 24 hours, and the story of one object:

```rust
use frigate_client::{Client, ReviewSummaryQuery, TimelineQuery};

async fn porch(frigate: &Client, event_id: &str) -> frigate_client::Result<()> {
    let s = frigate
        .review_summary(&ReviewSummaryQuery::new().cameras(["front_door"]))
        .await?;
    println!("{} unreviewed alerts", s.last_24_hours.unreviewed_alerts());

    let q = TimelineQuery::new().source_ids([event_id]);
    for t in frigate.timeline(&q).await? {
        println!("{} {} {:?}", t.timestamp, t.class_type, t.data.zones);
    }
    Ok(())
}
```

`delete_reviews` removes the recording segments that overlap the review items
too, from disk, for every user. It needs the admin role. The tracked objects in
those items keep their snapshots, but their clips stop playing, since the
recordings are gone. An item still in progress (`ReviewSegment::in_progress()`,
no end time yet) is deleted without its recordings.

## Other languages

The same client exists in four languages. All four cover the same REST calls: events, review items, recordings,
exports, media, system info and login or proxy auth. They differ in what else they ship.

| Language | Repo | Package | MQTT and websocket decoders | Runtime |
| --- | --- | --- | --- | --- |
| Go | [frigate-client-go](https://github.com/happyx94/frigate-client-go) | [pkg.go.dev](https://pkg.go.dev/github.com/happyx94/frigate-client-go) | Yes | Standard library only, Go 1.22+ |
| TypeScript / JavaScript | [frigate-client-js](https://github.com/happyx94/frigate-client-js) | [npm: `frigate-client`](https://www.npmjs.com/package/frigate-client) | Yes | No dependencies, Node 20+, Deno, Bun, browsers |
| Swift | [frigate-client-swift](https://github.com/happyx94/frigate-client-swift) | [Swift Package Index: `FrigateKit`](https://swiftpackageindex.com/happyx94/frigate-client-swift) | Yes | No dependencies, Apple platforms, Linux, Android |

## License

Apache-2.0
