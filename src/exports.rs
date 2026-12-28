use std::time::Duration;

use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize};

use crate::client::{Client, seg};
use crate::error::{Error, Result};
use crate::types::{Timestamp, nullable};

/// A saved export: an MP4 that Frigate cut from a camera's recordings and keeps until it is deleted.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Export {
    /// Export ID, such as `front_door_a1b2c3`.
    pub id: String,
    /// Camera name.
    #[serde(default, deserialize_with = "nullable")]
    pub camera: String,
    /// Friendly name shown in Frigate's UI.
    #[serde(default, deserialize_with = "nullable")]
    pub name: String,
    /// Start of the exported range.
    #[serde(default)]
    pub date: Timestamp,
    /// Path of the MP4 on the Frigate host. See [`Client::export_video_url`].
    #[serde(default, deserialize_with = "nullable")]
    pub video_path: String,
    /// Path of the thumbnail on the Frigate host.
    #[serde(default, deserialize_with = "nullable")]
    pub thumb_path: String,
    /// True while Frigate is still writing the file.
    #[serde(default, deserialize_with = "nullable")]
    pub in_progress: bool,
    /// Fields not listed above, such as `export_case` on Frigate 0.18.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// The state of a queued or recent export, from [`Client::export_job`]. Frigate 0.18 added export
/// jobs and keeps finished ones for a short while only.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ExportJob {
    /// Export ID.
    pub id: String,
    /// `queued`, `running`, `success`, `failed` or `cancelled`.
    #[serde(default, deserialize_with = "nullable")]
    pub status: String,
    /// Camera name.
    #[serde(default, deserialize_with = "nullable")]
    pub camera: String,
    /// Friendly name.
    #[serde(default, deserialize_with = "nullable")]
    pub name: String,
    /// When the job started running.
    #[serde(default)]
    pub start_time: Timestamp,
    /// When the job finished.
    #[serde(default)]
    pub end_time: Timestamp,
    /// Why the job failed.
    #[serde(default, deserialize_with = "nullable")]
    pub error_message: String,
    /// What the job is doing now.
    #[serde(default, deserialize_with = "nullable")]
    pub current_step: String,
    /// 0 to 100.
    #[serde(default, deserialize_with = "nullable")]
    pub progress_percent: f64,
    /// Fields not listed above.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// Optional settings for [`Client::start_export`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ExportOptions {
    /// Friendly name shown in Frigate's UI. Frigate picks one when it's `None`.
    pub name: Option<String>,
    /// Export the low resolution preview footage instead of the recordings.
    pub preview: bool,
    /// Speed the export up 25 times. On Frigate 0.18 this uses the custom export endpoint with
    /// Frigate's default timelapse settings; older servers get the `timelapse_25x` playback option.
    pub timelapse: bool,
}

impl ExportOptions {
    /// No name, recordings, real time.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the friendly name.
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Exports the preview footage instead of the recordings.
    pub fn preview(mut self, on: bool) -> Self {
        self.preview = on;
        self
    }

    /// Makes a 25x timelapse.
    pub fn timelapse(mut self, on: bool) -> Self {
        self.timelapse = on;
        self
    }
}

/// Unix seconds of 10000-01-01T00:00:00Z.
pub(crate) const YEAR_10000: f64 = 253_402_300_800.0;

/// True for a time after the Unix epoch and before the year 10000.
pub(crate) fn in_range(t: Timestamp) -> bool {
    t.0 > 0.0 && t.0 < YEAR_10000
}

fn check_range(start: Timestamp, end: Timestamp) -> Result<()> {
    for t in [start, end] {
        if !in_range(t) {
            return Err(Error::Config(format!(
                "export bound {t} is out of range: it must be after the Unix epoch and before the year 10000"
            )));
        }
    }
    if end.0 <= start.0 {
        return Err(Error::Config(format!(
            "export needs an end after the start, got {start} to {end}"
        )));
    }
    Ok(())
}

/// Reports whether a version such as `0.15.2-abc` is older than `major.minor`. False when it
/// doesn't parse.
pub(crate) fn version_before(v: &str, major: u64, minor: u64) -> bool {
    let mut parts = v.splitn(3, '.');
    let (Some(ma), Some(mi)) = (parts.next(), parts.next()) else {
        return false;
    };
    let mi: String = mi.chars().take_while(|c| c.is_ascii_digit()).collect();
    match (ma.trim_start_matches('v').parse::<u64>(), mi.parse::<u64>()) {
        (Ok(ma), Ok(mi)) => ma < major || (ma == major && mi < minor),
        _ => false,
    }
}

