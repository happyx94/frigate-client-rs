use std::time::Duration;

use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::client::{Client, Query, pairs, push_bool, push_list, seg};
use crate::error::{Error, Result};
use crate::exports::or_unsupported_since;
use crate::types::{Attribute, Timestamp, nullable, sub_label};

/// A tracked object as stored by Frigate and returned by `/api/events`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Event {
    /// Event ID, such as `1734567890.123456-abc123`.
    pub id: String,
    /// Camera name.
    #[serde(default, deserialize_with = "nullable")]
    pub camera: String,
    /// Object label, such as `person`.
    #[serde(default, deserialize_with = "nullable")]
    pub label: String,
    /// Sub label, such as a recognized face or a name you set.
    #[serde(default, deserialize_with = "sub_label")]
    pub sub_label: Option<String>,
    /// When tracking started.
    #[serde(default)]
    pub start_time: Timestamp,
    /// When tracking ended; `None` while the object is still tracked.
    #[serde(default)]
    pub end_time: Option<Timestamp>,
    /// Marked as a false positive.
    #[serde(default, deserialize_with = "nullable")]
    pub false_positive: bool,
    /// Zones the object entered.
    #[serde(default, deserialize_with = "nullable")]
    pub zones: Vec<String>,
    /// Whether a clip is available.
    #[serde(default, deserialize_with = "nullable")]
    pub has_clip: bool,
    /// Whether a snapshot is available.
    #[serde(default, deserialize_with = "nullable")]
    pub has_snapshot: bool,
    /// Kept until deleted by hand.
    #[serde(default, deserialize_with = "nullable")]
    pub retain_indefinitely: bool,
    /// Frigate+ ID, when submitted.
    #[serde(default)]
    pub plus_id: Option<String>,
    /// Hash of the model that made the detection.
    #[serde(default)]
    pub model_hash: Option<String>,
    /// Model type.
    #[serde(default)]
    pub model_type: Option<String>,
    /// Detector type.
    #[serde(default)]
    pub detector_type: Option<String>,
    /// Detection details.
    #[serde(default, deserialize_with = "nullable")]
    pub data: EventData,
    /// Fields not listed above, as Frigate sent them.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl Event {
    /// True while Frigate is still tracking the object.
    pub fn in_progress(&self) -> bool {
        self.end_time.is_none_or(|t| t.is_zero())
    }

    /// How long the object was tracked, or `None` while it is in progress.
    pub fn duration(&self) -> Option<Duration> {
        if self.in_progress() {
            return None;
        }
        let secs = self.end_time?.0 - self.start_time.0;
        Duration::try_from_secs_f64(secs.max(0.0)).ok()
    }
}

/// The `data` object of an [`Event`]. Boxes and regions are `[x, y, width, height]`, relative to the
/// frame (0 to 1).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct EventData {
    /// `object` for detections, `api` for manual events, `audio` for audio events.
    #[serde(default, deserialize_with = "nullable")]
    pub r#type: String,
    /// Object box.
    #[serde(default, deserialize_with = "nullable")]
    pub r#box: Vec<f64>,
    /// Region the detector looked at.
    #[serde(default, deserialize_with = "nullable")]
    pub region: Vec<f64>,
    /// Score of the snapshot frame.
    #[serde(default, deserialize_with = "nullable")]
    pub score: f64,
    /// Best score seen.
    #[serde(default, deserialize_with = "nullable")]
    pub top_score: f64,
    /// Faces, plates and other attributes.
    #[serde(default, deserialize_with = "nullable")]
    pub attributes: Vec<Attribute>,
    /// Score of the sub label.
    #[serde(default)]
    pub sub_label_score: Option<f64>,
    /// License plate text, when recognized.
    #[serde(default)]
    pub recognized_license_plate: Option<String>,
    /// Score of the license plate.
    #[serde(default)]
    pub recognized_license_plate_score: Option<f64>,
    /// Set by Frigate's GenAI feature or [`Client::set_description`].
    #[serde(default)]
    pub description: Option<String>,
    /// Estimated speed, when speed estimation is set up.
    #[serde(default)]
    pub average_estimated_speed: Option<f64>,
    /// Direction of travel in degrees.
    #[serde(default)]
    pub velocity_angle: Option<f64>,
    /// `alert` or `detection`.
    #[serde(default)]
    pub max_severity: Option<String>,
    /// Path points as Frigate sends them.
    #[serde(default)]
    pub path_data: Option<serde_json::Value>,
    /// Fields not listed above.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// Filters for [`Client::events`]. Unset fields are left out of the request.
