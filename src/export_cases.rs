use reqwest::Method;
use serde::{Deserialize, Serialize};

use crate::client::{Client, Query, pairs, push_list, seg};
use crate::error::{Error, Result};
use crate::exports::{Export, ExportJob, ExportStream, check_ids, check_range, or_unsupported};
use crate::types::{Timestamp, nullable};

/// A group of exports, for example all the clips about one incident. Frigate 0.18 added cases;
/// on older servers the case calls return [`Error::Unsupported`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ExportCase {
    /// Case ID.
    pub id: String,
    /// Name, up to 100 characters.
    #[serde(default, deserialize_with = "nullable")]
    pub name: String,
    /// Description, empty when there is none.
    #[serde(default, deserialize_with = "nullable")]
    pub description: String,
    /// When the case was made.
    #[serde(default)]
    pub created_at: Timestamp,
    /// When the case last changed.
    #[serde(default)]
    pub updated_at: Timestamp,
    /// Fields not listed above.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// The change [`Client::update_export_case`] makes. Fields left as `None` stay as they are.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
#[must_use]
pub struct ExportCaseUpdate {
    /// New name.
    pub name: Option<String>,
    /// New description. An empty one clears it.
    pub description: Option<String>,
}

impl ExportCaseUpdate {
    /// No change yet.
    pub fn new() -> Self {
        Self::default()
    }
    /// Sets a new name.
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }
    /// Sets a new description.
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }
}

/// The [`ExportsQuery::case_id`] that matches exports in no case.
pub const EXPORTS_UNASSIGNED: &str = "unassigned";

/// Narrows [`Client::find_exports`]. An empty query matches every export.
///
/// ```
/// use frigate_client::{ExportsQuery, Timestamp};
///
/// let q = ExportsQuery::new()
///     .case_id("a1b2c3")
///     .cameras(["front_door"])
///     .after(Timestamp::now().offset(-86400.0));
/// ```
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
#[must_use]
pub struct ExportsQuery {
    /// Keep the exports in one case, or in none with [`EXPORTS_UNASSIGNED`].
    pub case_id: Option<String>,
    /// Camera names.
    pub cameras: Vec<String>,
    /// The exported range starts at or after this.
    pub after: Option<Timestamp>,
    /// The exported range starts at or before this.
    pub before: Option<Timestamp>,
}

impl ExportsQuery {
    /// An empty query.
    pub fn new() -> Self {
        Self::default()
    }
    /// Only exports in this case.
    pub fn case_id(mut self, id: impl Into<String>) -> Self {
        self.case_id = Some(id.into());
        self
    }
    /// Only exports in no case.
    pub fn unassigned(mut self) -> Self {
        self.case_id = Some(EXPORTS_UNASSIGNED.into());
        self
    }
    /// Only exports from these cameras.
    pub fn cameras<I: IntoIterator<Item = S>, S: Into<String>>(mut self, v: I) -> Self {
        self.cameras = v.into_iter().map(Into::into).collect();
        self
    }
    /// The exported range starts at or after `t`.
    pub fn after(mut self, t: impl Into<Timestamp>) -> Self {
        self.after = Some(t.into());
        self
    }
    /// The exported range starts at or before `t`.
    pub fn before(mut self, t: impl Into<Timestamp>) -> Self {
        self.before = Some(t.into());
        self
    }

    fn to_query(&self) -> Query {
        let mut q = Query::new();
        if let Some(c) = self.case_id.as_deref().filter(|c| !c.is_empty()) {
            q.push(("export_case_id", c.to_owned()));
        }
        push_list(&mut q, "cameras", &self.cameras);
        if let Some(t) = self.after {
            q.push(("start_date", t.to_string()));
        }
        if let Some(t) = self.before {
            q.push(("end_date", t.to_string()));
        }
        q
    }

    /// The same filter, run here for servers that ignore the query.
    fn matches(&self, e: &Export) -> bool {
        match self.case_id.as_deref().filter(|c| !c.is_empty()) {
            Some(EXPORTS_UNASSIGNED) if e.case_id.is_some() => return false,
            Some(EXPORTS_UNASSIGNED) | None => {}
            Some(c) if e.case_id.as_deref() != Some(c) => return false,
            Some(_) => {}
        }
        if self.after.is_some_and(|t| e.date < t) || self.before.is_some_and(|t| e.date > t) {
            return false;
        }
        self.cameras.is_empty() || self.cameras.contains(&e.camera)
    }
}

