# Changelog

## 0.8.0

### Added

- `ExportOptions::stream` and `BatchExportOptions::stream` pick the recorded
  stream to export from (`ExportStream::Auto`, `Main` or `Sub`). Frigate 0.19
  can record sub streams, often kept longer than the main one, so a clip can
  still be exported after the main recordings expired. Needs Frigate 0.19;
  older servers ignore it. It is only sent when set, so requests to older
  servers are unchanged. Timelapse exports don't send it.

### Deprecated

- `retain_event` and the `favorites` events filter. Frigate 0.19 removed the
  retain endpoints and the filter. They still work on 0.18 and older.

### Changed

- base64 0.23, without its default `simd-unsafe` feature. It only encodes the
  basic auth header, so the SIMD engines aren't worth the extra unsafe code.

## 0.7.1

### Fixed

- `recognized_license_plates` returns `Error::Unsupported` on Frigate 0.15.
  There the request reaches the camera stream route, which answers 404
  "Camera not found", and that wasn't treated as a missing route.
- `set_recognized_license_plate` checks its input before sending: a score
  must be above 0 and at most 1, and a plate at most 100 characters, as
  Frigate requires. Anything else gives `Error::Config`. A score of 0 used to
  be dropped without a word.
- `delete_reviews`, `mark_reviewed` and `mark_unreviewed` send a repeated ID
  once.
- `ReviewSummary` derives `Serialize` and `Deserialize`, like the other
  public types.

### Docs

- `delete_reviews`: the tracked objects in deleted items keep their snapshots,
  but their clips stop playing, since the recordings are gone. An item still
  in progress (`ReviewSegment::in_progress()`) is deleted without its
  recordings.
- `labels`: the 403 for an unknown camera is Frigate 0.18 behavior.

## 0.7.0

### Added

- `review_summary` returns alert and detection counts, reviewed and total, for
  the last 24 hours and for each day that has review items, newest day first.
  Filters by cameras, labels and zones, with a time zone for the day
  boundaries. Frigate applies zones and audio labels to the 24 hour counts
  only. Null sums come back as 0. `ReviewCounts::unreviewed_alerts` and
  `unreviewed_detections` do the subtraction.
- `timeline` lists what happened to tracked objects and manual events, oldest
  first, by camera or by object ID. Frigate applies the limit after sorting,
  so without IDs it returns the oldest entries.
- `labels`, `sub_labels` and `recognized_license_plates` list the values in
  use, for filter menus. `split_joined` splits sub labels and plates that
  Frigate stores joined, like `"Alice, Bob"`.
- `set_recognized_license_plate` sets or clears an object's plate, like
  `set_sub_label` does for names.
- `delete_reviews` deletes review items and the recordings that overlap them.
  Needs the admin role.
- The two plate calls return `Error::Unsupported` on servers older than 0.16.

## 0.6.1

### Fixed

- Base URL errors no longer repeat the URL. A URL with a password and no
  host, or with the wrong scheme, ended up in `Error::Config`.

## 0.6.0

### Added

- Export cases (Frigate 0.18): `export_cases`, `export_case`,
  `create_export_case`, `update_export_case` and `delete_export_case`
  (optionally with its exports), `assign_exports` to move exports in or out of
  a case, and `export_case_archive` / `export_case_archive_url` for a zip of
  every finished export in a case. `Export` has a `case_id`, and
  `ExportOptions::case_id` starts an export straight into a case.
- `start_exports` queues up to 50 exports in one call, each with its own
  camera and range, optionally into a new or existing case, and returns a
  result per item.
- `find_exports` filters by case (or no case), cameras and date. Older servers
  ignore the filters, so it also filters on the client.
- `delete_exports` deletes several exports at once; on 0.18 it is all or
  nothing. Older servers get one DELETE per export.
- `export_jobs` lists queued and running exports. `ExportJob` gains the job
  type, the case and the requested range.
- `export_thumbnail` and `export_thumbnail_url` for an export's preview image.
- `Error::Unsupported` for 0.18 only calls on older servers, instead of a bare
  404 or 405.

### Fixed

- `export` works around a Frigate 0.18.4 bug that answers 500 for an export in
  a case by finding it in the list.

### CI

- The real-Frigate job now makes cases, starts a batch, moves, downloads and
  bulk deletes exports.

## 0.5.0

### Added

- `messages` module with decoders for what Frigate publishes on MQTT and on
  its `/ws` websocket, matching the Go and TypeScript clients. `decode_mqtt`
  handles `events`, `reviews`, `tracked_object_update`, `triggers` and
  `available`, and `decode_ws` handles websocket frames whether the payload
  comes as a JSON string or an object. Other topics give
  `MessageError::UnhandledTopic` with the raw payload.
- `EventMessage::zones_entered`, `ReviewMessage::became_alert` and
  `TrackedObject::plate_score`. Sub labels and plates decode from a plain
  string or a `[name, score]` pair into `ScoredName`.
- Works with any MQTT or websocket crate and adds no dependencies.

### CI

- The real-Frigate job records websocket frames while it creates and ends a
  manual event, then checks every frame decodes and a review came through.

## 0.4.0

### Added