///
/// ```
/// use frigate_client::{EventsQuery, Timestamp};
///
/// let q = EventsQuery::new()
///     .cameras(["back_yard"])
///     .labels(["person", "dog"])
///     .after(Timestamp::now().offset(-3600.0))
///     .has_snapshot(true)
///     .limit(20);
/// ```
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
#[must_use]
pub struct EventsQuery {
    /// Camera names.
    pub cameras: Vec<String>,
    /// Labels.
    pub labels: Vec<String>,
    /// Sub labels.
    pub sub_labels: Vec<String>,
    /// Zones.
    pub zones: Vec<String>,
    /// Started after.
    pub after: Option<Timestamp>,
    /// Started before.
    pub before: Option<Timestamp>,
    /// Frigate's default is 100.
    pub limit: Option<u32>,
    /// Skip this many.
    pub offset: Option<u32>,
    /// Only events with or without a clip.
    pub has_clip: Option<bool>,
    /// Only events with or without a snapshot.
    pub has_snapshot: Option<bool>,
    /// Only events still in progress, or only finished ones.
    pub in_progress: Option<bool>,
    /// Only retained events.
    #[deprecated(note = "removed in Frigate 0.19; older servers still take it")]
    pub favorites: Option<bool>,
    /// Minimum top score.
    pub min_score: Option<f64>,
    /// Maximum top score.
    pub max_score: Option<f64>,
    /// Passed through, for example `date_desc`, `date_asc`, `score_desc`.
    pub sort: Option<String>,
}

fn strings<I, S>(v: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    v.into_iter().map(Into::into).collect()
}

impl EventsQuery {
    /// An empty query: the newest 100 events.
    pub fn new() -> Self {
        Self::default()
    }
    /// Camera names.
    pub fn cameras<I: IntoIterator<Item = S>, S: Into<String>>(mut self, v: I) -> Self {
        self.cameras = strings(v);
        self
    }
    /// Labels.
    pub fn labels<I: IntoIterator<Item = S>, S: Into<String>>(mut self, v: I) -> Self {
        self.labels = strings(v);
        self
    }
    /// Sub labels.
    pub fn sub_labels<I: IntoIterator<Item = S>, S: Into<String>>(mut self, v: I) -> Self {
        self.sub_labels = strings(v);
        self
    }
    /// Zones.
    pub fn zones<I: IntoIterator<Item = S>, S: Into<String>>(mut self, v: I) -> Self {
        self.zones = strings(v);
        self
    }
    /// Started after.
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
    /// Skip this many.
    pub fn offset(mut self, n: u32) -> Self {
        self.offset = Some(n);
        self
    }
    /// Only events with or without a clip.
    pub fn has_clip(mut self, v: bool) -> Self {
        self.has_clip = Some(v);
        self
    }
    /// Only events with or without a snapshot.
    pub fn has_snapshot(mut self, v: bool) -> Self {
        self.has_snapshot = Some(v);
        self
    }
    /// Only events in progress, or only finished ones.
    pub fn in_progress(mut self, v: bool) -> Self {
        self.in_progress = Some(v);
        self
    }
    /// Only retained events.
    #[deprecated(note = "removed in Frigate 0.19; older servers still take it")]
    #[allow(deprecated)]
    pub fn favorites(mut self, v: bool) -> Self {
        self.favorites = Some(v);
        self
    }
    /// Minimum top score.
    pub fn min_score(mut self, v: f64) -> Self {
        self.min_score = Some(v);
        self
    }
    /// Maximum top score.
    pub fn max_score(mut self, v: f64) -> Self {
        self.max_score = Some(v);
        self
    }
    /// Sort order, such as `date_asc`.
    pub fn sort(mut self, v: impl Into<String>) -> Self {
        self.sort = Some(v.into());
        self
    }

    pub(crate) fn to_query(&self) -> Query {
        let mut q = Query::new();
        push_list(&mut q, "cameras", &self.cameras);
        push_list(&mut q, "labels", &self.labels);
        push_list(&mut q, "sub_labels", &self.sub_labels);
        push_list(&mut q, "zones", &self.zones);
        if let Some(t) = self.after {
            q.push(("after", t.to_string()));
        }
        if let Some(t) = self.before {
            q.push(("before", t.to_string()));
        }
        if let Some(n) = self.limit {
            q.push(("limit", n.to_string()));
        }
        if let Some(n) = self.offset {
            q.push(("offset", n.to_string()));
        }
        push_bool(&mut q, "has_clip", self.has_clip);
        push_bool(&mut q, "has_snapshot", self.has_snapshot);
        push_bool(&mut q, "in_progress", self.in_progress);
        #[allow(deprecated)]
        push_bool(&mut q, "favorites", self.favorites);
        if let Some(v) = self.min_score {
            q.push(("min_score", v.to_string()));
        }
        if let Some(v) = self.max_score {
            q.push(("max_score", v.to_string()));
        }
        // Older versions inline base64 thumbnails unless told not to; 0.18 ignores it.
        q.push(("include_thumbnails", "0".to_owned()));
        if let Some(s) = &self.sort {
            q.push(("sort", s.clone()));
        }
        q
    }
}