/// A 404 that Frigate sent with its own message, as opposed to the framework's bare "Not Found"
/// for a route the server doesn't have.
fn frigate_not_found(e: &Error) -> bool {
    matches!(e, Error::Api { status: StatusCode::NOT_FOUND, message: Some(m), .. } if m != "Not Found")
}

fn export_file_path(e: &Export) -> Result<String> {
    let base = e.video_path.rsplit('/').next().unwrap_or_default();
    if base.is_empty() || base == "." || base == ".." {
        return Err(Error::Config(format!("export {} has no video path", e.id)));
    }
    Ok(format!("/exports/{}", seg(base)?))
}

impl Client {
    /// All exports on cameras the user can see, newest first. Export reads skip the short cache
    /// Frigate keeps for API answers, so they show changes made a moment ago.
    pub async fn exports(&self) -> Result<Vec<Export>> {
        let list: Option<Vec<Export>> = self.get_json_fresh("/exports").await?;
        Ok(list.unwrap_or_default())
    }

    /// One export. A missing one is an [`Error::Api`] for which [`Error::is_not_found`] is true.
    pub async fn export(&self, id: &str) -> Result<Export> {
        self.get_json_fresh(&format!("/exports/{}", seg(id)?)).await
    }

    /// The job behind an export that was started recently. Needs Frigate 0.18 or newer; older
    /// servers answer 404.
    pub async fn export_job(&self, id: &str) -> Result<ExportJob> {
        self.get_json_fresh(&format!("/jobs/export/{}", seg(id)?))
            .await
    }

    /// Asks Frigate to export a camera's footage between `start` and `end` and returns the new
    /// export's ID. Frigate works in whole seconds and does the work in the background; use
    /// [`Client::wait_for_export`] to wait for the file. It answers 400 when nothing was recorded in
    /// the range. Both bounds must be after the Unix epoch and before the year 10000, with `end`
    /// after `start`, or this fails with [`Error::Config`] before sending anything.
    pub async fn start_export(
        &self,
        camera: &str,
        start: Timestamp,
        end: Timestamp,
        opts: &ExportOptions,
    ) -> Result<String> {
        check_range(start, end)?;
        let mut body = serde_json::Map::new();
        let source = if opts.preview {
            "preview"
        } else {
            "recordings"
        };
        body.insert("source".into(), source.into());
        if let Some(n) = opts.name.as_deref().filter(|n| !n.is_empty()) {
            body.insert("name".into(), n.into());
        }
        let tail = format!("/{}/start/{start}/end/{end}", seg(camera)?);
        if opts.timelapse {
            let custom = self
                .start_export_at(&format!("/export/custom{tail}"), &body)
                .await;
            match custom {
                // Before 0.18 there is no custom endpoint and the route itself is missing.
                Err(Error::Api {
                    status: StatusCode::NOT_FOUND,
                    message: Some(ref m),
                    ..
                }) if m == "Not Found" => {
                    body.insert("playback".into(), "timelapse_25x".into());
                }
                other => return other,
            }
        }
        self.start_export_at(&format!("/export{tail}"), &body).await
    }

