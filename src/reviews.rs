use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::client::{Client, Query, pairs, push_bool, push_list, seg};
use crate::error::{Error, Result};
use crate::exports::check_ids;
use crate::types::{Severity, Timestamp, count, nullable};

/// A review item: a stretch of activity on one camera that Frigate grouped into an alert or a
/// detection.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ReviewSegment {
    /// Review item ID.
    pub id: String,
    /// Camera name.
    #[serde(default, deserialize_with = "nullable")]
    pub camera: String,
    /// When the activity started.
    #[serde(default)]
    pub start_time: Timestamp,
    /// When it ended; `None` while it is ongoing.
    #[serde(default)]
    pub end_time: Option<Timestamp>,
    /// Alert or detection.
    pub severity: Severity,
    /// Thumbnail path inside the Frigate container.
    #[serde(default, deserialize_with = "nullable")]
    pub thumb_path: String,
    /// What was seen.
    #[serde(default, deserialize_with = "nullable")]
    pub data: ReviewData,
    /// Per user. Only filled in by [`Client::reviews`]; [`Client::review`] and
    /// [`Client::review_for_event`] always leave it false.
    #[serde(default, deserialize_with = "nullable")]
    pub has_been_reviewed: bool,
    /// Fields not listed above.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// An empty detection with no ID, for tests and mocks. The struct is `#[non_exhaustive]`, so this is
/// the way to build one outside the crate: start from `default()` and set the fields you need.
impl Default for ReviewSegment {
    fn default() -> Self {
        ReviewSegment {
            id: String::new(),
            camera: String::new(),
            start_time: Timestamp::default(),
            end_time: None,
            severity: Severity::Detection,
            thumb_path: String::new(),
            data: ReviewData::default(),
            has_been_reviewed: false,
            extra: serde_json::Map::new(),
        }
    }
}

impl ReviewSegment {
    /// True while the activity is still going on.
    pub fn in_progress(&self) -> bool {
        self.end_time.is_none_or(|t| t.is_zero())
    }
}

/// The `data` object of a review item.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ReviewData {
    /// Event IDs of the tracked objects in this item.
    #[serde(default, deserialize_with = "nullable")]
    pub detections: Vec<String>,
    /// Labels.
    #[serde(default, deserialize_with = "nullable")]
    pub objects: Vec<String>,
    /// Labels confirmed by a sub label.
    #[serde(default, deserialize_with = "nullable")]
    pub verified_objects: Vec<String>,
    /// Sub labels.
    #[serde(default, deserialize_with = "nullable")]
    pub sub_labels: Vec<String>,
    /// Zones.
    #[serde(default, deserialize_with = "nullable")]
    pub zones: Vec<String>,
    /// Audio labels.
    #[serde(default, deserialize_with = "nullable")]
    pub audio: Vec<String>,
    /// Time of the thumbnail frame.
    #[serde(default)]
    pub thumb_time: Timestamp,
    /// GenAI review summary, when that Frigate feature is on.
    #[serde(default)]
    pub metadata: Option<serde_json::Value>,
    /// Fields not listed above.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// Filters for [`Client::reviews`]. `before` defaults to now and `after` to 24 hours before
/// `before`, so setting only `before` gives the 24 hours up to it.
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
#[must_use]
pub struct ReviewsQuery {
    /// Camera names.
    pub cameras: Vec<String>,
    /// Labels.
    pub labels: Vec<String>,
    /// Zones.
    pub zones: Vec<String>,
    /// Alerts or detections only.
    pub severity: Option<Severity>,
    /// Only reviewed, or only unreviewed, items.
    pub reviewed: Option<bool>,
    /// Active after.
    pub after: Option<Timestamp>,
    /// Started before.
    pub before: Option<Timestamp>,
    /// At most this many.
    pub limit: Option<u32>,
}

impl ReviewsQuery {
    /// An empty query: the last 24 hours.
    pub fn new() -> Self {
        Self::default()
    }
    /// Camera names.
    pub fn cameras<I: IntoIterator<Item = S>, S: Into<String>>(mut self, v: I) -> Self {
        self.cameras = v.into_iter().map(Into::into).collect();
        self
    }
    /// Labels.
    pub fn labels<I: IntoIterator<Item = S>, S: Into<String>>(mut self, v: I) -> Self {
        self.labels = v.into_iter().map(Into::into).collect();
        self
    }
    /// Zones.
    pub fn zones<I: IntoIterator<Item = S>, S: Into<String>>(mut self, v: I) -> Self {
        self.zones = v.into_iter().map(Into::into).collect();
        self
    }
    /// Alerts or detections only. A value the crate does not know is sent as it is.
    pub fn severity(mut self, s: Severity) -> Self {
        self.severity = Some(s);
        self
    }
    /// Only reviewed, or only unreviewed, items.
    pub fn reviewed(mut self, v: bool) -> Self {
        self.reviewed = Some(v);
        self
    }
    /// Active after.
    pub fn after(mut self, t: impl Into<Timestamp>) -> Self {
        self.after = Some(t.into());
        self
    }
    /// Started before.
    pub fn before(mut self, t: impl Into<Timestamp>) -> Self {
        self.before = Some(t.into());
        self
    }
    /// At most this many.
    pub fn limit(mut self, n: u32) -> Self {
        self.limit = Some(n);
        self
    }