/// Options for [`Client::create_event`].
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
#[must_use]
pub struct CreateEvent {
    /// Sub label for the event.
    pub sub_label: Option<String>,
    /// Score, 0 to 1.
    pub score: Option<f64>,
    /// How long the event lasts, rounded up to whole seconds. `None` uses Frigate's default of 30
    /// seconds.
    pub duration: Option<Duration>,
    /// Keep the event open until [`Client::end_event`]. Overrides `duration`.
    pub open: bool,
    /// How much video before now to include, in whole seconds. `None` uses the camera's setting.
    pub pre_capture: Option<Duration>,
    /// Create the event without keeping a recording for it.
    pub skip_recording: bool,
}

impl CreateEvent {
    /// Default options: a 30 second event with a recording.
    pub fn new() -> Self {
        Self::default()
    }
    /// Sub label.
    pub fn sub_label(mut self, v: impl Into<String>) -> Self {
        self.sub_label = Some(v.into());
        self
    }
    /// Score, 0 to 1.
    pub fn score(mut self, v: f64) -> Self {
        self.score = Some(v);
        self
    }
    /// Event length.
    pub fn duration(mut self, d: Duration) -> Self {
        self.duration = Some(d);
        self
    }
    /// Keep the event open until [`Client::end_event`].
    pub fn open(mut self) -> Self {
        self.open = true;
        self
    }
    /// Video to include from before now.
    pub fn pre_capture(mut self, d: Duration) -> Self {
        self.pre_capture = Some(d);
        self
    }
    /// Don't keep a recording.
    pub fn skip_recording(mut self) -> Self {
        self.skip_recording = true;
        self
    }

    fn body(&self) -> serde_json::Value {
        let mut b = json!({ "include_recording": !self.skip_recording });
        if let Some(s) = &self.sub_label {
            b["sub_label"] = json!(s);
        }
        if let Some(s) = self.score {
            b["score"] = json!(s);
        }
        if self.open {
            b["duration"] = serde_json::Value::Null;
        } else if let Some(d) = self.duration.filter(|d| !d.is_zero()) {
            b["duration"] = json!(d.as_secs().saturating_add(u64::from(d.subsec_nanos() > 0)));
        }
        if let Some(d) = self.pre_capture.filter(|d| d.as_secs() > 0) {
            b["pre_capture"] = json!(d.as_secs());
        }
        b
    }
}

const PLATES: &str = "recognized license plates";

/// Frigate rejects plates over 100 characters.
const MAX_PLATE_CHARS: usize = 100;

fn plate_body(plate: &str, score: Option<f64>) -> Result<serde_json::Value> {
    let chars = plate.chars().count();
    if chars > MAX_PLATE_CHARS {
        return Err(Error::Config(format!(
            "a license plate can have at most {MAX_PLATE_CHARS} characters, got {chars}"
        )));
    }
    let in_range = |s: f64| s.is_finite() && s > 0.0 && s <= 1.0;
    if let Some(s) = score.filter(|s| !in_range(*s)) {
        return Err(Error::Config(format!(
            "a license plate score must be above 0 and at most 1, got {s}"
        )));
    }
    let mut body = json!({ "recognizedLicensePlate": plate });
    if let Some(s) = score.filter(|_| !plate.is_empty()) {
        body["recognizedLicensePlateScore"] = json!(s);
    }
    Ok(body)
}

/// Before 0.16 there is no `/api/recognized_license_plates`, so the request lands on the camera
/// stream route `/api/{camera_name}`, which answers 404 `{"message": "Camera not found"}`.
fn plates_route_missing(e: &Error) -> bool {
    matches!(e, Error::Api { status: StatusCode::NOT_FOUND, message: Some(m), .. } if m == "Camera not found")
}

fn plates_unsupported(e: Error) -> Error {
    if plates_route_missing(&e) {
        Error::Unsupported {
            feature: PLATES,
            version: "0.16",
            source: Some(Box::new(e)),
        }
    } else {
        or_unsupported_since(PLATES, "0.16", e)
    }
}

fn split_query(split_joined: bool) -> Vec<(&'static str, &'static str)> {
    if split_joined {
        vec![("split_joined", "1")]
    } else {
        Vec::new()
    }
}

