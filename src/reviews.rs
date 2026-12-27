use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::client::{Client, Query, pairs, push_bool, push_list, seg};
use crate::error::{Error, Result};
use crate::types::{Severity, Timestamp, nullable};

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

    async fn set_reviewed<I: IntoIterator<Item = S>, S: AsRef<str>>(
        &self,
        ids: I,
        reviewed: bool,
    ) -> Result<()> {
        let ids: Vec<String> = ids.into_iter().map(|s| s.as_ref().to_owned()).collect();
        if ids.is_empty() || ids.iter().any(String::is_empty) {
            return Err(Error::Config("no review IDs given, or an empty one".into()));
        }
        let body = json!({ "ids": ids, "reviewed": reviewed });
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
}
