//! Decoders for the JSON Frigate publishes on MQTT and on its `/ws` websocket.
//!
//! These work with any MQTT or websocket client: hand over the topic and payload you received.

use std::fmt;

use serde::de::{self, Deserializer, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};

use crate::reviews::ReviewSegment;
use crate::types::{Attribute, Severity, Timestamp, nullable};

/// Frigate's default `mqtt.topic_prefix`.
pub const DEFAULT_TOPIC_PREFIX: &str = "frigate";

/// `frigate/events`: a tracked object changed.
pub const TOPIC_EVENTS: &str = "events";
/// `frigate/reviews`: a review item started, changed or ended.
pub const TOPIC_REVIEWS: &str = "reviews";
/// `frigate/tracked_object_update`: GenAI description, face, plate or classification result.
pub const TOPIC_TRACKED_OBJECT_UPDATE: &str = "tracked_object_update";
/// `frigate/triggers`: a semantic search trigger fired.
pub const TOPIC_TRIGGERS: &str = "triggers";
/// `frigate/available`: `online`, `stopped` or `offline`.
pub const TOPIC_AVAILABLE: &str = "available";

/// Topics with a decoder, without the prefix. The websocket uses the same names.
pub const TOPICS: [&str; 5] = [
    TOPIC_EVENTS,
    TOPIC_REVIEWS,
    TOPIC_TRACKED_OBJECT_UPDATE,
    TOPIC_TRIGGERS,
    TOPIC_AVAILABLE,
];

macro_rules! wire_enum {
    (
        $(#[$meta:meta])*
        $name:ident { $($(#[$vmeta:meta])* $variant:ident => $wire:literal,)+ }
    ) => {
        $(#[$meta])*
        ///
        /// Two values are equal when their wire values are. Build values from strings with `From` to
        /// get the known variants.
        #[derive(Clone, Debug)]
        #[non_exhaustive]
        pub enum $name {
            $($(#[$vmeta])* $variant,)+
            /// A value this version of the crate does not know, kept as Frigate sent it.
            Other(String),
        }

        impl $name {
            /// The value Frigate uses on the wire.
            pub fn as_str(&self) -> &str {
                match self {
                    $($name::$variant => $wire,)+
                    $name::Other(s) => s,
                }
            }

            /// Whether this is a value the crate knows.
            pub fn is_known(&self) -> bool {
                !matches!(self, $name::Other(_))
            }
        }

        impl PartialEq for $name {
            fn eq(&self, other: &Self) -> bool {
                self.as_str() == other.as_str()
            }
        }

        impl Eq for $name {}

        impl std::hash::Hash for $name {
            fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
                self.as_str().hash(h);
            }
        }

        impl From<&str> for $name {
            fn from(s: &str) -> Self {
                match s {
                    $($wire => $name::$variant,)+
                    other => $name::Other(other.to_owned()),
                }
            }
        }

        impl From<String> for $name {
            fn from(s: String) -> Self {
                match s.as_str() {
                    $($wire => $name::$variant,)+
                    _ => $name::Other(s),
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.serialize_str(self.as_str())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                String::deserialize(d).map($name::from)
            }
        }
    };
}

wire_enum! {
    /// The `type` of an events or reviews message.
    MessageType {
        /// The first message for this object or review item.
        New => "new",
        /// Something changed.
        Update => "update",
        /// The last message: the object is gone or the activity ended.
        End => "end",
    }
}

wire_enum! {
    /// The `type` of a [`TrackedObjectUpdate`].
    UpdateType {
        /// A GenAI description.
        Description => "description",
        /// A face recognition attempt.
        Face => "face",
        /// A license plate read.
        Lpr => "lpr",
        /// An object classification result.
        Classification => "classification",
    }
}

wire_enum! {
    /// The `frigate/available` payload.
    Availability {
        /// Frigate is running.
        Online => "online",
        /// Frigate shut down cleanly.
        Stopped => "stopped",
        /// The broker's last will: Frigate went away without saying so.
        Offline => "offline",
    }
}

/// A label with the score it was recognized with, such as a sub label or a license plate.
///
/// Frigate sends these as `["name", score]` and sometimes as a plain string (score 0). `null`, an
/// empty name and `[null, null]` decode as `None` where the field is an `Option<ScoredName>`.
/// Serializes back to `[name, score]`.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct ScoredName {
    /// The name.
    pub name: String,
    /// Recognition score, 0 to 1. 0 when Frigate sent a plain string.
    pub score: f64,
}

impl ScoredName {
    /// A name with a score.
    pub fn new(name: impl Into<String>, score: f64) -> Self {
        ScoredName {
            name: name.into(),
            score,
        }
    }
}

impl fmt::Display for ScoredName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name)
    }
}

impl Serialize for ScoredName {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        (&self.name, self.score).serialize(s)
    }
}

impl<'de> Deserialize<'de> for ScoredName {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = ScoredName;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a name, [name, score] or null")
            }
            fn visit_str<E: de::Error>(self, s: &str) -> Result<ScoredName, E> {
                Ok(ScoredName::new(s, 0.0))
            }
            fn visit_unit<E: de::Error>(self) -> Result<ScoredName, E> {
                Ok(ScoredName::default())
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<ScoredName, A::Error> {
                let name: Option<String> = seq.next_element::<Option<String>>()?.flatten();
                let score: Option<f64> = seq.next_element::<Option<f64>>()?.flatten();
                // Anything after the score is ignored.
                while seq.next_element::<de::IgnoredAny>()?.is_some() {}
                Ok(ScoredName::new(
                    name.unwrap_or_default(),
                    score.unwrap_or(0.0),
                ))
            }
        }
        d.deserialize_any(V)
    }
}

