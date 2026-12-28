use bytes::Bytes;
use reqwest::Method;

use crate::client::{Client, Query, pairs, push_bool, seg};
use crate::error::Result;
use crate::types::Timestamp;

/// Options for [`Client::event_snapshot`] and [`Client::latest_frame`]. Unset fields are left out
/// of the request, so Frigate uses the camera's `snapshots` config for event snapshots (where the
/// bounding box is on by default) and its own defaults for the latest frame.
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
#[must_use]
pub struct SnapshotOptions {
    /// Draw the object box, or turn it off.
    pub bounding_box: Option<bool>,
    /// Draw the timestamp, or turn it off.
    pub timestamp: Option<bool>,
    /// Crop to the object (event snapshots only).
    pub crop: Option<bool>,
    /// Resize to this height in pixels.
    pub height: Option<u32>,
    /// JPEG quality, 1 to 100.
    pub quality: Option<u8>,
}

impl SnapshotOptions {
    /// Nothing set: the camera's config decides.
    pub fn new() -> Self {
        Self::default()
    }
    /// Draw the object box, or not.
    pub fn bounding_box(mut self, on: bool) -> Self {
        self.bounding_box = Some(on);
        self
    }
    /// Draw the timestamp, or not.
    pub fn timestamp(mut self, on: bool) -> Self {
        self.timestamp = Some(on);
        self
    }
    /// Crop to the object, or not.
    pub fn crop(mut self, on: bool) -> Self {
        self.crop = Some(on);
        self
    }
    /// Resize to this height.
    pub fn height(mut self, px: u32) -> Self {
        self.height = Some(px);
        self
    }
    /// JPEG quality, 1 to 100.
    pub fn quality(mut self, q: u8) -> Self {
        self.quality = Some(q);
        self
    }

    fn to_query(&self, crop: bool) -> Query {
        let mut q = Query::new();
        push_bool(&mut q, "bbox", self.bounding_box);
        push_bool(&mut q, "timestamp", self.timestamp);
        if crop {
            push_bool(&mut q, "crop", self.crop);
        }
        if let Some(h) = self.height {
            q.push(("height", h.to_string()));
        }
        if let Some(v) = self.quality {
            q.push(("quality", v.to_string()));
        }
        q
    }
}

/// Image format for [`Client::event_thumbnail`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum ThumbnailFormat {
    /// WebP, what Frigate stores.
    #[default]
    Webp,
    /// JPEG.
    Jpg,
    /// PNG.
    Png,
}

impl ThumbnailFormat {
    fn ext(self) -> &'static str {
        match self {
            ThumbnailFormat::Webp => "webp",
            ThumbnailFormat::Jpg => "jpg",
            ThumbnailFormat::Png => "png",
        }
    }
}

impl Client {
    /// The best JPEG snapshot of a tracked object. Fails with a 404 [`Error::Api`](crate::Error::Api)
    /// when the event has no snapshot.
    pub async fn event_snapshot(&self, id: &str, opts: &SnapshotOptions) -> Result<Bytes> {
        self.get_bytes(
            &format!("/events/{}/snapshot.jpg", seg(id)?),
            &pairs(&opts.to_query(true)),
        )
        .await
    }

    /// URL of an event snapshot, for links in notifications. Viewing it needs the same auth as the
    /// API.
    pub fn snapshot_url(&self, id: &str, opts: &SnapshotOptions) -> Result<String> {
        Ok(self.url(
            &format!("/events/{}/snapshot.jpg", seg(id)?),
            &pairs(&opts.to_query(true)),
        ))
    }

    /// The small thumbnail of a tracked object.
    pub async fn event_thumbnail(&self, id: &str, format: ThumbnailFormat) -> Result<Bytes> {
        self.get_bytes(
            &format!("/events/{}/thumbnail.{}", seg(id)?, format.ext()),
            &[],
        )
        .await
    }

    /// The MP4 clip of a tracked object, as a response to stream with
    /// [`bytes_stream`](reqwest::Response::bytes_stream) or read with
    /// [`bytes`](reqwest::Response::bytes).
    pub async fn event_clip(&self, id: &str) -> Result<reqwest::Response> {
        self.request(Method::GET, &format!("/events/{}/clip.mp4", seg(id)?), &[])
            .await
    }

    /// URL of an event clip.
    pub fn clip_url(&self, id: &str) -> Result<String> {
        Ok(self.url(&format!("/events/{}/clip.mp4", seg(id)?), &[]))
    }

    /// The MP4 clip of a review item, as a response to stream.
    pub async fn review_clip(&self, id: &str) -> Result<reqwest::Response> {
        self.request(Method::GET, &format!("/review/{}/clip.mp4", seg(id)?), &[])
            .await
    }

    /// An MP4 of a camera's recordings between two times, as a response to
    /// stream. Not capped by the response size limit. `end` must be after
    /// `start`, or this fails with [`Error::Config`](crate::Error::Config)
    /// before sending. Frigate answers 400 when nothing was recorded in the
    /// range. The stream is copied without re-encoding, so the clip starts at
    /// the keyframe at or before `start` and can run a little long.
    pub async fn recording_clip(
        &self,
        camera: &str,
        start: Timestamp,
        end: Timestamp,
    ) -> Result<reqwest::Response> {
        crate::recordings::check_clip_range(start, end)?;
        let path = format!("/{}/start/{start}/end/{end}/clip.mp4", seg(camera)?);
        self.request(Method::GET, &path, &[]).await
    }

    /// The most recent JPEG frame from a camera. `crop` is not sent here.
    pub async fn latest_frame(&self, camera: &str, opts: &SnapshotOptions) -> Result<Bytes> {
        self.get_bytes(
            &format!("/{}/latest.jpg", seg(camera)?),
            &pairs(&opts.to_query(false)),
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        let c = Client::new("http://h:5000").unwrap();
        assert_eq!(
            c.snapshot_url(
                "1.5-ab",
                &SnapshotOptions::new()
                    .bounding_box(false)
                    .crop(true)
                    .height(200)
            )
            .unwrap(),
            "http://h:5000/api/events/1.5-ab/snapshot.jpg?bbox=0&crop=1&height=200"
        );
        assert_eq!(
            c.clip_url("x y").unwrap(),
            "http://h:5000/api/events/x%20y/clip.mp4"
        );
        assert!(c.clip_url("..").is_err());
        assert_eq!(
            c.recording_clip_url("cam", Timestamp(10.0), Timestamp(20.5))
                .unwrap(),
            "http://h:5000/api/cam/start/10/end/20.5/clip.mp4"
        );
        assert!(SnapshotOptions::new().crop(true).to_query(false).is_empty());
        assert!(SnapshotOptions::new().to_query(true).is_empty());
    }
}