    async fn start_export_at(
        &self,
        path: &str,
        body: &serde_json::Map<String, serde_json::Value>,
    ) -> Result<String> {
        let v = self
            .action(
                Method::POST,
                path,
                Some(&serde_json::Value::Object(body.clone())),
            )
            .await?;
        v.get("export_id")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| Error::Rejected(format!("POST {path}: no export_id in the response")))
    }

    /// Polls every `interval` until the export is done and returns it, giving up with
    /// [`Error::Timeout`] after `timeout`. A zero `interval` means one second. Drop the future to
    /// cancel. On Frigate 0.18 a failed or cancelled job comes back as [`Error::ExportFailed`];
    /// older servers drop a failed export, so the wait runs until the timeout. On 0.18 an ID with
    /// neither an export nor a job returns the not-found error. Pass [`Duration::MAX`] for no time
    /// limit. Needs a Tokio runtime with the time driver enabled.
    pub async fn wait_for_export(
        &self,
        id: &str,
        interval: Duration,
        timeout: Duration,
    ) -> Result<Export> {
        let interval = if interval.is_zero() {
            Duration::from_secs(1)
        } else {
            interval
        };
        match tokio::time::timeout(timeout, self.poll_export(id, interval)).await {
            Ok(r) => r,
            Err(_) => Err(Error::Timeout(format!(
                "export {id} was not done after {timeout:?}"
            ))),
        }
    }

    async fn poll_export(&self, id: &str, interval: Duration) -> Result<Export> {
        loop {
            match self.export(id).await {
                Ok(e) if !e.in_progress => return Ok(e),
                Ok(_) => {}
                Err(err) if err.is_not_found() => {
                    // A queued export has no row yet. Frigate 0.18 can say whether the job is
                    // still coming.
                    match self.export_job(id).await {
                        Ok(job) if job.status == "failed" || job.status == "cancelled" => {
                            return Err(Error::ExportFailed {
                                id: id.to_owned(),
                                status: job.status,
                                message: job.error_message,
                            });
                        }
                        // Finished, then deleted.
                        Ok(job) if job.status == "success" => return Err(err),
                        Ok(_) => {}
                        // 0.18 knows neither the export nor a job: a wrong ID, or a job that
                        // ended a while ago.
                        Err(e) if frigate_not_found(&e) => return Err(err),
                        Err(e) if e.is_not_found() => {}
                        Err(e) => return Err(e),
                    }
                }
                Err(err) => return Err(err),
            }
            tokio::time::sleep(interval).await;
        }
    }

    /// Changes an export's friendly name. Needs an admin. Frigate 0.15 and older take the name in
    /// the path, which this handles by checking the server version first.
    pub async fn rename_export(&self, id: &str, name: &str) -> Result<()> {
        if name.is_empty() {
            return Err(Error::Config("rename export needs a name".into()));
        }
        let path = format!("/export/{}", seg(id)?);
        let old = matches!(self.version().await, Ok(v) if version_before(&v, 0, 16));
        if old {
            if name.contains('/') {
                return Err(Error::Config(
                    "this Frigate version can't take a / in an export name".into(),
                ));
            }
            self.action(Method::PATCH, &format!("{path}/{}", seg(name)?), None)
                .await?;
        } else {
            let body = serde_json::json!({ "name": name });
            self.action(Method::PATCH, &format!("{path}/rename"), Some(&body))
                .await?;
        }
        Ok(())
    }

    /// Deletes an export and its file. Needs an admin, and Frigate refuses while the export is still
    /// being written.
    pub async fn delete_export(&self, id: &str) -> Result<()> {
        let body = serde_json::json!({ "ids": [id] });
        match self
            .action(Method::POST, "/exports/delete", Some(&body))
            .await
        {
            // Before 0.18 each export had its own DELETE.
            Err(Error::Api {
                status: StatusCode::METHOD_NOT_ALLOWED,
                ..
            }) => {
                self.action(Method::DELETE, &format!("/export/{}", seg(id)?), None)
                    .await?;
                Ok(())
            }
            r => r.map(drop),
        }
    }

    /// URL of an export's MP4. Frigate serves exports next to the API, behind the same auth.
    /// Fails when the export has no video path.
    pub fn export_video_url(&self, export: &Export) -> Result<String> {
        Ok(self.root_url(&export_file_path(export)?))
    }

    /// Streams an export's MP4: read it with [`reqwest::Response::bytes_stream`] or
    /// [`reqwest::Response::chunk`]. It is not held to
    /// [`max_response_size`](crate::ClientBuilder::max_response_size). Wait until the export is
    /// done first, or the file may be cut short.
    pub async fn export_video(&self, export: &Export) -> Result<reqwest::Response> {
        let url = self.export_video_url(export)?;
        self.send_url(Method::GET, &url, None, false).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(version_before("0.15.2-abc", 0, 16));
        assert!(!version_before("0.16.0", 0, 16));
        assert!(!version_before("0.18.4-1a2b", 0, 16));
        assert!(!version_before("1.0", 0, 16));
        assert!(!version_before("dev", 0, 16));
    }

    #[test]
    fn ranges() {
        let s = Timestamp(1_700_000_000.0);
        assert!(check_range(s, s.offset(5.0)).is_ok());
        assert!(check_range(s, s).is_err());
        assert!(check_range(Timestamp(0.0), s).is_err());
        assert!(check_range(Timestamp(-5.0), s).is_err());
        assert!(check_range(s, Timestamp(YEAR_10000)).is_err());
        assert!(check_range(Timestamp(f64::NAN), s).is_err());
        assert!(check_range(s, Timestamp(f64::INFINITY)).is_err());
    }

    #[test]
    fn file_paths() {
        let mut e = Export {
            id: "x".into(),
            video_path: "/media/frigate/exports/front_abc123.mp4".into(),
            ..Default::default()
        };
        assert_eq!(export_file_path(&e).unwrap(), "/exports/front_abc123.mp4");
        e.video_path = String::new();
        assert!(export_file_path(&e).is_err());
        e.video_path = "/media/".into();
        assert!(export_file_path(&e).is_err());
    }
}