/// `None` for null, an empty name or `[null, null]`.
fn scored_name<'de, D: Deserializer<'de>>(d: D) -> Result<Option<ScoredName>, D::Error> {
    Ok(Option::<ScoredName>::deserialize(d)?.filter(|s| !s.name.is_empty()))
}

/// A `frigate/events` message: one tracked object changed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct EventMessage {
    /// New, update or end.
    pub r#type: MessageType,
    /// The object as it was in the previous message.
    #[serde(default, deserialize_with = "nullable")]
    pub before: TrackedObject,
    /// The object now.
    #[serde(default, deserialize_with = "nullable")]
    pub after: TrackedObject,
}

impl EventMessage {
    /// Zones in `after` that the object was not in `before`, which is what most "person entered
    /// the driveway" rules want.
    pub fn zones_entered(&self) -> Vec<String> {
        let mut seen: std::collections::HashSet<&str> = self
            .before
            .entered_zones
            .iter()
            .map(String::as_str)
            .collect();
        let mut out = Vec::new();
        for z in &self.after.entered_zones {
            if seen.insert(z.as_str()) {
                out.push(z.clone());
            }
        }
        out
    }
}

/// The live state of a tracked object in an [`EventMessage`]. Boxes and regions are in pixels as
/// `[x1, y1, x2, y2]`, unlike the relative boxes in [`EventData`](crate::EventData).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct TrackedObject {
    /// Event ID.
    #[serde(default, deserialize_with = "nullable")]
    pub id: String,
    /// Camera name.
    #[serde(default, deserialize_with = "nullable")]
    pub camera: String,
    /// Time of the frame this state comes from.
    #[serde(default)]
    pub frame_time: Timestamp,
    /// The best frame kept so far.
    #[serde(default)]
    pub snapshot: Option<Snapshot>,
    /// Label, such as `person`.
    #[serde(default, deserialize_with = "nullable")]
    pub label: String,
    /// Sub label, such as a recognized face, with its score.
    #[serde(default, deserialize_with = "scored_name")]
    pub sub_label: Option<ScoredName>,
    /// Best score seen.
    #[serde(default, deserialize_with = "nullable")]
    pub top_score: f64,
    /// True while Frigate thinks it's a false positive.
    #[serde(default, deserialize_with = "nullable")]
    pub false_positive: bool,
    /// When tracking started.
    #[serde(default)]
    pub start_time: Timestamp,
    /// When tracking ended; `None` while it's ongoing.
    #[serde(default)]
    pub end_time: Option<Timestamp>,
    /// Score in this frame.
    #[serde(default, deserialize_with = "nullable")]
    pub score: f64,
    /// Object box in pixels.
    #[serde(default, deserialize_with = "nullable")]
    pub r#box: Vec<f64>,
    /// Box area in pixels.
    #[serde(default, deserialize_with = "nullable")]
    pub area: f64,
    /// Box width over height.
    #[serde(default, deserialize_with = "nullable")]
    pub ratio: f64,
    /// Region the detector looked at, in pixels.
    #[serde(default, deserialize_with = "nullable")]
    pub region: Vec<f64>,
    /// True while the object is moving.
    #[serde(default, deserialize_with = "nullable")]
    pub active: bool,
    /// True once it has stopped moving for a while.
    #[serde(default, deserialize_with = "nullable")]
    pub stationary: bool,
    /// Frames without motion.
    #[serde(default, deserialize_with = "nullable")]
    pub motionless_count: i64,
    /// How many times it went from stationary to moving.
    #[serde(default, deserialize_with = "nullable")]
    pub position_changes: i64,
    /// True while it's in a loitering zone but not past the loitering time yet.
    #[serde(default, deserialize_with = "nullable")]
    pub pending_loitering: bool,
    /// Zones it's in now.
    #[serde(default, deserialize_with = "nullable")]
    pub current_zones: Vec<String>,
    /// Every zone it has been in.
    #[serde(default, deserialize_with = "nullable")]
    pub entered_zones: Vec<String>,
    /// True when a clip is kept.
    #[serde(default, deserialize_with = "nullable")]
    pub has_clip: bool,
    /// True when a snapshot is kept.
    #[serde(default, deserialize_with = "nullable")]
    pub has_snapshot: bool,
    /// Top score per attribute label seen so far, like `face`.
    #[serde(default, deserialize_with = "nullable")]
    pub attributes: std::collections::HashMap<String, f64>,
    /// Attributes in this frame. Boxes are in pixels here.
    #[serde(default, deserialize_with = "nullable")]
    pub current_attributes: Vec<Attribute>,
    /// The highest review severity it reached, when Frigate sends it.
    #[serde(default)]
    pub max_severity: Option<Severity>,
    /// Current speed for objects in a speed zone (mph or km/h).
    #[serde(default, deserialize_with = "nullable")]
    pub current_estimated_speed: f64,
    /// Average speed in speed zones.
    #[serde(default, deserialize_with = "nullable")]
    pub average_estimated_speed: f64,
    /// Direction of travel in degrees.
    #[serde(default, deserialize_with = "nullable")]
    pub velocity_angle: f64,
    /// A plate read on a car. Frigate sends either a plain string next to
    /// `recognized_license_plate_score`, or a `[plate, score]` pair; both land here.
    #[serde(default, deserialize_with = "scored_name")]
    pub recognized_license_plate: Option<ScoredName>,
    /// Plate score, when sent as its own field.
    #[serde(default, deserialize_with = "nullable")]
    pub recognized_license_plate_score: f64,
    /// Fields not listed above.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl TrackedObject {
    /// The license plate score from whichever field Frigate filled in.
    pub fn plate_score(&self) -> f64 {
        match &self.recognized_license_plate {
            Some(p) if p.score > 0.0 => p.score,
            _ => self.recognized_license_plate_score,
        }
    }
}