/// The most items Frigate takes in one [`Client::start_exports`] call.
pub const MAX_BATCH_EXPORTS: usize = 50;

/// One export in a [`Client::start_exports`] call.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
#[must_use]
pub struct BatchExportItem {
    /// Camera name.
    pub camera: String,
    /// Start of the range.
    pub start: Timestamp,
    /// End of the range.
    pub end: Timestamp,
    /// Friendly name. Frigate picks one when it's `None`.
    pub name: Option<String>,
    /// Any string of yours, up to 128 characters, sent back in the item's result.
    pub client_item_id: Option<String>,
}

impl BatchExportItem {
    /// An export of `camera` between `start` and `end`.
    pub fn new(camera: impl Into<String>, start: Timestamp, end: Timestamp) -> Self {
        BatchExportItem {
            camera: camera.into(),
            start,
            end,
            ..Default::default()
        }
    }
    /// Sets the friendly name.
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }
    /// Sets your own ID for the item.
    pub fn client_item_id(mut self, id: impl Into<String>) -> Self {
        self.client_item_id = Some(id.into());
        self
    }
}

/// Which case a [`Client::start_exports`] batch goes into. With neither set the exports belong to
/// no case.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
#[must_use]
pub struct BatchExportOptions {
    /// Add the exports to an existing case. Frigate allows this for admins only. It wins over
    /// `new_case_name`.
    pub case_id: Option<String>,
    /// Make a new case for the batch. Any user who can see the cameras can do this. Frigate drops
    /// the new case again if no export could be queued.
    pub new_case_name: Option<String>,
    /// Description of the new case.
    pub new_case_description: Option<String>,
    /// The recorded stream for every item in the batch. Left out of the request when `None`.
    /// Needs Frigate 0.19; 0.18 ignores it and exports the main recordings.
    pub stream: Option<ExportStream>,
}

impl BatchExportOptions {
    /// No case.
    pub fn new() -> Self {
        Self::default()
    }
    /// Adds the exports to an existing case. Frigate allows this for admins only.
    pub fn case_id(mut self, id: impl Into<String>) -> Self {
        self.case_id = Some(id.into());
        self
    }
    /// Makes a new case for the batch.
    pub fn new_case(mut self, name: impl Into<String>, description: Option<&str>) -> Self {
        self.new_case_name = Some(name.into());
        self.new_case_description = description.map(str::to_owned);
        self
    }
    /// Picks the recorded stream for the whole batch (Frigate 0.19).
    pub fn stream(mut self, stream: ExportStream) -> Self {
        self.stream = Some(stream);
        self
    }
}

/// Frigate's answer to [`Client::start_exports`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct BatchExportResult {
    /// The case the batch went into, if any.
    #[serde(rename = "export_case_id", default)]
    pub case_id: Option<String>,
    /// The exports that were queued.
    #[serde(default, deserialize_with = "nullable")]
    pub export_ids: Vec<String>,
    /// One per item, in request order.
    #[serde(default, deserialize_with = "nullable")]
    pub results: Vec<BatchExportItemResult>,
}

/// The result for one item of a batch.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct BatchExportItemResult {
    /// Camera name.
    #[serde(default, deserialize_with = "nullable")]
    pub camera: String,
    /// The new export's ID, when it was queued.
    #[serde(default)]
    pub export_id: Option<String>,
    /// True when the export was queued.
    #[serde(default, deserialize_with = "nullable")]
    pub success: bool,
    /// Job status, such as `queued`.
    #[serde(default)]
    pub status: Option<String>,
    /// Why the item failed.
    #[serde(default)]
    pub error: Option<String>,
    /// Position of the item in the request.
    #[serde(default, deserialize_with = "nullable")]
    pub item_index: usize,
    /// The ID you gave the item.
    #[serde(default)]
    pub client_item_id: Option<String>,
}

fn case_path(id: &str) -> Result<String> {
    Ok(format!("/cases/{}", seg(id)?))
}

const CASES: &str = "export cases";

impl Client {
    /// Lists the exports that match `q`, newest first. Frigate 0.18 filters on the server; older
    /// servers send every export and the filter runs here, so the answer is the same either way.
    pub async fn find_exports(&self, q: &ExportsQuery) -> Result<Vec<Export>> {
        let list: Option<Vec<Export>> = self
            .get_json_fresh("/exports", &pairs(&q.to_query()))
            .await?;
        let mut list = list.unwrap_or_default();
        list.retain(|e| q.matches(e));
        Ok(list)
    }

