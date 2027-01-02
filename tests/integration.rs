//! Runs against a real Frigate. CI starts one in Docker with integration/config.yml.
//! FRIGATE_URL is the unauthenticated port (5000), FRIGATE_AUTH_URL the authenticated one (8971).
//! Without FRIGATE_URL these tests do nothing, unless FRIGATE_REQUIRED is set.
//! Tests that delete recordings also need FRIGATE_ALLOW_DESTRUCTIVE=1.

#![cfg(any(feature = "rustls", feature = "native-tls"))]

use std::future::Future;
use std::time::{Duration, Instant};

use frigate_client::{
    BatchExportItem, BatchExportOptions, Client, CreateEvent, Error, EventsQuery, ExportCaseUpdate,
    ExportOptions, ExportsQuery, ProxyAuth, ReviewSummaryQuery, ReviewsQuery, SnapshotOptions,
    ThumbnailFormat, TimelineQuery, Timestamp, TokenTransport,
};

/// So a stuck request fails the test instead of hanging the job.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

fn client(url: &str) -> Client {
    Client::builder(url)
        .timeout(REQUEST_TIMEOUT)
        .build()
        .unwrap()
}

fn env_url(name: &str) -> Option<String> {
    match std::env::var(name) {
        Ok(v) if !v.is_empty() => Some(v),
        _ => {
            assert!(
                std::env::var_os("FRIGATE_REQUIRED").is_none(),
                "{name} not set but FRIGATE_REQUIRED is"
            );
            eprintln!("skipped: {name} not set");
            None
        }
    }
}