/// The best frame Frigate has kept for a tracked object so far.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Snapshot {
    /// Time of the frame.
    #[serde(default)]
    pub frame_time: Timestamp,
    /// Object box in pixels.
    #[serde(default, deserialize_with = "nullable")]
    pub r#box: Vec<f64>,
    /// Box area in pixels.
    #[serde(default, deserialize_with = "nullable")]
    pub area: f64,
    /// Region in pixels.
    #[serde(default, deserialize_with = "nullable")]
    pub region: Vec<f64>,
    /// Score of this frame.
    #[serde(default, deserialize_with = "nullable")]
    pub score: f64,
    /// Attributes in this frame.
    #[serde(default, deserialize_with = "nullable")]
    pub attributes: Vec<Attribute>,
    /// Fields not listed above.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// A `frigate/reviews` message: a review item started, changed or ended.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ReviewMessage {
    /// New, update or end.
    pub r#type: MessageType,
    /// The item as it was. Same as `after` on a new message.
    pub before: ReviewSegment,
    /// The item now.
    pub after: ReviewSegment,
}

impl ReviewMessage {
    /// Whether this message raised the item to an alert: a new alert, or a detection that became
    /// one.
    pub fn became_alert(&self) -> bool {
        self.after.severity == Severity::Alert
            && (self.r#type == MessageType::New || self.before.severity != Severity::Alert)
    }
}

/// A `frigate/tracked_object_update` message. Which fields are set depends on `type`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct TrackedObjectUpdate {
    /// Description, face, lpr or classification.
    pub r#type: UpdateType,
    /// Event ID of the tracked object.
    #[serde(default, deserialize_with = "nullable")]
    pub id: String,
    /// Camera name. Not sent with descriptions.
    #[serde(default, deserialize_with = "nullable")]
    pub camera: String,
    /// When the result came in. Zero when not sent.
    #[serde(default)]
    pub timestamp: Timestamp,
    /// Description: the GenAI text.
    #[serde(default)]
    pub description: Option<String>,
    /// Face, lpr: the known person or plate name, `None` when there is no match.
    #[serde(default)]
    pub name: Option<String>,
    /// Face, lpr, classification: the score.
    #[serde(default, deserialize_with = "nullable")]
    pub score: f64,
    /// Lpr: the plate text.
    #[serde(default)]
    pub plate: Option<String>,
    /// Lpr: the plate box in pixels.
    #[serde(default, deserialize_with = "nullable")]
    pub plate_box: Vec<f64>,
    /// Classification: the model name.
    #[serde(default)]
    pub model: Option<String>,
    /// Classification with a sub label model: the result.
    #[serde(default)]
    pub sub_label: Option<String>,
    /// Classification with an attribute model: the result.
    #[serde(default)]
    pub attribute: Option<String>,
    /// Fields not listed above.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// A `frigate/triggers` message from a semantic search trigger.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct TriggerMessage {
    /// Trigger name.
    #[serde(default, deserialize_with = "nullable")]
    pub name: String,
    /// Camera name.
    #[serde(default, deserialize_with = "nullable")]
    pub camera: String,
    /// Event ID of the tracked object that matched.
    #[serde(default, deserialize_with = "nullable")]
    pub event_id: String,
    /// `thumbnail` or `description`.
    #[serde(default, deserialize_with = "nullable")]
    pub r#type: String,
    /// Similarity score.
    #[serde(default, deserialize_with = "nullable")]
    pub score: f64,
    /// Fields not listed above.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// A decoded Frigate message.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Message {
    /// `events`
    Event(Box<EventMessage>),
    /// `reviews`
    Review(Box<ReviewMessage>),
    /// `tracked_object_update`
    TrackedObjectUpdate(Box<TrackedObjectUpdate>),
    /// `triggers`
    Trigger(TriggerMessage),
    /// `available`
    Available(Availability),
}