    /// All export cases, newest first.
    pub async fn export_cases(&self) -> Result<Vec<ExportCase>> {
        let list: Option<Vec<ExportCase>> = self
            .get_json_fresh("/cases", &[])
            .await
            .map_err(|e| or_unsupported(CASES, e))?;
        Ok(list.unwrap_or_default())
    }

    /// One export case. A missing one is an [`Error::Api`] for which [`Error::is_not_found`] is
    /// true.
    pub async fn export_case(&self, id: &str) -> Result<ExportCase> {
        self.get_json_fresh(&case_path(id)?, &[])
            .await
            .map_err(|e| or_unsupported(CASES, e))
    }

    /// Makes a new export case and returns it. Needs an admin. Frigate caps the name at 100
    /// characters.
    pub async fn create_export_case(
        &self,
        name: &str,
        description: Option<&str>,
    ) -> Result<ExportCase> {
        if name.is_empty() {
            return Err(Error::Config("create_export_case needs a name".into()));
        }
        let mut body = serde_json::json!({ "name": name });
        if let Some(d) = description.filter(|d| !d.is_empty()) {
            body["description"] = d.into();
        }
        self.send_json(Method::POST, "/cases", &[], Some(&body))
            .await
            .map_err(|e| or_unsupported(CASES, e))
    }

    /// Changes a case's name, description or both. Needs an admin.
    pub async fn update_export_case(&self, id: &str, update: &ExportCaseUpdate) -> Result<()> {
        let path = case_path(id)?;
        let mut body = serde_json::Map::new();
        match update.name.as_deref() {
            Some("") => {
                return Err(Error::Config(
                    "update_export_case can't set an empty name".into(),
                ));
            }
            Some(n) => {
                body.insert("name".into(), n.into());
            }
            None => {}
        }
        if let Some(d) = &update.description {
            body.insert("description".into(), d.as_str().into());
        }
        if body.is_empty() {
            return Err(Error::Config(
                "update_export_case has nothing to change".into(),
            ));
        }
        self.action(Method::PATCH, &path, Some(&serde_json::Value::Object(body)))
            .await
            .map(drop)
            .map_err(|e| or_unsupported(CASES, e))
    }

    /// Deletes a case. Needs an admin. With `delete_exports` false its exports stay and belong to
    /// no case; with true they are deleted too, along with any of its exports still queued.
    pub async fn delete_export_case(&self, id: &str, delete_exports: bool) -> Result<()> {
        let path = case_path(id)?;
        let query: &[(&str, &str)] = if delete_exports {
            &[("delete_exports", "true")]
        } else {
            &[]
        };
        let v: serde_json::Value = self
            .send_json(Method::DELETE, &path, query, None)
            .await
            .map_err(|e| or_unsupported(CASES, e))?;
        if v.get("success").and_then(serde_json::Value::as_bool) == Some(false) {
            let msg = v.get("message").and_then(serde_json::Value::as_str);
            return Err(Error::Rejected(msg.unwrap_or("request failed").to_owned()));
        }
        Ok(())
    }

    /// Moves exports into a case, or out of any case with `None`. Needs an admin and is all or
    /// nothing: an unknown export or case is a 404 and nothing changes. Repeated IDs are sent
    /// once.
    pub async fn assign_exports<S: AsRef<str>>(
        &self,
        case_id: Option<&str>,
        ids: &[S],
    ) -> Result<()> {
        let ids = check_ids("assign_exports", ids)?;
        let case_id = case_id.filter(|c| !c.is_empty());
        let body = serde_json::json!({ "ids": ids, "export_case_id": case_id });
        self.action(Method::POST, "/exports/reassign", Some(&body))
            .await
            .map(drop)
            .map_err(|e| or_unsupported(CASES, e))
    }

    /// The exports that are queued or running on cameras the user can see.
    pub async fn export_jobs(&self) -> Result<Vec<ExportJob>> {
        let list: Option<Vec<ExportJob>> = self
            .get_json_fresh("/jobs/export", &[])
            .await
            .map_err(|e| or_unsupported("export jobs", e))?;
        Ok(list.unwrap_or_default())
    }

