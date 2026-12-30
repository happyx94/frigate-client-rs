use serde::{Deserialize, Serialize};

use crate::client::{Client, Query, pairs, push_list};
use crate::error::Result;
use crate::types::{Timestamp, nullable, sub_label};

/// One entry from [`Client::timeline`]: something that happened to a tracked object or a manual
/// event.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct TimelineEntry {
    /// When it happened.
    #[serde(default)]
    pub timestamp: Timestamp,
    /// Camera name.
    #[serde(default, deserialize_with = "nullable")]
    pub camera: String,
    /// `tracked_object`, `audio`, or `api` for manual events.
    #[serde(default, deserialize_with = "nullable")]
    pub source: String,
    /// The tracked object or event ID.
    #[serde(default, deserialize_with = "nullable")]
    pub source_id: String,
    /// What happened: `visible`, `entered_zone`, `active`, `stationary`, `attribute`, `gone`,
    /// `heard` (audio) or `external` (manual event). Later Frigate versions may add more.
    #[serde(default, deserialize_with = "nullable")]
    pub class_type: String,
    /// Details. Which fields are set depends on `class_type`.
    #[serde(default, deserialize_with = "nullable")]
    pub data: TimelineData,
    /// Fields not listed above.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// The `data` object of a [`TimelineEntry`]. Boxes and regions are `[x, y, width, height]`,
/// relative to the frame (0 to 1).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct TimelineData {
    /// Object label.
    #[serde(default, deserialize_with = "nullable")]
    pub label: String,
    /// Sub label at the time, such as a recognized face.
    #[serde(default, deserialize_with = "sub_label")]
    pub sub_label: Option<String>,
    /// Object box.
    #[serde(default, deserialize_with = "nullable")]
    pub r#box: Vec<f64>,
    /// Region the detector looked at.
    #[serde(default, deserialize_with = "nullable")]
    pub region: Vec<f64>,
    /// Zones the object is in, for `entered_zone`.
    #[serde(default, deserialize_with = "nullable")]
    pub zones: Vec<String>,
    /// The attribute seen, such as `face`, for `attribute`. Empty otherwise.
    #[serde(default, deserialize_with = "nullable")]
    pub attribute: String,
    /// Box of the attribute, for `attribute`.
    #[serde(default, deserialize_with = "nullable")]
    pub attribute_box: Vec<f64>,
    /// Score at the time.
    #[serde(default)]
    pub score: Option<f64>,
    /// Best score so far.
    #[serde(default)]
    pub top_score: Option<f64>,
    /// Fields not listed above.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// Filters for [`Client::timeline`].
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
#[must_use]
pub struct TimelineQuery {
    /// One camera. `None` means all cameras. An unknown camera gives an empty list.
    pub camera: Option<String>,
    /// Tracked object or manual event IDs.
    pub source_ids: Vec<String>,
    /// Frigate's default is 100. Frigate sorts oldest first before it applies this.
    pub limit: Option<u32>,
}

impl TimelineQuery {
    /// An empty query: the oldest 100 entries on all cameras.
    pub fn new() -> Self {
        Self::default()
    }
    /// One camera.
    pub fn camera(mut self, camera: impl Into<String>) -> Self {
        self.camera = Some(camera.into());
        self
    }
    /// Tracked object or manual event IDs.
    pub fn source_ids<I: IntoIterator<Item = S>, S: Into<String>>(mut self, v: I) -> Self {
        self.source_ids = v.into_iter().map(Into::into).collect();
        self
    }
    /// At most this many. 0 leaves it to Frigate.
    pub fn limit(mut self, n: u32) -> Self {
        self.limit = Some(n);
        self
    }

    pub(crate) fn to_query(&self) -> Query {
        let mut q = Query::new();
        if let Some(c) = self.camera.as_ref().filter(|c| !c.is_empty()) {
            q.push(("camera", c.clone()));
        }
        push_list(&mut q, "source_id", &self.source_ids);
        if let Some(n) = self.limit.filter(|n| *n > 0) {
            q.push(("limit", n.to_string()));
        }
        q
    }
}

impl Client {
    /// What happened to tracked objects and manual events, oldest first: seen, entered a zone,
    /// stopped, moved again, got an attribute, gone. Set [`TimelineQuery::source_ids`] for the
    /// story of specific objects. Frigate applies the limit after sorting, so without IDs you get
    /// the oldest entries.
    pub async fn timeline(&self, q: &TimelineQuery) -> Result<Vec<TimelineEntry>> {
        let list: Option<Vec<TimelineEntry>> =
            self.get_json("/timeline", &pairs(&q.to_query())).await?;
        Ok(list.unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn query() {
        assert!(TimelineQuery::new().limit(0).to_query().is_empty());
        let q = TimelineQuery::new()
            .camera("front")
            .source_ids(["1.0-a", "2.0-b"])
            .limit(5)
            .to_query();
        let s: Vec<String> = q.iter().map(|(k, v)| format!("{k}={v}")).collect();
        assert_eq!(s, ["camera=front", "source_id=1.0-a,2.0-b", "limit=5"]);
    }

    #[test]
    fn decode() {
        let e: TimelineEntry = serde_json::from_value(json!({
            "timestamp": 1734567890.5,
            "camera": "front",
            "source": "tracked_object",
            "source_id": "1734567890.5-abc",
            "class_type": "attribute",
            "data": {
                "label": "person",
                "sub_label": ["Alice", 0.9],
                "box": [0.1, 0.2, 0.3, 0.4],
                "region": [0.0, 0.0, 0.5, 0.5],
                "attribute": "face",
                "attribute_box": [0.15, 0.2, 0.05, 0.05],
                "score": 0.8,
                "computed_score": 0.81,
                "top_score": null
            },
            "new_field": 1
        }))
        .unwrap();
        assert_eq!(e.timestamp, Timestamp(1734567890.5));
        assert_eq!(e.class_type, "attribute");
        assert_eq!(e.data.sub_label.as_deref(), Some("Alice"));
        assert_eq!(e.data.attribute, "face");
        assert_eq!(e.data.r#box, [0.1, 0.2, 0.3, 0.4]);
        assert_eq!(e.data.score, Some(0.8));
        assert_eq!(e.data.top_score, None);
        assert!(e.data.extra.contains_key("computed_score"));
        assert!(e.extra.contains_key("new_field"));

        let e: TimelineEntry = serde_json::from_value(json!({
            "timestamp": 2, "camera": "front", "source": "api", "source_id": "x",
            "class_type": "external", "data": {"label": "doorbell", "sub_label": null}
        }))
        .unwrap();
        assert_eq!(e.data.sub_label, None);
        assert!(e.data.zones.is_empty());
    }
}