/// A websocket frame decoded by [`decode_ws`].
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct WsMessage {
    /// The frame's topic, such as `reviews`.
    pub topic: String,
    /// The decoded payload.
    pub message: Message,
}

/// Why a message could not be decoded.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum MessageError {
    /// No decoder for this topic, such as per-camera counts and ON/OFF states, or an MQTT topic
    /// outside the prefix. Those payloads are often plain strings; handle them yourself.
    #[error("frigate: no decoder for topic {topic:?}")]
    UnhandledTopic {
        /// The topic as it came: the full MQTT topic, or the websocket frame's topic.
        topic: String,
        /// The payload. For MQTT, the bytes as received. For the websocket, the inner text when
        /// Frigate sent a JSON string (it usually does), otherwise the payload as JSON text.
        payload: Vec<u8>,
    },
    /// The payload was not the JSON this topic should carry.
    #[error("frigate: decode {topic}: {source}")]
    Decode {
        /// The topic name, without the MQTT prefix.
        topic: String,
        /// The serde error.
        #[source]
        source: serde_json::Error,
    },
    /// The websocket frame was not `{"topic": ..., "payload": ...}`.
    #[error("frigate: bad websocket frame: {0}")]
    BadFrame(String),
}

impl MessageError {
    /// True for [`MessageError::UnhandledTopic`].
    pub fn is_unhandled_topic(&self) -> bool {
        matches!(self, MessageError::UnhandledTopic { .. })
    }
}