    pub(crate) fn to_query(&self) -> Query {
        let mut q = Query::new();
        push_list(&mut q, "cameras", &self.cameras);
        push_list(&mut q, "labels", &self.labels);
        push_list(&mut q, "zones", &self.zones);
        if let Some(s) = self.severity.as_ref().filter(|s| !s.as_str().is_empty()) {
            q.push(("severity", s.as_str().to_owned()));
        }
        push_bool(&mut q, "reviewed", self.reviewed);
        // Frigate defaults each bound on its own (after = now - 24h), so a lone `before` in the past
        // would match nothing.
        let after = match (self.after, self.before) {
            (None, Some(b)) => Some(b.offset(-86400.0)),
            (a, _) => a,
        };
        if let Some(t) = after {
            q.push(("after", t.to_string()));
        }
        if let Some(t) = self.before {
            q.push(("before", t.to_string()));
        }
        if let Some(n) = self.limit {
            q.push(("limit", n.to_string()));
        }
        q
    }
}

/// Alert and detection counts from [`Client::review_summary`]. The reviewed counts are for the
/// current user.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ReviewCounts {
    /// Alerts the current user marked reviewed.
    #[serde(default, deserialize_with = "count")]
    pub reviewed_alert: u64,
    /// Detections the current user marked reviewed.
    #[serde(default, deserialize_with = "count")]
    pub reviewed_detection: u64,
    /// All alerts.
    #[serde(default, deserialize_with = "count")]
    pub total_alert: u64,
    /// All detections.
    #[serde(default, deserialize_with = "count")]
    pub total_detection: u64,
    /// Fields not listed above.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl ReviewCounts {
    /// Alerts the current user hasn't reviewed yet.
    pub fn unreviewed_alerts(&self) -> u64 {
        self.total_alert.saturating_sub(self.reviewed_alert)
    }

    /// Detections the current user hasn't reviewed yet.
    pub fn unreviewed_detections(&self) -> u64 {
        self.total_detection.saturating_sub(self.reviewed_detection)
    }
}

/// One day of [`Client::review_summary`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ReviewSummaryDay {
    /// `YYYY-MM-DD` in the requested time zone.
    #[serde(default, deserialize_with = "nullable")]
    pub day: String,
    /// Counts for the day.
    #[serde(flatten)]
    pub counts: ReviewCounts,
}

/// Result of [`Client::review_summary`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ReviewSummary {
    /// The last 24 hours, counting back from now.
    #[serde(default)]
    pub last_24_hours: ReviewCounts,
    /// Each day that has review items, newest first.
    #[serde(default)]
    pub days: Vec<ReviewSummaryDay>,
}

/// Filters for [`Client::review_summary`].
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
#[must_use]
pub struct ReviewSummaryQuery {
    /// Camera names. Empty means all cameras.
    pub cameras: Vec<String>,
    /// Labels. Audio labels only count toward `last_24_hours`.
    pub labels: Vec<String>,
    /// Zones. Frigate applies these to `last_24_hours` only, not to the days.
    pub zones: Vec<String>,
    /// IANA time zone such as `Europe/Berlin` for where days begin. `None` means UTC.
    pub timezone: Option<String>,
}

impl ReviewSummaryQuery {
    /// An empty query: all cameras, days in UTC.
    pub fn new() -> Self {
        Self::default()
    }
    /// Camera names.
    pub fn cameras<I: IntoIterator<Item = S>, S: Into<String>>(mut self, v: I) -> Self {
        self.cameras = v.into_iter().map(Into::into).collect();
        self
    }
    /// Labels. Audio labels only count toward `last_24_hours`.
    pub fn labels<I: IntoIterator<Item = S>, S: Into<String>>(mut self, v: I) -> Self {
        self.labels = v.into_iter().map(Into::into).collect();
        self
    }
    /// Zones. Frigate applies these to `last_24_hours` only.
    pub fn zones<I: IntoIterator<Item = S>, S: Into<String>>(mut self, v: I) -> Self {
        self.zones = v.into_iter().map(Into::into).collect();
        self
    }
    /// IANA time zone for the day boundaries.
    pub fn timezone(mut self, tz: impl Into<String>) -> Self {
        self.timezone = Some(tz.into());
        self
    }

