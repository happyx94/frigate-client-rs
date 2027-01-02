use std::time::Duration;

use bytes::Bytes;
use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize};

use crate::client::{Client, seg};
use crate::error::{Error, Result};
use crate::types::{Timestamp, nullable};

/// A saved export: an MP4 that Frigate cut from a camera's recordings and keeps until it is deleted.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "ExportWire")]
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
    /// The export case the export is in, if any. Cases need Frigate 0.18. Read from
    /// `export_case`, which Frigate sends as an ID in lists and as the whole case for a single
    /// export (that raw value stays in `extra`), or from `export_case_id`.
    #[serde(rename = "export_case_id", skip_serializing_if = "Option::is_none")]
    pub case_id: Option<String>,
    /// Fields not listed above, such as `export_case` on Frigate 0.18.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// What Frigate sends for an export, before the case is worked out.
#[derive(Deserialize)]
struct ExportWire {
    id: String,
    #[serde(default, deserialize_with = "nullable")]
    camera: String,
    #[serde(default, deserialize_with = "nullable")]
    name: String,
    #[serde(default)]
    date: Timestamp,
    #[serde(default, deserialize_with = "nullable")]
    video_path: String,
    #[serde(default, deserialize_with = "nullable")]
    thumb_path: String,
    #[serde(default, deserialize_with = "nullable")]
    in_progress: bool,
    #[serde(flatten)]
    extra: serde_json::Map<String, serde_json::Value>,
}

impl From<ExportWire> for Export {
    fn from(w: ExportWire) -> Self {
        let mut extra = w.extra;
        let case_id = match extra.remove("export_case_id") {
            Some(serde_json::Value::String(s)) if !s.is_empty() => Some(s),
            _ => case_ref(extra.get("export_case")),
        };
        Export {
            id: w.id,
            camera: w.camera,
            name: w.name,
            date: w.date,
            video_path: w.video_path,
            thumb_path: w.thumb_path,
            in_progress: w.in_progress,
            case_id,
            extra,
        }
    }
}

/// The case ID from `export_case`: a string, or an object with an `id`.
fn case_ref(v: Option<&serde_json::Value>) -> Option<String> {
    let id = match v? {
        serde_json::Value::String(s) => s.as_str(),
        serde_json::Value::Object(m) => m.get("id")?.as_str()?,
        _ => return None,
    };
    (!id.is_empty()).then(|| id.to_owned())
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
    /// The kind of job, `export` for now.
    #[serde(default, deserialize_with = "nullable")]
    pub job_type: String,
    /// The export case the export goes into, if any.
    #[serde(
        rename = "export_case_id",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub case_id: Option<String>,
    /// Start of the range that was asked for.
    #[serde(rename = "request_start_time", default)]
    pub request_start: Timestamp,
    /// End of the range that was asked for.
    #[serde(rename = "request_end_time", default)]
    pub request_end: Timestamp,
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
    /// Put the export in an existing export case. Frigate allows this for admins only. Needs
    /// Frigate 0.18; older servers would drop it, so [`Client::start_export`] returns [`Error::Unsupported`] there instead.
    pub case_id: Option<String>,
    /// The recorded stream to export. Left out of the request when `None`. Needs Frigate 0.19;
    /// older servers ignore it and export the main recordings. Timelapse exports on 0.18 and later
    /// go to the custom export endpoint, which has no stream choice, so it isn't sent there.
    pub stream: Option<ExportStream>,
}

/// The recorded stream an export is cut from, for [`ExportOptions::stream`] and
/// [`BatchExportOptions::stream`](crate::BatchExportOptions::stream). Frigate 0.19 can record a
/// camera's sub stream too, usually kept longer, so a clip can still be exported after the main
/// recordings expired.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ExportStream {
    /// Main where it still exists, sub where it doesn't. Frigate's default.
    Auto,
    /// The main stream only.
    Main,
    /// The sub stream only.
    Sub,
}

impl ExportStream {
    /// The value Frigate takes: `auto`, `main` or `sub`.
    pub fn as_str(self) -> &'static str {
        match self {
            ExportStream::Auto => "auto",
            ExportStream::Main => "main",
            ExportStream::Sub => "sub",
        }
    }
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

    /// Puts the export in an existing export case (Frigate 0.18, admins only).
    pub fn case_id(mut self, id: impl Into<String>) -> Self {
        self.case_id = Some(id.into());
        self
    }

    /// Picks the recorded stream to export (Frigate 0.19).
    pub fn stream(mut self, stream: ExportStream) -> Self {
        self.stream = Some(stream);
        self
    }
}

/// Unix seconds of 10000-01-01T00:00:00Z.
pub(crate) const YEAR_10000: f64 = 253_402_300_800.0;

/// True for a time after the Unix epoch and before the year 10000.
pub(crate) fn in_range(t: Timestamp) -> bool {
    t.0 > 0.0 && t.0 < YEAR_10000
}