- Exports: `start_export` exports a camera's footage between two times,
  optionally from the preview footage or as a 25x timelapse.
  `wait_for_export` polls until the file is ready, with a timeout, and stops
  when the future is dropped. `exports` and `export` read them, `export_video`
  streams the MP4 (not capped) and `export_video_url` links to it.
  `rename_export` and `delete_export` need an admin. `export_job` reads a
  queued export's progress on Frigate 0.18. On 0.18 a wait for an ID with
  neither an export nor a job ends with the not-found error.
- Works with the 0.18 endpoints and the older ones: timelapse falls back to
  the old playback option, delete to the old per-export DELETE, and rename
  checks the version for 0.15's form.
- Export reads skip the 5 second cache Frigate's nginx keeps for API answers.
- `Error::Timeout` and `Error::ExportFailed`.

### Changed

- `recording_gaps` needs both bounds after the Unix epoch and before the year
  10000, like the Go client. A bound of 0 used to mean not set to Frigate.

### CI

- The real-Frigate test makes an export and a timelapse, downloads one,
  renames it and deletes both.

## 0.3.1

### Fixed

- `Client::recordings_summary` sorts days and hours newest first. Frigate
  builds the summary one UTC offset at a time, so across a DST change it sent
  the older days first and split the day of the change. The hour repeated
  when clocks go back lists the later one first.
- `Client::recording_gaps` caps `scale` at 2^31-1 seconds, like the other
  clients.

### CI

- The real-Frigate test checks gaps exactly instead of allowing up to half the
  span missing.

## 0.3.0

### Added

- `Client::recording_gaps` returns the time ranges where nothing was
  recorded, on some cameras or all of them. Needs Frigate 0.17 or newer.
  `scale` is rounded down to whole seconds with a minimum of 1.
- `RecordingGap`.

### Changed

- `recording_clip` fails with `Error::Config` before sending when `end` isn't
  after `start`.
- `recordings` drops `motion_heatmap` from `extra` when Frigate sends it as
  null. A heatmap with data is kept as before.
- Docs: review marks are per user, and can take a few seconds to show up in
  `reviews` since Frigate queues its database writes.

### CI

- The real-Frigate run now covers gaps, an empty 1970 window, a 400 for a clip
  of an empty range and the clip's MP4 header.

## 0.2.1

### Added

- `ClientBuilder::max_response_size` caps how much a call reads into memory:
  JSON answers, snapshots, thumbnails, the latest frame and the version. The
  default is 64 MiB (`DEFAULT_MAX_RESPONSE_SIZE`), checked against
  `Content-Length` first and then while reading. Going over gives the new
  `Error::TooLarge`. `None` turns the cap off. Clips and `request` stream and
  are not capped.
- `Default` for `ReviewSegment` (an empty detection), so tests and mocks can
  build one. `Event` already had it.

### Changed

- Bodies used to be read with no limit. The 64 MiB default is far above
  anything Frigate's API sends, but if you read something bigger through
  `get_json`, set `max_response_size`.
- The real-Frigate CI now also covers event snapshots, thumbnails (WebP and
  JPEG), a 404 for a missing snapshot, `review_for_event`, and marking a review
  item reviewed and unreviewed.

## 0.2.0

### Breaking

- `Severity` keeps values the crate doesn't know as `Severity::Other(String)`
  instead of `Severity::Unknown`. It is no longer `Copy`. `as_str` now returns
  `&str` tied to the value, and a query with `Other` sends it as it is.
- `Severity::Unknown` is gone. Serializing an unknown value gives back the
  string Frigate sent instead of `"unknown"`. Equality and hashing go by the
  wire value.
- `build()` refuses a cookie name that isn't a valid cookie name (it only
  refused an empty one before).
- In bearer mode `Client::login` now refuses to run when basic auth or an
  `Authorization` header already uses that header, since the token would have
  nowhere to go. Use `TokenTransport::Cookie` there.

### Added

- `ClientBuilder::proxy_auth` with `ProxyAuth`: Frigate's `X-Proxy-Secret`
  plus optional user and role headers, on every request including the login.
- `ClientBuilder::header` for extra headers on every request, checked by
  `build()`. It refuses repeats, names the client sets itself, and values with
  line breaks, control characters or non-ASCII. Values are trimmed of spaces
  and tabs. Errors never repeat the value.
- `TokenTransport::Cookie` sends the token as Frigate's session cookie and
  keeps the refreshed token Frigate sends back, so a saved token keeps working
  while it's used. It also leaves `Authorization` free, so basic auth can go
  with `token` or `login`. In this mode a login only reads the named cookie,
  with no fallback to the only JWT-looking cookie.
- `Client::request_headers` for players and image loaders.
- `Severity::is_known`, `Display` and `From<&str>`/`From<String>`.
- Basic auth and extra headers now go on the login request too.

### Changed

- CI runs the real Frigate with `proxy.auth_secret` set and checks the cookie
  refresh.

## 0.1.0

First release.

- `Client` with login on 401 (shared between tasks), bearer token or basic auth.
- Version, config, camera names, stats.
- Events: list with filters, get, delete, sub label, description, retain, manual create and end.
- Review items: list, get, by event, mark reviewed or unreviewed.
- Recordings: segments, hourly summary, days with recordings, clip URL and download.
- Media: event snapshot, thumbnail and clip, review clip, latest camera frame.