    pub(crate) fn to_query(&self) -> Query {
        let mut q = Query::new();
        push_list(&mut q, "cameras", &self.cameras);
        push_list(&mut q, "labels", &self.labels);
        push_list(&mut q, "zones", &self.zones);
        if let Some(tz) = self.timezone.as_ref().filter(|t| !t.is_empty()) {
            q.push(("timezone", tz.clone()));
        }
        q
    }
}

fn is_day_key(k: &str) -> bool {
    let b = k.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

pub(crate) fn decode_summary(
    m: serde_json::Map<String, serde_json::Value>,
) -> Result<ReviewSummary> {
    let decode = |what: &str, v: serde_json::Value| {
        serde_json::from_value::<ReviewCounts>(if v.is_null() { json!({}) } else { v }).map_err(
            |e| Error::Decode {
                context: format!("GET /review/summary {what}"),
                source: e,
            },
        )
    };
    let mut out = ReviewSummary::default();
    for (k, v) in m {
        if k == "last24Hours" {
            out.last_24_hours = decode(&k, v)?;
        } else if is_day_key(&k) {
            let mut counts = decode(&k, v)?;
            counts.extra.remove("day");
            out.days.push(ReviewSummaryDay { day: k, counts });
        }
    }
    out.days.sort_by(|a, b| b.day.cmp(&a.day));
    Ok(out)
}

impl Client {
    /// Lists review items, newest first.
    pub async fn reviews(&self, q: &ReviewsQuery) -> Result<Vec<ReviewSegment>> {
        let list: Option<Vec<ReviewSegment>> =
            self.get_json("/review", &pairs(&q.to_query())).await?;
        Ok(list.unwrap_or_default())
    }

    /// One review item by ID.
    pub async fn review(&self, id: &str) -> Result<ReviewSegment> {
        self.get_json(&format!("/review/{}", seg(id)?), &[]).await
    }

    /// The review item that contains a tracked object.
    pub async fn review_for_event(&self, event_id: &str) -> Result<ReviewSegment> {
        self.get_json(&format!("/review/event/{}", seg(event_id)?), &[])
            .await
    }

    /// Marks review items as reviewed for the current user. Marks are per user. Frigate queues its
    /// database writes, so a mark can take a few seconds to show up in [`Client::reviews`].
    pub async fn mark_reviewed<I: IntoIterator<Item = S>, S: AsRef<str>>(
        &self,
        ids: I,
    ) -> Result<()> {
        self.set_reviewed(ids, true).await
    }

    /// Clears the reviewed mark for the current user.
    pub async fn mark_unreviewed<I: IntoIterator<Item = S>, S: AsRef<str>>(
        &self,
        ids: I,
    ) -> Result<()> {
        self.set_reviewed(ids, false).await
    }

    /// Counts of alerts and detections for the last 24 hours and for each day that has review
    /// items, newest day first. Reviewed counts are for the current user. A camera you can't see,
    /// or one that doesn't exist, gives all zeros and no days.
    pub async fn review_summary(&self, q: &ReviewSummaryQuery) -> Result<ReviewSummary> {
        let m: Option<serde_json::Map<String, serde_json::Value>> = self
            .get_json("/review/summary", &pairs(&q.to_query()))
            .await?;
        decode_summary(m.unwrap_or_default())
    }

    /// Deletes review items **and the recording segments that overlap them**, for every user.
    /// The recordings are gone from disk afterwards, not just hidden. The tracked objects in the
    /// items stay, with their snapshots, but their clips no longer play, since the recordings
    /// behind them are gone. An item still in progress (no end time yet, see
    /// [`ReviewSegment::in_progress`]) is deleted without its recordings. Needs the admin role.
    /// Unknown IDs are ignored, and repeated IDs are sent once.
    pub async fn delete_reviews<I: IntoIterator<Item = S>, S: AsRef<str>>(
        &self,
        ids: I,
    ) -> Result<()> {
        let ids: Vec<String> = ids.into_iter().map(|s| s.as_ref().to_owned()).collect();
        let body = json!({ "ids": check_ids("delete_reviews", ids.as_slice())? });
        self.action(Method::POST, "/reviews/delete", Some(&body))
            .await
            .map(drop)
    }

    async fn set_reviewed<I: IntoIterator<Item = S>, S: AsRef<str>>(
        &self,
        ids: I,
        reviewed: bool,
    ) -> Result<()> {
        let ids: Vec<String> = ids.into_iter().map(|s| s.as_ref().to_owned()).collect();
        let call = if reviewed {
            "mark_reviewed"
        } else {
            "mark_unreviewed"
        };
        let body = json!({ "ids": check_ids(call, ids.as_slice())?, "reviewed": reviewed });
        self.action(Method::POST, "/reviews/viewed", Some(&body))
            .await
            .map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query() {
        let q = ReviewsQuery::new()
            .cameras(["a"])
            .severity(Severity::Alert)
            .reviewed(false)
            .before(Timestamp(2.0))
            .limit(5)
            .to_query();
        let s: Vec<String> = q.iter().map(|(k, v)| format!("{k}={v}")).collect();
        assert_eq!(
            s,
            [
                "cameras=a",
                "severity=alert",
                "reviewed=0",
                "after=-86398",
                "before=2",
                "limit=5"
            ]
        );
        let q = ReviewsQuery::new()
            .severity(Severity::from("new_kind"))
            .to_query();
        assert_eq!(q, [("severity", "new_kind".to_owned())]);
        let q = ReviewsQuery::new().severity(Severity::from("")).to_query();
        assert!(q.is_empty());
    }

    #[test]
    fn summary_query() {
        assert!(ReviewSummaryQuery::new().to_query().is_empty());
        let q = ReviewSummaryQuery::new()
            .cameras(["a", "b"])
            .labels(["person"])
            .zones(["porch"])
            .timezone("Europe/Berlin")
            .to_query();
        let s: Vec<String> = q.iter().map(|(k, v)| format!("{k}={v}")).collect();
        assert_eq!(
            s,
            [
                "cameras=a,b",
                "labels=person",
                "zones=porch",
                "timezone=Europe/Berlin"
            ]
        );
    }

    #[test]
    fn summary_decode() {
        let m = json!({
            "last24Hours": {"reviewed_alert": null, "reviewed_detection": 1, "total_alert": 3.0, "total_detection": "4"},
            "2026-12-01": {"day": "2026-12-01", "reviewed_alert": 0, "reviewed_detection": 0, "total_alert": 1, "total_detection": 2},
            "2026-12-03": {"day": "2026-12-03", "reviewed_alert": 2, "reviewed_detection": 0, "total_alert": 1, "total_detection": 0, "new": true},
            "2026-12-02": null,
            "not-a-day": {"total_alert": 9},
        });
        let serde_json::Value::Object(m) = m else {
            unreachable!()
        };
        let s = decode_summary(m).unwrap();
        assert_eq!(s.last_24_hours.reviewed_alert, 0);
        assert_eq!(s.last_24_hours.total_alert, 3);
        assert_eq!(s.last_24_hours.total_detection, 4);
        assert_eq!(s.last_24_hours.unreviewed_alerts(), 3);
        assert_eq!(s.last_24_hours.unreviewed_detections(), 3);
        let days: Vec<&str> = s.days.iter().map(|d| d.day.as_str()).collect();
        assert_eq!(days, ["2026-12-03", "2026-12-02", "2026-12-01"]);
        assert_eq!(s.days[0].counts.unreviewed_alerts(), 0);
        assert!(s.days[0].counts.extra.contains_key("new"));
        assert!(!s.days[0].counts.extra.contains_key("day"));
        assert_eq!(s.days[1].counts, ReviewCounts::default());
        assert_eq!(s.days[2].counts.total_detection, 2);

        let empty = decode_summary(serde_json::Map::new()).unwrap();
        assert_eq!(empty, ReviewSummary::default());
        assert!(!is_day_key("2026-1-011"));
        assert!(!is_day_key("2026x12-01"));
    }

    #[test]
    fn summary_round_trip() {
        let s = ReviewSummary {
            last_24_hours: ReviewCounts {
                reviewed_alert: 1,
                total_alert: 2,
                ..Default::default()
            },
            days: vec![ReviewSummaryDay {
                day: "2026-12-03".into(),
                counts: ReviewCounts {
                    total_detection: 4,
                    ..Default::default()
                },
            }],
        };
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!(v["last_24_hours"]["total_alert"], 2);
        assert_eq!(v["days"][0]["day"], "2026-12-03");
        assert_eq!(v["days"][0]["total_detection"], 4);
        let back: ReviewSummary = serde_json::from_value(v).unwrap();
        assert_eq!(back, s);
    }
}