pub(crate) fn check_range(start: Timestamp, end: Timestamp) -> Result<()> {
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

/// FastAPI's bare `{"detail": "Not Found"}` for a route the server doesn't have, rather than a
/// 404 Frigate sent about a missing thing. Other 404s, such as an empty or HTML body, stay as
/// they are.
fn missing_route(e: &Error) -> bool {
    matches!(e, Error::Api { status: StatusCode::NOT_FOUND, message: Some(m), .. } if m == "Not Found")
}

fn method_not_allowed(e: &Error) -> bool {
    matches!(
        e,
        Error::Api {
            status: StatusCode::METHOD_NOT_ALLOWED,
            ..
        }
    )
}

/// Turns what an older server answers for a missing 0.18 route (a bare 404, or a 405 where the
/// path collides with an older route) into [`Error::Unsupported`].
pub(crate) fn or_unsupported(feature: &'static str, e: Error) -> Error {
    or_unsupported_since(feature, "0.18", e)
}

/// Like [`or_unsupported`], for a route added in an earlier Frigate version.
pub(crate) fn or_unsupported_since(
    feature: &'static str,
    version: &'static str,
    e: Error,
) -> Error {
    if missing_route(&e) || method_not_allowed(&e) {
        Error::Unsupported {
            feature,
            version,
            source: Some(Box::new(e)),
        }
    } else {
        e
    }
}

/// Checks a list of IDs before it is sent and drops repeats, keeping the order. Frigate compares
/// how many exports it found with how many IDs it got, so a repeated ID would read as unknown.
pub(crate) fn check_ids<'a, S: AsRef<str>>(call: &str, ids: &'a [S]) -> Result<Vec<&'a str>> {
    if ids.is_empty() {
        return Err(Error::Config(format!("{call} needs at least one ID")));
    }
    let mut out: Vec<&str> = Vec::with_capacity(ids.len());
    for id in ids.iter().map(AsRef::as_ref) {
        if id.is_empty() {
            return Err(Error::Config(format!("{call} got an empty ID")));
        }
        if !out.contains(&id) {
            out.push(id);
        }
    }
    Ok(out)
}

/// Resolves `.` and `..` in an absolute path, like Go's `path.Clean`.
fn clean_path(p: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for s in p.split('/') {
        match s {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    format!("/{}", parts.join("/"))
}

/// Maps the thumbnail's path on the Frigate host to the path nginx serves it under:
/// `/media/frigate/clips/export/x.webp` is served at `/clips/export/x.webp`.
fn export_thumb_path(e: &Export) -> Option<String> {
    if let Some(rest) = e.thumb_path.strip_prefix("/media/frigate/") {
        let rest = clean_path(rest);
        if rest.starts_with("/clips/") {
            return Some(rest);
        }
    }
    let base = e.thumb_path.rsplit('/').next().unwrap_or_default();
    if base.is_empty() || base == "." || base == ".." {
        return None;
    }
    Some(format!("/clips/export/{}", seg(base).ok()?))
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
        let list: Option<Vec<Export>> = self.get_json_fresh("/exports", &[]).await?;
        Ok(list.unwrap_or_default())
    }

    /// One export. A missing one is an [`Error::Api`] for which [`Error::is_not_found`] is true.
    pub async fn export(&self, id: &str) -> Result<Export> {
        let err = match self
            .get_json_fresh(&format!("/exports/{}", seg(id)?), &[])
            .await
        {
            Ok(e) => return Ok(e),
            Err(e) => e,
        };
        // Frigate 0.18.4 answers 500 for an export that is in a case, because it can't encode the
        // case's dates. The list has the same fields, so look there before giving up.
        if err.status() == Some(StatusCode::INTERNAL_SERVER_ERROR) {
            if let Ok(list) = self.exports().await {
                if let Some(e) = list.into_iter().find(|e| e.id == id) {
                    return Ok(e);
                }
            }
        }
        Err(err)
    }

    /// The job behind an export that was started recently. Needs Frigate 0.18 or newer; older
    /// servers answer 404.
    pub async fn export_job(&self, id: &str) -> Result<ExportJob> {
        self.get_json_fresh(&format!("/jobs/export/{}", seg(id)?), &[])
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
        if let Some(c) = opts.case_id.as_deref().filter(|c| !c.is_empty()) {
            // Older servers ignore the field and would file the export under no case.
            if matches!(self.version().await, Ok(v) if version_before(&v, 0, 18)) {
                return Err(Error::Unsupported {
                    feature: "export cases",
                    version: "0.18",
                    source: None,
                });
            }
            body.insert("export_case_id".into(), c.into());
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
        if let Some(s) = opts.stream {
            body.insert("stream".into(), s.as_str().into());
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
        self.delete_exports(&[id]).await
    }

    /// Deletes several exports and their files in one call. Needs an admin. On Frigate 0.18 it is
    /// all or nothing: if one ID is unknown (404) or one export is still being written (400), none
    /// are deleted. Older servers have no bulk delete, so each export is deleted in turn and the
    /// first failure stops the rest. Repeated IDs are sent once.
    pub async fn delete_exports<S: AsRef<str>>(&self, ids: &[S]) -> Result<()> {
        let ids = check_ids("delete_exports", ids)?;
        let body = serde_json::json!({ "ids": ids });
        match self
            .action(Method::POST, "/exports/delete", Some(&body))
            .await
        {
            // Before 0.18 each export had its own DELETE.
            Err(e) if method_not_allowed(&e) => {
                for id in ids {
                    self.action(Method::DELETE, &format!("/export/{}", seg(id)?), None)
                        .await?;
                }
                Ok(())
            }
            r => r.map(drop),
        }
    }

    /// URL of an export's thumbnail, a WebP or JPEG image Frigate serves next to the API behind
    /// the same auth. `None` when the export has no thumbnail. Works on older servers too.
    pub fn export_thumbnail_url(&self, export: &Export) -> Option<String> {
        export_thumb_path(export).map(|p| self.root_url(&p))
    }

    /// Downloads an export's thumbnail. Held to
    /// [`max_response_size`](crate::ClientBuilder::max_response_size).
    pub async fn export_thumbnail(&self, export: &Export) -> Result<Bytes> {
        let path = export_thumb_path(export)
            .ok_or_else(|| Error::Config(format!("export {} has no thumbnail", export.id)))?;
        let resp = self
            .send_url(Method::GET, &self.root_url(&path), None, false)
            .await?;
        self.read_body(resp, &Method::GET, &path).await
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
