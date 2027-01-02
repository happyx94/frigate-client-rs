//! Unofficial async client for the [Frigate](https://frigate.video) NVR HTTP API.
//!
//! Not affiliated with Frigate or its authors.
//!
//! ```no_run
//! use frigate_client::{Client, EventsQuery, SnapshotOptions, Timestamp};
//!
//! # async fn run() -> frigate_client::Result<()> {
//! // Port 5000 needs no auth. On 8971, add .login(user, password).
//! let frigate = Client::builder("http://frigate.local:5000").build()?;
//! println!("Frigate {}", frigate.version().await?);
//!
//! let q = EventsQuery::new()
//!     .labels(["person"])
//!     .after(Timestamp::now().offset(-3600.0))
//!     .has_snapshot(true);
//! for ev in frigate.events(&q).await? {
//!     let jpg = frigate.event_snapshot(&ev.id, &SnapshotOptions::new().crop(true)).await?;
//!     println!("{} {} on {}: {} bytes", ev.id, ev.label, ev.camera, jpg.len());
//! }
//! # Ok(())
//! # }
//! ```
//!
//! What's covered: version, config, camera names, stats; events (list with filters, get, delete,
//! sub label, license plate, description, retain, manual create/end, timeline); labels, sub labels
//! and plates in use; review items (list, get, by event, mark reviewed, daily counts, delete);
//! recordings (segments, hourly summary, days, gaps, clip URL and download); exports
//! (start, wait, list, filter, rename, delete, thumbnail, stream the MP4); export cases and
//! batch exports on Frigate 0.18 (create, rename, assign, delete, zip download); snapshots,
//! thumbnails, clips and the latest frame. Anything else goes through [`Client::get_json`] or
//! [`Client::request`].
//!
//! ## MQTT and websocket messages
//!
//! [`messages`] decodes what Frigate publishes on MQTT and on its `/ws` websocket: events,
//! reviews, tracked object updates (face, plate, classification, GenAI description), triggers and
//! availability. It works with any MQTT or websocket client and needs no extra dependencies.
//!
//! ## Auth
//!
//! Frigate's internal port (5000) has no auth. The main port (8971) wants a JWT: use
//! [`ClientBuilder::login`] to log in on the first 401 and again when the token expires, or
//! [`ClientBuilder::token`] with a token you stored. [`ClientBuilder::basic_auth`] is for a reverse
//! proxy that asks for it.
//!
//! Frigate only refreshes a token that comes in its session cookie. With
//! [`TokenTransport::Cookie`] the client sends it that way and keeps the fresh one Frigate sends
//! back, so a stored token keeps working while it's used. That also leaves `Authorization` free
//! for a proxy's basic auth.
//!
//! When the Frigate config sets `proxy.auth_secret`, pass it with [`ClientBuilder::proxy_auth`].
//! Anything else a proxy in front of Frigate wants goes in [`ClientBuilder::header`].
//! [`Client::request_headers`] gives players and image loaders the same headers the client sends.
//!
//! ## TLS
//!
//! rustls is on by default. Use `default-features = false, features = ["native-tls"]` for the
//! platform TLS library.

#![warn(missing_docs)]

mod client;
mod error;
mod events;
mod export_cases;
mod exports;
mod media;
pub mod messages;
mod recordings;
mod reviews;
mod system;
mod timeline;
mod types;

pub use client::{
    Client, ClientBuilder, DEFAULT_COOKIE_NAME, DEFAULT_MAX_RESPONSE_SIZE, ProxyAuth,
    TokenTransport,
};
pub use error::{Error, Result};
pub use events::{CreateEvent, Event, EventData, EventsQuery};
pub use export_cases::{
    BatchExportItem, BatchExportItemResult, BatchExportOptions, BatchExportResult,
    EXPORTS_UNASSIGNED, ExportCase, ExportCaseUpdate, ExportsQuery, MAX_BATCH_EXPORTS,
};
pub use exports::{Export, ExportJob, ExportOptions, ExportStream};
pub use media::{SnapshotOptions, ThumbnailFormat};
pub use recordings::{Recording, RecordingDay, RecordingGap, RecordingHour};
pub use reviews::{
    ReviewCounts, ReviewData, ReviewSegment, ReviewSummary, ReviewSummaryDay, ReviewSummaryQuery,
    ReviewsQuery,
};
pub use system::{CameraStats, DetectorStats, ServiceStats, Stats, StorageStats};
pub use timeline::{TimelineData, TimelineEntry, TimelineQuery};
pub use types::{Attribute, Severity, Timestamp};

/// The reqwest version this crate is built on, for [`ClientBuilder::http_client`] and streamed
/// responses.
pub use reqwest;
