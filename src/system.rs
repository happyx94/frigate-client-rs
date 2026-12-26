use std::collections::BTreeMap;

use reqwest::Method;
use serde::{Deserialize, Serialize};

use crate::client::Client;
use crate::error::Result;
use crate::types::{Timestamp, nullable};

/// The part of `/api/stats` that most tools look at. Everything else is kept in `extra`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Stats {
    /// Service info: uptime, version, storage.
    #[serde(default, deserialize_with = "nullable")]
    pub service: ServiceStats,
    /// Per camera, keyed by camera name.
    #[serde(default, deserialize_with = "nullable")]
    pub cameras: BTreeMap<String, CameraStats>,
    /// Per detector, keyed by detector name.
    #[serde(default, deserialize_with = "nullable")]
    pub detectors: BTreeMap<String, DetectorStats>,
    /// Sum over cameras.
    #[serde(default, deserialize_with = "nullable")]
    pub camera_fps: f64,
    /// Sum over cameras.
    #[serde(default, deserialize_with = "nullable")]
    pub process_fps: f64,
    /// Sum over cameras.
    #[serde(default, deserialize_with = "nullable")]
    pub skipped_fps: f64,
    /// Sum over cameras.
    #[serde(default, deserialize_with = "nullable")]
    pub detection_fps: f64,
    /// Fields not listed above, as Frigate sent them (GPU usage, CPU usage, embeddings, ...).
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// `stats.service`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ServiceStats {
    /// Seconds since Frigate started.
    #[serde(default, deserialize_with = "nullable")]
    pub uptime: f64,
    /// Running version.
    #[serde(default, deserialize_with = "nullable")]
    pub version: String,
    /// Newest release Frigate knows about, or "disabled".
    #[serde(default, deserialize_with = "nullable")]
    pub latest_version: String,
    /// When these stats were collected.
    #[serde(default)]
    pub last_updated: Timestamp,
    /// Keyed by mount path.
    #[serde(default, deserialize_with = "nullable")]
    pub storage: BTreeMap<String, StorageStats>,
    /// Other fields.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// One storage mount. Sizes are in MiB.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct StorageStats {
    /// MiB.
    #[serde(default, deserialize_with = "nullable")]
    pub total: f64,
    /// MiB.
    #[serde(default, deserialize_with = "nullable")]
    pub used: f64,
    /// MiB.
    #[serde(default, deserialize_with = "nullable")]
    pub free: f64,
    /// Filesystem type, such as `ext4` or `tmpfs`.
    #[serde(default, deserialize_with = "nullable")]
    pub mount_type: String,
    /// Fields not listed above, such as `min_shm` on `/dev/shm`.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// One entry of `stats.cameras`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct CameraStats {
    /// Frames per second coming in.
    #[serde(default, deserialize_with = "nullable")]
    pub camera_fps: f64,
    /// Frames per second processed.
    #[serde(default, deserialize_with = "nullable")]
    pub process_fps: f64,
    /// Frames per second skipped.
    #[serde(default, deserialize_with = "nullable")]
    pub skipped_fps: f64,
    /// Detections per second.
    #[serde(default, deserialize_with = "nullable")]
    pub detection_fps: f64,
    /// Whether object detection is on.
    #[serde(default, deserialize_with = "nullable")]
    pub detection_enabled: bool,
    /// Camera process ID.
    #[serde(default)]
    pub pid: Option<i64>,
    /// Capture process ID, null while not capturing.
    #[serde(default)]
    pub capture_pid: Option<i64>,
    /// ffmpeg process ID, null while not running.
    #[serde(default)]
    pub ffmpeg_pid: Option<i64>,
    /// Audio level.
    #[serde(default, deserialize_with = "nullable")]
    pub audio_rms: f64,
    /// Audio level in dBFS.
    #[serde(default, rename = "audio_dBFS", deserialize_with = "nullable")]
    pub audio_dbfs: f64,
    /// Other fields.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// One entry of `stats.detectors`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct DetectorStats {
    /// Milliseconds per inference.
    #[serde(default, deserialize_with = "nullable")]
    pub inference_speed: f64,
    /// Start of the inference running now, or zero.
    #[serde(default)]
    pub detection_start: Timestamp,
    /// Detector process ID.
    #[serde(default)]
    pub pid: Option<i64>,
    /// Other fields.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl Client {
    /// The Frigate version, such as `0.18.4-e078001`.
    pub async fn version(&self) -> Result<String> {
        let body = self
            .request(Method::GET, "/version", &[])
            .await?
            .bytes()
            .await?;
        let s = String::from_utf8_lossy(&body).trim().to_owned();
        // Some versions answer with a JSON string.
        Ok(serde_json::from_str::<String>(&s).unwrap_or(s))
    }

    /// `/api/stats`.
    pub async fn stats(&self) -> Result<Stats> {
        self.get_json("/stats", &[]).await
    }

    /// The running config as JSON. Decode the parts you need into your own types; the full config
    /// has hundreds of fields and changes between releases.
    pub async fn config(&self) -> Result<serde_json::Value> {
        self.get_json("/config", &[]).await
    }

    /// The configured camera names, sorted.
    pub async fn camera_names(&self) -> Result<Vec<String>> {
        #[derive(Deserialize)]
        struct Cfg {
            #[serde(default, deserialize_with = "nullable")]
            cameras: BTreeMap<String, serde::de::IgnoredAny>,
        }
        let cfg: Cfg = self.get_json("/config", &[]).await?;
        Ok(cfg.cameras.into_keys().collect())
    }
}