/// Keeps the strings of a JSON list, dropping nulls and anything else.
fn strings_only(v: Option<Vec<serde_json::Value>>) -> Vec<String> {
    v.unwrap_or_default()
        .into_iter()
        .filter_map(|x| match x {
            serde_json::Value::String(s) => Some(s),
            _ => None,
        })
        .collect()
}

impl Client {
    /// Lists tracked objects, newest first unless [`EventsQuery::sort`] says otherwise.
    pub async fn events(&self, q: &EventsQuery) -> Result<Vec<Event>> {
        let list: Option<Vec<Event>> = self.get_json("/events", &pairs(&q.to_query())).await?;
        Ok(list.unwrap_or_default())
    }

    /// One tracked object by ID.
    pub async fn event(&self, id: &str) -> Result<Event> {
        self.get_json(&format!("/events/{}", seg(id)?), &[]).await
    }

    /// Deletes a tracked object and its media.
    pub async fn delete_event(&self, id: &str) -> Result<()> {
        self.action(Method::DELETE, &format!("/events/{}", seg(id)?), None)
            .await
            .map(drop)
    }

    /// Sets the sub label of a tracked object, for example a name from your own face or plate
    /// recognizer. An empty `sub_label` clears it.
    pub async fn set_sub_label(&self, id: &str, sub_label: &str, score: Option<f64>) -> Result<()> {
        let mut body = json!({ "subLabel": sub_label });
        if let Some(s) = score {
            body["subLabelScore"] = json!(s);
        }
        self.action(
            Method::POST,
            &format!("/events/{}/sub_label", seg(id)?),
            Some(&body),
        )
        .await
        .map(drop)
    }

    /// Sets the recognized license plate of a tracked object, with an optional score above 0 and
    /// up to 1. An empty `plate` clears the plate and its score. A score outside that range, or a
    /// plate over 100 characters, gives [`Error::Config`] without a request. Needs the admin role
    /// and Frigate 0.16 or newer ([`Error::Unsupported`] before that). Frigate applies it in the
    /// background, so [`Client::event`] can show the old plate for a moment.
    pub async fn set_recognized_license_plate(
        &self,
        id: &str,
        plate: &str,
        score: Option<f64>,
    ) -> Result<()> {
        let path = format!("/events/{}/recognized_license_plate", seg(id)?);
        let body = plate_body(plate, score)?;
        self.action(Method::POST, &path, Some(&body))
            .await
            .map(drop)
            .map_err(|e| or_unsupported_since(PLATES, "0.16", e))
    }

    /// Labels that have tracked objects, on one camera or on all of them, sorted. For filter
    /// menus. On Frigate 0.18, a camera that isn't configured, or that you can't see, gives a 403.
    pub async fn labels(&self, camera: Option<&str>) -> Result<Vec<String>> {
        let q: Vec<(&str, &str)> = camera
            .filter(|c| !c.is_empty())
            .map(|c| ("camera", c))
            .into_iter()
            .collect();
        Ok(strings_only(self.get_json("/labels", &q).await?))
    }

    /// Sub labels in use, sorted. Frigate stores several names on one object joined, as
    /// `"Alice, Bob"`; with `split_joined` each name is listed on its own instead.
    pub async fn sub_labels(&self, split_joined: bool) -> Result<Vec<String>> {
        let v = self
            .get_json("/sub_labels", &split_query(split_joined))
            .await?;
        Ok(strings_only(v))
    }

    /// Recognized license plates in use, sorted. `split_joined` works as in
    /// [`Client::sub_labels`]. Needs Frigate 0.16 or newer ([`Error::Unsupported`] before that).
    pub async fn recognized_license_plates(&self, split_joined: bool) -> Result<Vec<String>> {
        let v = self
            .get_json("/recognized_license_plates", &split_query(split_joined))
            .await
            .map_err(plates_unsupported)?;
        Ok(strings_only(v))
    }

    /// Replaces the description of a tracked object.
    pub async fn set_description(&self, id: &str, description: &str) -> Result<()> {
        let body = json!({ "description": description });
        self.action(
            Method::POST,
            &format!("/events/{}/description", seg(id)?),
            Some(&body),
        )
        .await
        .map(drop)
    }