async fn until<T, F, Fut>(what: &str, max: Duration, mut f: F) -> T
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Option<T>>,
{
    let end = Instant::now() + max;
    loop {
        if let Some(v) = f().await {
            return v;
        }
        assert!(Instant::now() < end, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

#[tokio::test]
async fn system_endpoints() {
    let Some(url) = env_url("FRIGATE_URL") else {
        return;
    };
    let c = client(&url);
    let v = c.version().await.unwrap();
    assert!(
        v.chars().next().is_some_and(|ch| ch.is_ascii_digit()),
        "version {v:?}"
    );
    assert_eq!(c.camera_names().await.unwrap(), ["test_cam"]);
    let cfg = c.config().await.unwrap();
    assert!(cfg["cameras"]["test_cam"].is_object());

    let stats = until("camera stats", Duration::from_secs(60), || async {
        c.stats()
            .await
            .ok()
            .filter(|s| s.cameras.contains_key("test_cam"))
    })
    .await;
    assert!(stats.service.uptime >= 0.0);
    assert!(!stats.service.version.is_empty());

    let jpg = until("latest frame", Duration::from_secs(60), || async {
        c.latest_frame("test_cam", &SnapshotOptions::new().height(180))
            .await
            .ok()
    })
    .await;
    assert_eq!(&jpg[..2], &[0xff, 0xd8]);
    eprintln!("system ok: Frigate {v}");
}

// retain_event and the favorites filter are gone in Frigate 0.19; CI runs 0.18.
#[allow(deprecated)]
#[tokio::test]
async fn manual_event_lifecycle() {
    let Some(url) = env_url("FRIGATE_URL") else {
        return;
    };
    let c = client(&url);
    let id = c
        .create_event(
            "test_cam",
            "doorbell",
            &CreateEvent::new().sub_label("ring").score(0.9).open(),
        )
        .await
        .unwrap();
    assert!(!id.is_empty());

    let ev = until("event", Duration::from_secs(30), || async {
        c.event(&id).await.ok()
    })
    .await;
    assert_eq!(ev.camera, "test_cam");
    assert_eq!(ev.label, "doorbell");
    assert!(ev.start_time.0 > 1.6e9);
    assert!(ev.in_progress());

    c.end_event(&id, None).await.unwrap();
    until("event end", Duration::from_secs(30), || async {
        c.event(&id).await.ok().filter(|e| !e.in_progress())
    })
    .await;
    c.set_sub_label(&id, "Alice", Some(0.8)).await.unwrap();
    c.set_description(&id, "integration test").await.unwrap();
    c.retain_event(&id, true).await.unwrap();
    let done = until("sub label and retain", Duration::from_secs(30), || async {
        c.event(&id)
            .await
            .ok()
            .filter(|e| e.sub_label.as_deref() == Some("Alice") && e.retain_indefinitely)
    })
    .await;
    assert_eq!(done.data.description.as_deref(), Some("integration test"));
    assert!(done.duration().is_some());

    let list = c
        .events(
            &EventsQuery::new()
                .cameras(["test_cam"])
                .labels(["doorbell"])
                .limit(10),
        )
        .await
        .unwrap();
    assert!(list.iter().any(|e| e.id == id));
    let after = c
        .events(
            &EventsQuery::new()
                .after(done.start_time.offset(-60.0))
                .favorites(true),
        )
        .await
        .unwrap();
    assert!(after.iter().any(|e| e.id == id));

    // Review items come from the review maintainer; decode whatever is there.
    let reviews = c
        .reviews(
            &ReviewsQuery::new()
                .cameras(["test_cam"])
                .after(done.start_time.offset(-60.0)),
        )
        .await
        .unwrap();
    for r in &reviews {
        assert_eq!(r.camera, "test_cam");
    }
    if let Some(r) = reviews.first() {
        assert_eq!(c.review(&r.id).await.unwrap().id, r.id);
    }

    c.retain_event(&id, false).await.unwrap();
    c.delete_event(&id).await.unwrap();
    until("delete", Duration::from_secs(30), || async {
        match c.event(&id).await {
            Err(e) if e.is_not_found() => Some(()),
            _ => None,
        }
    })
    .await;
    eprintln!("event lifecycle ok: {id}, {} review items", reviews.len());
}

#[tokio::test]
async fn snapshots_and_review_marks() {
    let Some(url) = env_url("FRIGATE_URL") else {
        return;
    };
    let c = client(&url);
    // A frame has to be there before a manual event can take its snapshot.
    until("latest frame", Duration::from_secs(60), || async {
        c.latest_frame("test_cam", &SnapshotOptions::new())
            .await
            .ok()
    })
    .await;
    let id = c
        .create_event(
            "test_cam",
            "package",
            &CreateEvent::new()
                .score(0.8)
                .duration(Duration::from_secs(5)),
        )
        .await
        .unwrap();

    let jpg = until("event snapshot", Duration::from_secs(60), || async {
        c.event_snapshot(&id, &SnapshotOptions::new().height(120))
            .await
            .ok()
    })
    .await;
    assert_eq!(&jpg[..2], &[0xff, 0xd8]);
    let webp = c.event_thumbnail(&id, ThumbnailFormat::Webp).await.unwrap();
    assert_eq!(&webp[..4], b"RIFF");
    assert_eq!(&webp[8..12], b"WEBP");
    let thumb = c.event_thumbnail(&id, ThumbnailFormat::Jpg).await.unwrap();
    assert_eq!(&thumb[..2], &[0xff, 0xd8]);
    let missing = c
        .event_snapshot("1.0-nosuchevent", &SnapshotOptions::new())
        .await
        .unwrap_err();
    assert!(missing.is_not_found(), "{missing}");

    // Wait for the review item to close, so the marks below don't race Frigate's own updates to it.
    let review = until("closed review item", Duration::from_secs(90), || async {
        c.review_for_event(&id)
            .await
            .ok()
            .filter(|r| !r.in_progress())
    })
    .await;
    assert!(review.data.detections.contains(&id));
    assert_eq!(c.review(&review.id).await.unwrap().id, review.id);

    // Frigate queues database writes, so a mark can take a few seconds to show up in the list.
    let after = review.start_time.offset(-60.0);
    let state = |want_reviewed: bool| {
        let c = c.clone();
        let rid = review.id.clone();
        async move {
            let q = |reviewed: bool| {
                ReviewsQuery::new()
                    .cameras(["test_cam"])
                    .after(after)
                    .reviewed(reviewed)
            };
            let find = |list: Vec<frigate_client::ReviewSegment>| {
                list.into_iter()
                    .find(|r| r.id == rid)
                    .map(|r| r.has_been_reviewed)
            };
            let yes = find(c.reviews(&q(true)).await.ok()?);
            let no = find(c.reviews(&q(false)).await.ok()?);
            let ok = if want_reviewed {
                yes == Some(true) && no.is_none()
            } else {
                no == Some(false) && yes.is_none()
            };
            ok.then_some(())
        }
    };
    until("unreviewed at first", Duration::from_secs(30), || {
        state(false)
    })
    .await;
    c.mark_reviewed([review.id.as_str()]).await.unwrap();
    until("marked reviewed", Duration::from_secs(30), || state(true)).await;
    // Marking again is fine.
    c.mark_reviewed([review.id.as_str()]).await.unwrap();
    c.mark_unreviewed([review.id.as_str()]).await.unwrap();
    until("marked unreviewed", Duration::from_secs(30), || {
        state(false)
    })
    .await;

    c.delete_event(&id).await.unwrap();
    eprintln!(
        "snapshots and review marks ok: {id}, snapshot {} bytes, review {}",
        jpg.len(),
        review.id
    );
}

#[tokio::test]
async fn lookups_timeline_and_review_summary() {
    let (Some(url), Some(auth_url)) = (env_url("FRIGATE_URL"), env_url("FRIGATE_AUTH_URL")) else {
        return;
    };
    let c = client(&url);
    until("latest frame", Duration::from_secs(60), || async {
        c.latest_frame("test_cam", &SnapshotOptions::new())
            .await
            .ok()
    })
    .await;
    let id = c
        .create_event(
            "test_cam",
            "courier",
            &CreateEvent::new()
                .sub_label("Carol, Dave")
                .duration(Duration::from_secs(5)),
        )
        .await
        .unwrap();

    until("label", Duration::from_secs(60), || async {
        c.labels(None)
            .await
            .ok()
            .filter(|l| l.iter().any(|x| x == "courier"))
    })
    .await;
    let on_cam = c.labels(Some("test_cam")).await.unwrap();
    assert!(on_cam.iter().any(|x| x == "courier"), "{on_cam:?}");
    let err = c.labels(Some("no_such_cam")).await.unwrap_err();
    assert_eq!(err.status().map(|s| s.as_u16()), Some(403), "{err}");

    until("sub label", Duration::from_secs(60), || async {
        c.sub_labels(false)
            .await
            .ok()
            .filter(|l| l.iter().any(|x| x == "Carol, Dave"))
    })
    .await;
    let split = c.sub_labels(true).await.unwrap();
    assert!(
        split.iter().any(|x| x == "Carol") && split.iter().any(|x| x == "Dave"),
        "{split:?}"
    );

    let tl = until("timeline", Duration::from_secs(60), || async {
        c.timeline(&TimelineQuery::new().source_ids([id.as_str()]))
            .await
            .ok()
            .filter(|t| !t.is_empty())
    })
    .await;
    assert_eq!(tl[0].source_id, id);
    assert_eq!(tl[0].camera, "test_cam");
    assert_eq!(tl[0].source, "api");
    assert_eq!(tl[0].class_type, "external");
    assert_eq!(tl[0].data.label, "courier");
    assert!(tl[0].timestamp.0 > 1.6e9);
    let few = c
        .timeline(&TimelineQuery::new().camera("test_cam").limit(5))
        .await
        .unwrap();
    assert!(!few.is_empty() && few.len() <= 5, "{}", few.len());
    assert!(
        c.timeline(&TimelineQuery::new().camera("no_such_cam"))
            .await
            .unwrap()
            .is_empty()
    );

    // Once the review item has closed, nothing else writes to the event, so the plate edits
    // below can't race Frigate's own updates.
    until("closed review item", Duration::from_secs(90), || async {
        c.review_for_event(&id)
            .await
            .ok()
            .filter(|r| !r.in_progress())
    })
    .await;

    // Frigate applies plate edits in the background, so read them back.
    c.set_recognized_license_plate(&id, "ABC123", Some(0.9))
        .await
        .unwrap();
    let ev = until("plate set", Duration::from_secs(30), || async {
        c.event(&id)
            .await
            .ok()
            .filter(|e| e.data.recognized_license_plate.as_deref() == Some("ABC123"))
    })
    .await;
    assert_eq!(ev.data.recognized_license_plate_score, Some(0.9));
    for split in [false, true] {
        let plates = c.recognized_license_plates(split).await.unwrap();
        assert!(plates.iter().any(|p| p == "ABC123"), "{plates:?}");
    }
    c.set_recognized_license_plate(&id, "", None).await.unwrap();
    let ev = until("plate cleared", Duration::from_secs(30), || async {
        c.event(&id)
            .await
            .ok()
            .filter(|e| e.data.recognized_license_plate.is_none())
    })
    .await;
    assert_eq!(ev.data.recognized_license_plate_score, None);
    let plates = c.recognized_license_plates(false).await.unwrap();
    assert!(!plates.iter().any(|p| p == "ABC123"), "{plates:?}");

    // The new event's review item is in the last 24 hours, whatever the time zone.
    let counted = |s: &frigate_client::ReviewSummary| {
        s.last_24_hours.total_alert + s.last_24_hours.total_detection >= 1
    };
    let s = c
        .review_summary(&ReviewSummaryQuery::new().cameras(["test_cam"]))
        .await
        .unwrap();
    assert!(counted(&s), "{s:?}");
    let ny = c
        .review_summary(
            &ReviewSummaryQuery::new()
                .cameras(["test_cam"])
                .timezone("America/New_York"),
        )
        .await
        .unwrap();
    assert!(counted(&ny), "{ny:?}");
    let none = c
        .review_summary(&ReviewSummaryQuery::new().cameras(["no_such_cam"]))
        .await
        .unwrap();
    assert!(none.days.is_empty());
    assert_eq!(none.last_24_hours.total_alert, 0);

    // An unknown ID deletes nothing, so the recordings other tests use stay.
    c.delete_reviews(["1.0-nosuchreview"]).await.unwrap();
    assert!(matches!(
        c.delete_reviews(Vec::<String>::new()).await,
        Err(Error::Config(_))
    ));
    let viewer = viewer_client(&auth_url);
    assert_forbidden(
        "delete reviews",
        viewer.delete_reviews(["1.0-nosuchreview"]).await,
    );
    assert_forbidden(
        "set plate",
        viewer
            .set_recognized_license_plate(&id, "ABC123", None)
            .await,
    );
    assert!(viewer.labels(None).await.is_ok());

    c.delete_event(&id).await.unwrap();
    eprintln!(
        "lookups ok: {id}, {} timeline entries, {} summary days",
        tl.len(),
        s.days.len()
    );
}

#[tokio::test]
async fn recordings() {
    let Some(url) = env_url("FRIGATE_URL") else {
        return;
    };
    let c = client(&url);
    // The test camera records 10 second segments; wait for a few to land.
    let recs = until("recordings", Duration::from_secs(180), || async {
        c.recordings("test_cam", None, None)
            .await
            .ok()
            .filter(|r| r.len() >= 2)
    })
    .await;
    for (i, r) in recs.iter().enumerate() {
        assert!(r.end_time.0 > r.start_time.0 && r.duration > 0.0, "{r:?}");
        if i > 0 {
            assert!(r.start_time.0 >= recs[i - 1].start_time.0, "oldest first");
        }
    }
    let (first, last) = (&recs[0], &recs[recs.len() - 1]);

    // Nothing was recorded in 1970.
    let none = c
        .recordings("test_cam", Some(Timestamp(1000.0)), Some(Timestamp(4600.0)))
        .await
        .unwrap();
    assert!(none.is_empty());

    let days = c.recordings_summary("test_cam", None).await.unwrap();
    assert!(!days.is_empty());
    assert!(!days[0].hours.is_empty());
    assert_eq!(days[0].day.len(), 10);
    let all = c.recording_days(&["test_cam"], Some("utc")).await.unwrap();
    assert!(all.contains(&days[0].day));
    assert!(
        c.recording_days(&["no_such_cam"], None)
            .await
            .unwrap()
            .is_empty()
    );

    // The 1970 hour is one gap.
    let gaps = c
        .recording_gaps(
            &["test_cam"],
            Some(Timestamp(1000.0)),
            Some(Timestamp(4600.0)),
            None,
        )
        .await
        .unwrap();
    assert_eq!(gaps.len(), 1, "{gaps:?}");
    assert_eq!((gaps[0].start_time.0, gaps[0].end_time.0), (1000.0, 4600.0));
    // Frigate counts a step as recorded when any segment overlaps it, so the recorded span in one
    // step, and the inside of a segment at 1 s steps, have no gaps.
    let span = last.end_time.0 - first.start_time.0 + 2.0;
    let covered = c
        .recording_gaps(
            &["test_cam"],
            Some(first.start_time),
            Some(last.end_time),
            Some(span),
        )
        .await
        .unwrap();
    assert!(covered.is_empty(), "{covered:?}");
    for r in [first, last] {
        if r.end_time.0 - r.start_time.0 <= 2.0 {
            continue;
        }
        let inside = c
            .recording_gaps(
                &["test_cam"],
                Some(r.start_time.offset(0.5)),
                Some(r.end_time.offset(-0.5)),
                Some(1.0),
            )
            .await
            .unwrap();
        assert!(inside.is_empty(), "{r:?}: {inside:?}");
    }

    let start = recs[0].start_time;
    let clip = c
        .recording_clip("test_cam", start, Timestamp(recs[0].end_time.0))
        .await
        .unwrap();
    let bytes = clip.bytes().await.unwrap();
    assert!(bytes.len() > 1000, "clip {} bytes", bytes.len());
    assert_eq!(&bytes[4..8], b"ftyp");

    // Nothing recorded gives a 400.
    match c
        .recording_clip("test_cam", Timestamp(1000.0), Timestamp(1010.0))
        .await
    {
        Err(frigate_client::Error::Api { status, .. }) => assert_eq!(status.as_u16(), 400),
        other => panic!("clip of empty range: {other:?}"),
    }
    eprintln!(
        "recordings ok: {} segments, clip {} bytes, {} gap(s) in the recorded span",
        recs.len(),
        bytes.len(),
        covered.len()
    );
}

/// The proxy secret Frigate is started with, if any.
fn proxy() -> ProxyAuth {
    match std::env::var("FRIGATE_PROXY_SECRET") {
        Ok(s) if !s.is_empty() => ProxyAuth::new().secret(s),
        _ => ProxyAuth::new(),
    }
}

// 8971 serves a self-signed certificate.
fn insecure_http() -> frigate_client::reqwest::Client {
    frigate_client::reqwest::Client::builder()
        .danger_accept_invalid_certs(true)
        .build()
        .unwrap()
}

#[tokio::test]
async fn exports() {
    let (Some(url), Some(auth_url)) = (env_url("FRIGATE_URL"), env_url("FRIGATE_AUTH_URL")) else {
        return;
    };
    // Run the checks in their own task so a failed assert still leaves time to clean up.
    let run = tokio::spawn(exports_run(url.clone(), auth_url)).await;
    let admin = client(&url);
    for x in admin.exports().await.unwrap_or_default() {
        if ["ci export", "renamed", "ci timelapse"].contains(&x.name.as_str()) {
            let _ = admin.delete_export(&x.id).await;
        }
    }
    if let Err(e) = run {
        std::panic::resume_unwind(e.into_panic());
    }
}

async fn exports_run(url: String, auth_url: String) {
    // The internal port acts as admin, which renaming and deleting need.
    let admin = client(&url);
    let viewer = Client::builder(&auth_url)
        .timeout(REQUEST_TIMEOUT)
        .http_client(insecure_http())
        .proxy_auth(proxy())
        .login(
            std::env::var("FRIGATE_USER").unwrap(),
            std::env::var("FRIGATE_PASSWORD").unwrap(),
        )
        .build()
        .unwrap();

    let recs = until("two recordings", Duration::from_secs(180), || async {
        let r = admin.recordings("test_cam", None, None).await.ok()?;
        (r.len() >= 2).then_some(r)
    })
    .await;
    let (start, end) = (recs[0].start_time, recs[1].end_time);
    let wait = |id: String| {
        let viewer = &viewer;
        async move {
            viewer
                .wait_for_export(&id, Duration::from_millis(500), Duration::from_secs(120))
                .await
                .unwrap_or_else(|e| panic!("wait {id}: {e}"))
        }
    };

    // A viewer can export a camera it can see.
    let id = viewer
        .start_export(
            "test_cam",
            start,
            end,
            &ExportOptions::new().name("ci export"),
        )
        .await
        .unwrap();
    let e = wait(id.clone()).await;
    assert_eq!(
        (e.id.as_str(), e.camera.as_str(), e.name.as_str()),
        (id.as_str(), "test_cam", "ci export")
    );
    assert!(!e.in_progress && !e.video_path.is_empty(), "{e:?}");
    assert!(viewer.exports().await.unwrap().iter().any(|x| x.id == id));

    // The file is served next to the API, behind the same auth, and streamed.
    let mut resp = viewer.export_video(&e).await.unwrap();
    let mut head = Vec::new();
    while head.len() < 1024 {
        match resp.chunk().await.unwrap() {
            Some(c) => head.extend_from_slice(&c),
            None => break,
        }
    }
    assert!(
        head.len() >= 1024 && &head[4..8] == b"ftyp",
        "{} bytes",
        head.len()
    );
    drop(resp);

    // Renaming needs an admin.
    let err = viewer.rename_export(&id, "renamed").await.unwrap_err();
    assert_eq!(err.status().map(|s| s.as_u16()), Some(403), "{err}");
    admin.rename_export(&id, "renamed").await.unwrap();
    assert_eq!(viewer.export(&id).await.unwrap().name, "renamed");

    // A timelapse goes through the custom endpoint on 0.18.
    let tl = admin
        .start_export(
            "test_cam",
            start,
            end,
            &ExportOptions::new().name("ci timelapse").timelapse(true),
        )
        .await
        .unwrap();
    let t = wait(tl.clone()).await;
    assert!(t.name == "ci timelapse" && !t.in_progress, "{t:?}");

    // Nothing recorded in 1970.
    let err = viewer
        .start_export(
            "test_cam",
            Timestamp(1000.0),
            Timestamp(1030.0),
            &ExportOptions::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(err.status().map(|s| s.as_u16()), Some(400), "{err}");
    // Out of range bounds never leave the client.
    let err = viewer
        .start_export("test_cam", Timestamp(0.0), end, &ExportOptions::new())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Config(_)), "{err}");

    for x in [&id, &tl] {
        admin.delete_export(x).await.unwrap();
        assert!(viewer.export(x).await.unwrap_err().is_not_found());
    }
    eprintln!("exports ok");
}

fn viewer_client(auth_url: &str) -> Client {
    Client::builder(auth_url)
        .timeout(REQUEST_TIMEOUT)
        .http_client(insecure_http())
        .proxy_auth(proxy())
        .login(
            std::env::var("FRIGATE_USER").unwrap(),
            std::env::var("FRIGATE_PASSWORD").unwrap(),
        )
        .build()
        .unwrap()
}

#[tokio::test]
async fn export_cases() {
    let (Some(url), Some(auth_url)) = (env_url("FRIGATE_URL"), env_url("FRIGATE_AUTH_URL")) else {
        return;
    };
    let run = tokio::spawn(export_cases_run(url.clone(), auth_url)).await;
    // Deleting the cases with their exports cleans up whatever a failed run left.
    let admin = client(&url);
    for k in admin.export_cases().await.unwrap_or_default() {
        if k.name.starts_with("ci ") {
            let _ = admin.delete_export_case(&k.id, true).await;
        }
    }
    if let Err(e) = run {
        std::panic::resume_unwind(e.into_panic());
    }
}

fn assert_forbidden<T: std::fmt::Debug>(what: &str, r: Result<T, Error>) {
    let err = r.unwrap_err();
    assert_eq!(
        err.status().map(|s| s.as_u16()),
        Some(403),
        "viewer {what}: {err}"
    );
}

async fn export_cases_run(url: String, auth_url: String) {
    let admin = client(&url);
    let viewer = viewer_client(&auth_url);
    let recs = until("two recordings", Duration::from_secs(180), || async {
        let r = viewer.recordings("test_cam", None, None).await.ok()?;
        (r.len() >= 2).then_some(r)
    })
    .await;
    let (start, end) = (recs[0].start_time, recs[1].end_time);
    let wait = |id: String| {
        let viewer = &viewer;
        async move {
            viewer
                .wait_for_export(&id, Duration::from_millis(500), Duration::from_secs(120))
                .await
                .unwrap_or_else(|e| panic!("wait {id}: {e}"))
        }
    };
    let ids = |q: ExportsQuery| {
        let viewer = &viewer;
        async move {
            viewer
                .find_exports(&q)
                .await
                .unwrap()
                .into_iter()
                .map(|e| e.id)
                .collect::<Vec<_>>()
        }
    };

    // Making a case needs an admin; anyone can read them.
    assert_forbidden(
        "create case",
        viewer.create_export_case("viewer case", None).await,
    );
    let kase = admin
        .create_export_case("ci case", Some("made by CI"))
        .await
        .unwrap();
    assert!(
        !kase.id.is_empty()
            && kase.name == "ci case"
            && kase.description == "made by CI"
            && !kase.created_at.is_zero(),
        "{kase:?}"
    );
    assert_eq!(viewer.export_case(&kase.id).await.unwrap().name, "ci case");
    let err = viewer.export_case("no_such_case").await.unwrap_err();
    assert!(err.is_not_found() && !err.is_unsupported(), "{err:?}");
    admin
        .update_export_case(&kase.id, &ExportCaseUpdate::new().name("ci case renamed"))
        .await
        .unwrap();
    let cases = viewer.export_cases().await.unwrap();
    assert!(
        cases.iter().any(|k| k.id == kase.id
            && k.name == "ci case renamed"
            && k.description == "made by CI"),
        "{cases:?}"
    );

    // An export started straight into the case.
    let id = admin
        .start_export(
            "test_cam",
            start,
            end,
            &ExportOptions::new()
                .name("ci case export")
                .case_id(&kase.id),
        )
        .await
        .unwrap();
    let e = wait(id.clone()).await;
    assert_eq!(e.case_id.as_deref(), Some(kase.id.as_str()), "{e:?}");
    match viewer
        .request(
            frigate_client::reqwest::Method::GET,
            &format!("/exports/{id}"),
            &[],
        )
        .await
    {
        Ok(r) => eprintln!(
            "GET /exports/{{id}} for an export in a case: {}",
            r.status()
        ),
        Err(err) => eprintln!("GET /exports/{{id}} for an export in a case: {err}"),
    }
    assert_eq!(
        ids(ExportsQuery::new().case_id(&kase.id)).await,
        [id.as_str()]
    );
    assert!(!ids(ExportsQuery::new().unassigned()).await.contains(&id));
    assert!(
        ids(ExportsQuery::new().cameras(["not_a_cam"]))
            .await
            .is_empty()
    );
    let q = ExportsQuery::new()
        .cameras(["test_cam"])
        .after(start.offset(-1.0))
        .before(end);
    assert!(ids(q).await.contains(&id));

    // The thumbnail is served next to the API.
    if !e.thumb_path.is_empty() {
        let img = viewer.export_thumbnail(&e).await.unwrap();
        assert!(!img.is_empty());
    }

    // A viewer can batch exports into a new case, but not into an existing one.
    assert_forbidden(
        "batch into a case",
        viewer
            .start_exports(
                &[BatchExportItem::new("test_cam", start, end)],
                &BatchExportOptions::new().case_id(&kase.id),
            )
            .await,
    );
    let res = viewer
        .start_exports(
            &[
                BatchExportItem::new("test_cam", start, end)
                    .name("ci batch 1")
                    .client_item_id("one"),
                BatchExportItem::new("test_cam", Timestamp(1000.0), Timestamp(1030.0))
                    .client_item_id("empty"),
                BatchExportItem::new("test_cam", start, end)
                    .name("ci batch 2")
                    .client_item_id("two"),
            ],
            &BatchExportOptions::new().new_case("ci batch case", None),
        )
        .await
        .unwrap();
    let r = &res.results;
    assert!(
        res.case_id.is_some()
            && res.export_ids.len() == 2
            && r.len() == 3
            && r[0].success
            && r[0].client_item_id.as_deref() == Some("one")
            && !r[1].success
            && r[1].item_index == 1
            && r[1].error.as_deref().is_some_and(|e| !e.is_empty())
            && r[2].success
            && r[2].client_item_id.as_deref() == Some("two"),
        "{res:?}"
    );
    let batch_case = res.case_id.clone().unwrap();
    viewer.export_jobs().await.unwrap();
    for x in &res.export_ids {
        let e = wait(x.clone()).await;
        assert_eq!(e.case_id.as_deref(), Some(batch_case.as_str()), "{e:?}");
    }
    assert_eq!(ids(ExportsQuery::new().case_id(&batch_case)).await.len(), 2);

    // The case downloads as one zip.
    let mut zip = viewer.export_case_archive(&batch_case).await.unwrap();
    let mut head = Vec::new();
    while head.len() < 4 {
        match zip.chunk().await.unwrap() {
            Some(c) => head.extend_from_slice(&c),
            None => break,
        }
    }
    assert!(head.starts_with(b"PK\x03\x04"), "{head:?}");
    drop(zip);

    // Moving exports between cases needs an admin.
    let first = res.export_ids[0].clone();
    assert_forbidden(
        "assign",
        viewer.assign_exports(Some(&kase.id), &[&first]).await,
    );
    admin
        .assign_exports(Some(&kase.id), &[&first])
        .await
        .unwrap();
    let got = ids(ExportsQuery::new().case_id(&kase.id)).await;
    assert!(got.len() == 2 && got.contains(&first), "{got:?}");
    admin.assign_exports(None, &[&first]).await.unwrap();
    assert!(ids(ExportsQuery::new().unassigned()).await.contains(&first));
    let err = admin
        .assign_exports(Some("no_such_case"), &[&first])
        .await
        .unwrap_err();
    assert!(err.is_not_found() && !err.is_unsupported(), "{err:?}");

    // Deleting a case keeps its exports unless asked.
    let second = res.export_ids[1].clone();
    admin.delete_export_case(&batch_case, false).await.unwrap();
    assert!(
        viewer
            .export_case(&batch_case)
            .await
            .unwrap_err()
            .is_not_found()
    );
    let kept = viewer.export(&second).await.unwrap();
    assert_eq!(kept.case_id, None, "{kept:?}");
    assert!(
        ids(ExportsQuery::new().unassigned())
            .await
            .contains(&second)
    );

    // Bulk delete is all or nothing.
    assert_forbidden("delete", viewer.delete_exports(&res.export_ids).await);
    let err = admin
        .delete_exports(&[first.as_str(), "no_such_export"])
        .await
        .unwrap_err();
    assert!(err.is_not_found() && !err.is_unsupported(), "{err:?}");
    viewer.export(&first).await.unwrap();
    admin.delete_exports(&res.export_ids).await.unwrap();
    for x in &res.export_ids {
        assert!(viewer.export(x).await.unwrap_err().is_not_found());
    }

    admin.delete_export_case(&kase.id, true).await.unwrap();
    let err = viewer.export(&id).await.unwrap_err();
    assert!(err.is_not_found(), "case delete kept its export: {err:?}");
    eprintln!("export cases ok");
}

#[tokio::test]
async fn auth_port() {
    let Some(url) = env_url("FRIGATE_AUTH_URL") else {
        return;
    };
    let user = std::env::var("FRIGATE_USER").unwrap();
    let password = std::env::var("FRIGATE_PASSWORD").unwrap();
    let http = insecure_http;

    let anon = Client::builder(&url)
        .timeout(REQUEST_TIMEOUT)
        .http_client(http())
        .proxy_auth(proxy())
        .build()
        .unwrap();
    assert!(anon.stats().await.unwrap_err().is_unauthorized());

    let c = Client::builder(&url)
        .timeout(REQUEST_TIMEOUT)
        .http_client(http())
        .proxy_auth(proxy())
        .login(&user, &password)
        .build()
        .unwrap();
    let (names, version) = tokio::join!(c.camera_names(), c.version());
    assert_eq!(names.unwrap(), ["test_cam"]);
    assert!(!version.unwrap().is_empty());
    let token = c.token().expect("token after login");

    let again = Client::builder(&url)
        .timeout(REQUEST_TIMEOUT)
        .http_client(http())
        .proxy_auth(proxy())
        .token(token)
        .build()
        .unwrap();
    assert_eq!(again.camera_names().await.unwrap(), ["test_cam"]);

    let wrong = anon.login(&user, "wrong-password-123").await.unwrap_err();
    assert!(wrong.is_unauthorized(), "{wrong}");
    eprintln!("auth port ok");
}

#[tokio::test]
async fn proxy_secret_and_cookie_refresh() {
    let Some(url) = env_url("FRIGATE_AUTH_URL") else {
        return;
    };
    let Some(secret) = env_url("FRIGATE_PROXY_SECRET") else {
        return;
    };
    let user = std::env::var("FRIGATE_USER").unwrap();
    let password = std::env::var("FRIGATE_PASSWORD").unwrap();
    let builder = || {
        Client::builder(&url)
            .timeout(REQUEST_TIMEOUT)
            .http_client(insecure_http())
    };

    // Login itself doesn't check the proxy secret.
    let token = builder()
        .build()
        .unwrap()
        .login(&user, &password)
        .await
        .unwrap();

    // Without the secret, or with a wrong one, a valid token is turned away.
    let no_secret = builder().token(&token).build().unwrap();
    assert!(
        no_secret
            .camera_names()
            .await
            .unwrap_err()
            .is_unauthorized()
    );
    let wrong = builder()
        .token(&token)
        .proxy_auth(ProxyAuth::new().secret("not-the-secret"))
        .build()
        .unwrap();
    assert!(wrong.camera_names().await.unwrap_err().is_unauthorized());

    // The same token as a cookie: Frigate refreshes it and the client keeps the new one.
    let c = builder()
        .token(&token)
        .proxy_auth(ProxyAuth::new().secret(&secret))
        .token_transport(TokenTransport::Cookie)
        .build()
        .unwrap();
    tokio::time::sleep(Duration::from_millis(1100)).await; // the refreshed JWT only differs once the second ticks over
    assert_eq!(c.camera_names().await.unwrap(), ["test_cam"]);
    let fresh = c.token().unwrap();
    assert_ne!(fresh, token, "no refreshed token came back");
    let bearer = builder()
        .token(&fresh)
        .proxy_auth(ProxyAuth::new().secret(&secret))
        .build()
        .unwrap();
    assert_eq!(bearer.camera_names().await.unwrap(), ["test_cam"]);
    assert_eq!(c.request_headers()["x-proxy-secret"], secret.as_str());

    // A cookie client that logs in on demand, with Authorization left to a proxy.
    let d = builder()
        .login(&user, &password)
        .basic_auth("proxy", Some("unused"))
        .proxy_auth(ProxyAuth::new().secret(&secret))
        .token_transport(TokenTransport::Cookie)
        .build()
        .unwrap();
    assert!(d.token().is_none());
    assert_eq!(d.camera_names().await.unwrap(), ["test_cam"]);
    assert!(d.token().is_some(), "logged in on the first 401");
    eprintln!("proxy secret and cookie refresh ok");
}

/// Deletes a real review item, which also deletes the recordings under it. Only runs with
/// FRIGATE_ALLOW_DESTRUCTIVE=1. The test harness runs tests in name order, so with
/// `--test-threads=1` this one runs last and no other test loses recordings it needs.
#[tokio::test]
async fn zz_delete_review_destructive() {
    let Some(url) = env_url("FRIGATE_URL") else {
        return;
    };
    if std::env::var("FRIGATE_ALLOW_DESTRUCTIVE").as_deref() != Ok("1") {
        eprintln!("skipped: FRIGATE_ALLOW_DESTRUCTIVE is not 1");
        return;
    }
    let c = client(&url);
    until("latest frame", Duration::from_secs(60), || async {
        c.latest_frame("test_cam", &SnapshotOptions::new())
            .await
            .ok()
    })
    .await;
    let id = c
        .create_event(
            "test_cam",
            "parcel",
            &CreateEvent::new().duration(Duration::from_secs(5)),
        )
        .await
        .unwrap();
    // Only an ended item has its recordings deleted with it.
    let review = until("closed review item", Duration::from_secs(90), || async {
        c.review_for_event(&id)
            .await
            .ok()
            .filter(|r| !r.in_progress())
    })
    .await;
    assert!(review.data.detections.contains(&id));

    c.delete_reviews([review.id.as_str()]).await.unwrap();
    let err = c.review(&review.id).await.unwrap_err();
    assert!(err.is_not_found(), "{err}");
    // The tracked object stays.
    assert_eq!(c.event(&id).await.unwrap().id, id);

    c.delete_event(&id).await.unwrap();
    eprintln!("delete review ok: {}", review.id);
}
