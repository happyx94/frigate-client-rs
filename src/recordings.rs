use serde::{Deserialize, Serialize};

use crate::client::{Client, seg};
use crate::error::Result;
use crate::types::{Timestamp, nullable};

/// One recording segment of a camera.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Recording {
    /// Segment ID.
    pub id: String,
    /// Segment start.
    #[serde(default)]
    pub start_time: Timestamp,
    /// Segment end.
    #[serde(default)]
    pub end_time: Timestamp,
    /// Seconds.
    #[serde(default, deserialize_with = "nullable")]
    pub duration: f64,
    /// MiB.
    #[serde(default, deserialize_with = "nullable")]
    pub segment_size: f64,
    /// Motion in the segment, as Frigate counts it.
    #[serde(default, deserialize_with = "nullable")]
    pub motion: f64,
    /// Tracked objects in the segment.
    #[serde(default, deserialize_with = "nullable")]
    pub objects: f64,
    /// Fields not listed above, such as `motion_heatmap`.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// One day of [`Client::recordings_summary`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct RecordingDay {
    /// `YYYY-MM-DD` in the requested time zone.
    #[serde(default, deserialize_with = "nullable")]
    pub day: String,
    /// Events with a clip that day.
    #[serde(default, deserialize_with = "nullable")]
    pub events: u64,
    /// Hours with recordings, newest first.
    #[serde(default, deserialize_with = "nullable")]
    pub hours: Vec<RecordingHour>,
    /// Fields not listed above.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// One hour of a [`RecordingDay`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct RecordingHour {
    /// `00` to `23`.
    #[serde(default, deserialize_with = "nullable")]
    pub hour: String,
    /// Events with a clip in this hour.
    #[serde(default, deserialize_with = "nullable")]
    pub events: u64,
    /// Sum of segment motion.
    #[serde(default, deserialize_with = "nullable")]
    pub motion: f64,
    /// Sum of segment objects.
    #[serde(default, deserialize_with = "nullable")]
    pub objects: f64,
    /// Seconds recorded.
    #[serde(default, deserialize_with = "nullable")]
    pub duration: f64,
    /// Fields not listed above.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl Client {
    /// Recording segments of one camera between two times. `before` defaults to now and `after` to
    /// one hour before `before`.
    ///
    /// Both bounds are always sent: Frigate's own defaults are fixed when the server starts, so
    /// leaving them out would miss anything recorded since.
    pub async fn recordings(
        &self,
        camera: &str,
        after: Option<Timestamp>,
        before: Option<Timestamp>,
    ) -> Result<Vec<Recording>> {
        let before = before.unwrap_or_else(Timestamp::now);
        let after = after.unwrap_or(before.offset(-3600.0));
        let (a, b) = (after.to_string(), before.to_string());
        let q = [("after", a.as_str()), ("before", b.as_str())];
        let list: Option<Vec<Recording>> = self
            .get_json(&format!("/{}/recordings", seg(camera)?), &q)
            .await?;
        Ok(list.unwrap_or_default())
    }

    /// Hours with recordings for one camera, grouped by day. `timezone` is an IANA name such as
    /// `Europe/Berlin`; `None` means UTC.
    pub async fn recordings_summary(
        &self,
        camera: &str,
        timezone: Option<&str>,
    ) -> Result<Vec<RecordingDay>> {
        let q = [("timezone", timezone.unwrap_or("utc"))];
        let list: Option<Vec<RecordingDay>> = self
            .get_json(&format!("/{}/recordings/summary", seg(camera)?), &q)
            .await?;
        Ok(list.unwrap_or_default())
    }

    /// Days (`YYYY-MM-DD`, oldest first) that have recordings on any of `cameras`, or on any camera
    /// when `cameras` is empty.
    pub async fn recording_days(
        &self,
        cameras: &[&str],
        timezone: Option<&str>,
    ) -> Result<Vec<String>> {
        let cams = if cameras.is_empty() {
            "all".to_owned()
        } else {
            cameras.join(",")
        };
        let q = [
            ("cameras", cams.as_str()),
            ("timezone", timezone.unwrap_or("utc")),
        ];
        let days: Option<std::collections::BTreeMap<String, bool>> =
            self.get_json("/recordings/summary", &q).await?;
        Ok(days
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(d, has)| has.then_some(d))
            .collect())
    }

    /// URL of an MP4 of a camera's recordings between two times.
    pub fn recording_clip_url(
        &self,
        camera: &str,
        start: Timestamp,
        end: Timestamp,
    ) -> Result<String> {
        Ok(self.url(
            &format!("/{}/start/{start}/end/{end}/clip.mp4", seg(camera)?),
            &[],
        ))
    }
}