/// Decodes a message from Frigate's MQTT broker. `prefix` is the configured `mqtt.topic_prefix`,
/// usually [`DEFAULT_TOPIC_PREFIX`]; a trailing slash is fine.
///
/// ```
/// use frigate_client::messages::{decode_mqtt, Message, DEFAULT_TOPIC_PREFIX};
///
/// let payload = br#"{"name":"car_trigger","camera":"driveway","event_id":"1751565549.853251-b69j73","type":"thumbnail","score":0.85}"#;
/// match decode_mqtt(DEFAULT_TOPIC_PREFIX, "frigate/triggers", payload)? {
///     Message::Trigger(t) => assert_eq!(t.camera, "driveway"),
///     other => panic!("{other:?}"),
/// }
/// # Ok::<(), frigate_client::messages::MessageError>(())
/// ```
pub fn decode_mqtt(prefix: &str, topic: &str, payload: &[u8]) -> Result<Message, MessageError> {
    let prefix = prefix.trim_end_matches('/');
    let name = topic
        .strip_prefix(prefix)
        .and_then(|rest| rest.strip_prefix('/'));
    match name {
        Some(name) if TOPICS.contains(&name) => decode(name, payload),
        _ => Err(MessageError::UnhandledTopic {
            topic: topic.to_owned(),
            payload: payload.to_vec(),
        }),
    }
}

/// Decodes one frame from Frigate's websocket at `/ws`. Frames look like
/// `{"topic": "...", "payload": ...}`, and the payload is usually JSON inside a string; both that
/// and a plain JSON payload work.
///
/// A known topic with a missing or null payload gives [`MessageError::UnhandledTopic`] with an
/// empty payload, and a frame without a `topic` gives [`MessageError::BadFrame`].
///
/// ```
/// use frigate_client::messages::{decode_ws, Message};
///
/// let frame = br#"{"topic":"available","payload":"online"}"#;
/// let m = decode_ws(frame)?;
/// assert_eq!(m.topic, "available");
/// assert!(matches!(m.message, Message::Available(_)));
/// # Ok::<(), frigate_client::messages::MessageError>(())
/// ```
pub fn decode_ws(frame: &[u8]) -> Result<WsMessage, MessageError> {
    #[derive(Deserialize)]
    struct Envelope {
        topic: String,
        #[serde(default)]
        payload: Option<serde_json::Value>,
    }
    let env: Envelope =
        serde_json::from_slice(frame).map_err(|e| MessageError::BadFrame(e.to_string()))?;
    let payload: Vec<u8> = match &env.payload {
        None | Some(serde_json::Value::Null) => Vec::new(),
        Some(serde_json::Value::String(s)) => s.as_bytes().to_vec(),
        Some(v) => serde_json::to_vec(v).map_err(|e| MessageError::BadFrame(e.to_string()))?,
    };
    let known = TOPICS.contains(&env.topic.as_str());
    if !known || matches!(env.payload, None | Some(serde_json::Value::Null)) {
        return Err(MessageError::UnhandledTopic {
            topic: env.topic,
            payload,
        });
    }
    let message = decode(&env.topic, &payload)?;
    Ok(WsMessage {
        topic: env.topic,
        message,
    })
}

fn decode(name: &str, payload: &[u8]) -> Result<Message, MessageError> {
    fn json<'a, T: Deserialize<'a>>(name: &str, payload: &'a [u8]) -> Result<T, MessageError> {
        serde_json::from_slice(payload).map_err(|source| MessageError::Decode {
            topic: name.to_owned(),
            source,
        })
    }
    Ok(match name {
        TOPIC_EVENTS => Message::Event(Box::new(json(name, payload)?)),
        TOPIC_REVIEWS => Message::Review(Box::new(json(name, payload)?)),
        TOPIC_TRACKED_OBJECT_UPDATE => Message::TrackedObjectUpdate(Box::new(json(name, payload)?)),
        TOPIC_TRIGGERS => Message::Trigger(json(name, payload)?),
        TOPIC_AVAILABLE => {
            let s = std::str::from_utf8(payload).map_err(|e| MessageError::Decode {
                topic: name.to_owned(),
                source: de::Error::custom(e),
            })?;
            Message::Available(Availability::from(s.trim()))
        }
        _ => {
            return Err(MessageError::UnhandledTopic {
                topic: name.to_owned(),
                payload: payload.to_vec(),
            });
        }
    })
}