    /// Queues up to [`MAX_BATCH_EXPORTS`] exports in one call, each with its own camera and range,
    /// and can file them all in one case. Items Frigate can't export, such as a range with no
    /// recordings, fail on their own and the rest go ahead; see each item's result. Frigate
    /// answers 400 when no item could be queued and 503 when its export queue has no room for the
    /// whole batch. Use [`Client::wait_for_export`] on each ID. Each item needs a camera and
    /// bounds after the Unix epoch and before the year 10000, with the end after the start, or
    /// this fails with [`Error::Config`] before sending anything. Filing into an existing case
    /// needs an admin; any user who can see the cameras can make a new one. Needs Frigate 0.18.
    pub async fn start_exports(
        &self,
        items: &[BatchExportItem],
        opts: &BatchExportOptions,
    ) -> Result<BatchExportResult> {
        if items.is_empty() || items.len() > MAX_BATCH_EXPORTS {
            return Err(Error::Config(format!(
                "start_exports takes 1 to {MAX_BATCH_EXPORTS} items, got {}",
                items.len()
            )));
        }
        let mut wire = Vec::with_capacity(items.len());
        for (i, it) in items.iter().enumerate() {
            if it.camera.is_empty() {
                return Err(Error::Config(format!(
                    "start_exports item {i} has no camera"
                )));
            }
            check_range(it.start, it.end).map_err(|e| match e {
                Error::Config(m) => Error::Config(format!("start_exports item {i}: {m}")),
                other => other,
            })?;
            let mut item = serde_json::json!({
                "camera": it.camera,
                "start_time": it.start,
                "end_time": it.end,
            });
            if let Some(n) = it.name.as_deref().filter(|n| !n.is_empty()) {
                item["friendly_name"] = n.into();
            }
            if let Some(c) = it.client_item_id.as_deref().filter(|c| !c.is_empty()) {
                item["client_item_id"] = c.into();
            }
            wire.push(item);
        }
        let mut body = serde_json::json!({ "items": wire });
        let nonempty = |s: &Option<String>| s.clone().filter(|s| !s.is_empty());
        if let Some(c) = nonempty(&opts.case_id) {
            body["export_case_id"] = c.into();
        } else if let Some(n) = nonempty(&opts.new_case_name) {
            body["new_case_name"] = n.into();
            if let Some(d) = nonempty(&opts.new_case_description) {
                body["new_case_description"] = d.into();
            }
        }
        if let Some(s) = opts.stream {
            body["stream"] = s.as_str().into();
        }
        self.send_json(Method::POST, "/exports/batch", &[], Some(&body))
            .await
            .map_err(|e| or_unsupported("batch exports", e))
    }

    /// URL of a zip holding every finished export in a case.
    pub fn export_case_archive_url(&self, id: &str) -> Result<String> {
        Ok(self.url(&format!("{}/download", case_path(id)?), &[]))
    }

    /// Streams a zip holding every finished export in a case that the user can see: read it with
    /// [`reqwest::Response::bytes_stream`] or [`reqwest::Response::chunk`]. It is not held to
    /// [`max_response_size`](crate::ClientBuilder::max_response_size). A case with no finished
    /// exports is a 404.
    pub async fn export_case_archive(&self, id: &str) -> Result<reqwest::Response> {
        let url = self.export_case_archive_url(id)?;
        self.send_url(Method::GET, &url, None, false)
            .await
            .map_err(|e| or_unsupported(CASES, e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn export(id: &str, camera: &str, date: f64, case: Option<&str>) -> Export {
        Export {
            id: id.into(),
            camera: camera.into(),
            date: Timestamp(date),
            case_id: case.map(Into::into),
            ..Default::default()
        }
    }

    #[test]
    fn query_and_filter() {
        assert!(ExportsQuery::new().to_query().is_empty());
        let q = ExportsQuery::new()
            .case_id("c1")
            .cameras(["a", "b"])
            .after(100.0)
            .before(300.0);
        assert_eq!(
            q.to_query(),
            [
                ("export_case_id", "c1".to_owned()),
                ("cameras", "a,b".to_owned()),
                ("start_date", "100".to_owned()),
                ("end_date", "300".to_owned()),
            ]
        );
        assert!(q.matches(&export("x", "a", 200.0, Some("c1"))));
        assert!(!q.matches(&export("x", "c", 200.0, Some("c1"))));
        assert!(!q.matches(&export("x", "a", 50.0, Some("c1"))));
        assert!(!q.matches(&export("x", "a", 200.0, Some("c2"))));
        assert!(!q.matches(&export("x", "a", 200.0, None)));
        let u = ExportsQuery::new().unassigned();
        assert!(u.matches(&export("x", "a", 1.0, None)));
        assert!(!u.matches(&export("x", "a", 1.0, Some("c1"))));
    }
}
