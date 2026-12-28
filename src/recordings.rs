use serde::{Deserialize, Serialize};

use crate::client::{Client, seg};
use crate::error::{Error, Result};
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

/// A time range with no recordings, from [`Client::recording_gaps`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct RecordingGap {
    /// Start of the gap, whole seconds.
    #[serde(default)]
    pub start_time: Timestamp,
    /// End of the gap, whole seconds.
    #[serde(default)]
    pub end_time: Timestamp,
}

impl RecordingGap {
    /// A gap from `start_time` to `end_time`, say for tests.
    pub fn new(start_time: Timestamp, end_time: Timestamp) -> Self {
        RecordingGap {
            start_time,
            end_time,
        }
    }
}

/// Checks a clip range before it goes out.
pub(crate) fn check_clip_range(start: Timestamp, end: Timestamp) -> Result<()> {
    if start.0.is_finite() && end.0.is_finite() && end.0 > start.0 {
        Ok(())
    } else {
        Err(Error::Config(format!(
            "recording clip needs an end after the start, got {start} to {end}"
        )))
    }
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
        let mut list: Vec<Recording> = self
            .get_json::<Option<Vec<Recording>>>(&format!("/{}/recordings", seg(camera)?), &q)
            .await?
            .unwrap_or_default();
        // Some segments send a null heatmap; drop it.
        for r in &mut list {
            if r.extra.get("motion_heatmap").is_some_and(|v| v.is_null()) {
                r.extra.remove("motion_heatmap");
            }
        }
        Ok(list)
    }

    /// Hours with recordings for one camera, grouped by day, days and hours newest first.
    /// `timezone` is an IANA name such as `Europe/Berlin`; `None` means UTC.
    ///
    /// Frigate builds the list one UTC offset at a time, so across a DST change it sends the older
    /// days first and splits the day of the change; this sorts them. The hour repeated when clocks
    /// go back shows up twice, the later one first.
    pub async fn recordings_summary(
        &self,
        camera: &str,
        timezone: Option<&str>,
    ) -> Result<Vec<RecordingDay>> {
        let q = [("timezone", timezone.unwrap_or("utc"))];
        let list: Option<Vec<RecordingDay>> = self
            .get_json(&format!("/{}/recordings/summary", seg(camera)?), &q)
            .await?;
        let mut days = list.unwrap_or_default();
        days.sort_by(|a, b| b.day.cmp(&a.day));
        for d in &mut days {
            // Reversed first so the repeated hour lists the later one first.
            d.hours.reverse();
            d.hours.sort_by(|a, b| b.hour.cmp(&a.hour));
        }
        Ok(days)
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

    /// Time ranges between `after` and `before` where none of `cameras` (any
    /// camera when empty) recorded. Bounds default as in [`Client::recordings`].
    ///
    /// Frigate checks the range in steps of `scale` seconds, rounded down to
    /// whole seconds with a minimum of one; `None`, zero or less uses its
    /// default of 30. Gap edges fall on those steps and are cut to whole
    /// seconds, so the first gap can start just before `after` and the last can
    /// end just before `before`. A long range at a small scale is slow on the
    /// server, so both bounds must be after the Unix epoch and before the year
    /// 10000; anything else, NaN included, fails with [`Error::Config`] before
    /// sending. Needs Frigate 0.17 or newer.
    pub async fn recording_gaps(
        &self,
        cameras: &[&str],
        after: Option<Timestamp>,
        before: Option<Timestamp>,
        scale: Option<f64>,
    ) -> Result<Vec<RecordingGap>> {
        let before = before.unwrap_or_else(Timestamp::now);
        let after = after.unwrap_or(before.offset(-3600.0));
        // Frigate walks the range step by step, so a far-off bound would take forever.
        for t in [after, before] {
            if !crate::exports::in_range(t) {
                return Err(Error::Config(format!(
                    "recording gaps need times after the Unix epoch and before the year 10000, got {after} to {before}"
                )));
            }
        }
        let (a, b) = (after.to_string(), before.to_string());
        let cams = if cameras.is_empty() {
            "all".to_owned()
        } else {
            cameras.join(",")
        };
        let scale = scale
            .filter(|s| s.is_finite() && *s > 0.0)
            .map(|s| (s.floor() as u64).clamp(1, i32::MAX as u64).to_string());
        let mut q = vec![
            ("after", a.as_str()),
            ("before", b.as_str()),
            ("cameras", cams.as_str()),
        ];
        if let Some(s) = &scale {
            q.push(("scale", s.as_str()));
        }
        let list: Option<Vec<RecordingGap>> = self.get_json("/recordings/unavailable", &q).await?;
        Ok(list.unwrap_or_default())
    }

    /// URL of an MP4 of a camera's recordings between two times. `end` should
    /// be after `start`; [`Client::recording_clip`] checks that, this does not.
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