    /// Marks a tracked object to be kept forever, or clears the mark.
    #[deprecated(
        note = "removed in Frigate 0.19; 0.18 and older still have it. Export a clip to keep it past retention"
    )]
    pub async fn retain_event(&self, id: &str, retain: bool) -> Result<()> {
        let method = if retain { Method::POST } else { Method::DELETE };
        self.action(method, &format!("/events/{}/retain", seg(id)?), None)
            .await
            .map(drop)
    }

    /// Starts a manual event on a camera, for example from a doorbell button, and returns its ID.
    pub async fn create_event(
        &self,
        camera: &str,
        label: &str,
        opts: &CreateEvent,
    ) -> Result<String> {
        let path = format!("/events/{}/{}/create", seg(camera)?, seg(label)?);
        let v = self.action(Method::POST, &path, Some(&opts.body())).await?;
        v.get("event_id")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| Error::Rejected("create event: no event_id in the response".into()))
    }

    /// Ends a manual event. `None` means now.
    pub async fn end_event(&self, id: &str, end: Option<Timestamp>) -> Result<()> {
        let body = json!({ "end_time": end.map(|t| t.0) });
        self.action(
            Method::PUT,
            &format!("/events/{}/end", seg(id)?),
            Some(&body),
        )
        .await
        .map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query() {
        let q = EventsQuery::new()
            .cameras(["a", "b"])
            .labels(vec!["person".to_string()])
            .after(1.5)
            .limit(10)
            .has_clip(false)
            .min_score(0.7)
            .sort("date_asc")
            .to_query();
        let s: Vec<String> = q.iter().map(|(k, v)| format!("{k}={v}")).collect();
        assert_eq!(
            s,
            [
                "cameras=a,b",
                "labels=person",
                "after=1.5",
                "limit=10",
                "has_clip=0",
                "min_score=0.7",
                "include_thumbnails=0",
                "sort=date_asc"
            ]
        );
    }

    #[test]
    fn create_body() {
        assert_eq!(
            CreateEvent::new().body(),
            json!({"include_recording": true})
        );
        let b = CreateEvent::new()
            .sub_label("ring")
            .score(0.9)
            .duration(Duration::from_millis(1500))
            .pre_capture(Duration::from_secs(5))
            .skip_recording()
            .body();
        assert_eq!(
            b,
            json!({"include_recording": false, "sub_label": "ring", "score": 0.9, "duration": 2, "pre_capture": 5})
        );
        let b = CreateEvent::new()
            .duration(Duration::from_secs(9))
            .open()
            .body();
        assert_eq!(b, json!({"include_recording": true, "duration": null}));
    }

    #[test]
    fn duration() {
        let mut e = Event {
            start_time: Timestamp(10.0),
            ..Default::default()
        };
        assert!(e.in_progress());
        assert_eq!(e.duration(), None);
        e.end_time = Some(Timestamp(0.0));
        assert!(e.in_progress());
        e.end_time = Some(Timestamp(12.5));
        assert_eq!(e.duration(), Some(Duration::from_millis(2500)));
    }

    #[test]
    fn plate_body_score() {
        assert_eq!(
            plate_body("ABC123", Some(0.9)).unwrap(),
            json!({"recognizedLicensePlate": "ABC123", "recognizedLicensePlateScore": 0.9})
        );
        assert_eq!(
            plate_body("ABC123", Some(1.0)).unwrap(),
            json!({"recognizedLicensePlate": "ABC123", "recognizedLicensePlateScore": 1.0})
        );
        assert_eq!(
            plate_body("ABC123", None).unwrap(),
            json!({"recognizedLicensePlate": "ABC123"})
        );
        assert_eq!(
            plate_body("", Some(0.9)).unwrap(),
            json!({"recognizedLicensePlate": ""})
        );
        for bad in [0.0, -0.5, 1.01, f64::NAN, f64::INFINITY] {
            assert!(
                matches!(plate_body("ABC123", Some(bad)), Err(Error::Config(_))),
                "{bad}"
            );
        }
        let long = "Å".repeat(MAX_PLATE_CHARS);
        assert!(plate_body(&long, None).is_ok());
        assert!(matches!(
            plate_body(&format!("{long}1"), None),
            Err(Error::Config(_))
        ));
    }

    #[test]
    fn plates_on_0_15() {
        let e = Error::from_body(
            StatusCode::NOT_FOUND,
            bytes::Bytes::from_static(br#"{"success":false,"message":"Camera not found"}"#),
        );
        assert!(plates_unsupported(e).is_unsupported());
        let e = Error::from_body(
            StatusCode::NOT_FOUND,
            bytes::Bytes::from_static(br#"{"success":false,"message":"Event x not found."}"#),
        );
        assert!(!plates_unsupported(e).is_unsupported());
    }

    #[test]
    fn strings_only_drops_others() {
        let v = vec![json!("a"), json!(null), json!(3), json!("b")];
        assert_eq!(strings_only(Some(v)), ["a", "b"]);
        assert!(strings_only(None).is_empty());
    }
}
