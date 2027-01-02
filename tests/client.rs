use std::time::Duration;

use frigate_client::{
    Client, CreateEvent, Error, EventsQuery, RecordingGap, ReviewsQuery, Severity, SnapshotOptions,
    ThumbnailFormat, Timestamp,
};
use futures_util::TryStreamExt;
use serde_json::json;
use wiremock::matchers::{
    body_json, header, header_exists, method, path, query_param, query_param_is_missing,
};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn fixture(name: &str) -> serde_json::Value {
    let raw = std::fs::read_to_string(format!(
        "{}/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    serde_json::from_str(&raw).unwrap()
}

async fn setup() -> (MockServer, Client) {
    let server = MockServer::start().await;
    let client = Client::new(&server.uri()).unwrap();
    (server, client)
}

#[tokio::test]
async fn events_list_and_filters() {
    let (server, c) = setup().await;
    Mock::given(method("GET"))
        .and(path("/api/events"))
        .and(query_param("cameras", "cam_a,cam_b"))
        .and(query_param("labels", "person"))
        .and(query_param("after", "1734567000.25"))
        .and(query_param("has_snapshot", "1"))
        .and(query_param("include_thumbnails", "0"))
        .and(query_param("limit", "50"))
        .and(query_param_is_missing("before"))
        .respond_with(ResponseTemplate::new(200).set_body_json(fixture("events.json")))
        .expect(1)
        .mount(&server)
        .await;

    let q = EventsQuery::new()
        .cameras(["cam_a", "cam_b"])
        .labels(["person"])
        .after(Timestamp(1734567000.25))
        .has_snapshot(true)
        .limit(50);
    let events = c.events(&q).await.unwrap();
    assert_eq!(events.len(), 2);

    let a = &events[0];
    assert_eq!(a.id, "1734567890.123456-abc123");
    assert_eq!(a.camera, "cam_a");
    assert_eq!(a.label, "person");
    assert_eq!(a.sub_label.as_deref(), Some("delivery"));
    assert_eq!(a.start_time, Timestamp(1734567890.123456));
    assert_eq!(a.end_time, Some(Timestamp(1734567912.5)));
    assert!(!a.false_positive);
    assert_eq!(a.zones, ["zone_1", "zone_2"]);
    assert!(a.has_clip && a.has_snapshot);
    assert_eq!(a.data.r#type, "object");
    assert_eq!(a.data.attributes[0].label, "face");
    assert_eq!(a.data.sub_label_score, Some(0.9));
    assert!(a.data.description.as_deref().unwrap().contains("box"));
    assert_eq!(a.data.max_severity.as_deref(), Some("alert"));
    assert!(a.data.extra.contains_key("snapshot_area"));
    assert!(!a.in_progress());
    let d = a.duration().unwrap();
    assert!((d.as_secs_f64() - 22.376544).abs() < 1e-5);

    let b = &events[1];
    assert!(b.in_progress());
    assert_eq!(b.sub_label, None);
    assert!(b.retain_indefinitely);
    assert_eq!(b.data.recognized_license_plate.as_deref(), Some("ABC123"));
    assert_eq!(b.model_hash, None);
}

#[tokio::test]
async fn events_null_list() {
    let (server, c) = setup().await;
    Mock::given(path("/api/events"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!(null)))
        .mount(&server)
        .await;
    assert!(c.events(&EventsQuery::new()).await.unwrap().is_empty());
}

#[tokio::test]
async fn event_not_found() {
    let (server, c) = setup().await;
    Mock::given(path("/api/events/nope"))
        .respond_with(
            ResponseTemplate::new(404)
                .set_body_json(json!({"success": false, "message": "Event not found"})),
        )
        .mount(&server)
        .await;
    let err = c.event("nope").await.unwrap_err();
    assert!(err.is_not_found(), "{err}");
    assert_eq!(err.to_string(), "frigate: 404 Not Found: Event not found");
}

#[tokio::test]
async fn ids_are_escaped() {
    let (server, c) = setup().await;
    Mock::given(method("GET"))
        .and(path("/api/events/a%2Fb%20c"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": "a/b c"})))
        .expect(1)
        .mount(&server)
        .await;
    assert_eq!(c.event("a/b c").await.unwrap().id, "a/b c");
}

#[tokio::test]
async fn sub_label_as_pair() {
    let (server, c) = setup().await;
    Mock::given(path("/api/events/x"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"id": "x", "sub_label": ["Alice", 0.8]})),
        )
        .mount(&server)
        .await;
    assert_eq!(
        c.event("x").await.unwrap().sub_label.as_deref(),
        Some("Alice")
    );
}

#[tokio::test]
async fn system_calls() {
    let (server, c) = setup().await;
    Mock::given(path("/api/version"))
        .respond_with(ResponseTemplate::new(200).set_body_string("0.18.4-e078001\n"))
        .mount(&server)
        .await;
    Mock::given(path("/api/stats"))
        .respond_with(ResponseTemplate::new(200).set_body_json(fixture("stats.json")))
        .mount(&server)
        .await;
    Mock::given(path("/api/config"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"cameras": {"zeta": {}, "alpha": {"enabled": true}}, "mqtt": {"enabled": false}})))
        .mount(&server)
        .await;

    assert_eq!(c.version().await.unwrap(), "0.18.4-e078001");
    assert_eq!(c.camera_names().await.unwrap(), ["alpha", "zeta"]);
    assert_eq!(c.config().await.unwrap()["mqtt"]["enabled"], json!(false));

    let s = c.stats().await.unwrap();
    assert_eq!(s.service.version, "0.18.4-e078001");
    assert_eq!(s.service.uptime, 86400.0);
    assert_eq!(s.service.last_updated, Timestamp(1734567999.0));
    assert_eq!(s.service.storage["/dev/shm"].mount_type, "tmpfs");
    let cam = &s.cameras["cam_a"];
    assert!(cam.detection_enabled);
    assert_eq!(cam.capture_pid, Some(430));
    assert_eq!(s.cameras["cam_b"].capture_pid, None);
    assert_eq!(s.detectors["onnx"].inference_speed, 9.41);
    assert_eq!(s.detection_fps, 1.2);
    assert!(s.extra.contains_key("cpu_usages"));
}

#[tokio::test]
async fn version_as_json_string() {
    let (server, c) = setup().await;
    Mock::given(path("/api/version"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!("0.17.1")))
        .mount(&server)
        .await;
    assert_eq!(c.version().await.unwrap(), "0.17.1");
}

#[tokio::test]
async fn reviews() {
    let (server, c) = setup().await;
    Mock::given(path("/api/review"))
        .and(query_param("severity", "alert"))
        .and(query_param("reviewed", "0"))
        .respond_with(ResponseTemplate::new(200).set_body_json(fixture("review.json")))
        .mount(&server)
        .await;
    let list = c
        .reviews(
            &ReviewsQuery::new()
                .severity(Severity::Alert)
                .reviewed(false),
        )
        .await
        .unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].severity, Severity::Alert);
    assert_eq!(list[0].data.detections, ["1734567890.123456-abc123"]);
    assert!(!list[0].in_progress());
    assert!(list[1].in_progress());
    assert!(list[1].has_been_reviewed);
    assert_eq!(list[1].data.thumb_time, Timestamp(1734567951.0));
}

#[tokio::test]
async fn mark_reviewed() {
    let (server, c) = setup().await;
    Mock::given(method("POST"))
        .and(path("/api/reviews/viewed"))
        .and(body_json(json!({"ids": ["a", "b"], "reviewed": true})))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"success": true, "message": "ok"})),
        )
        .expect(1)
        .mount(&server)
        .await;
    c.mark_reviewed(["a", "b"]).await.unwrap();
    assert!(matches!(
        c.mark_reviewed(Vec::<String>::new()).await,
        Err(Error::Config(_))
    ));
}

#[tokio::test]
async fn writes() {
    let (server, c) = setup().await;
    Mock::given(method("POST"))
        .and(path("/api/events/cam_a/doorbell/create"))
        .and(body_json(
            json!({"include_recording": true, "sub_label": "ring", "duration": null}),
        ))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(
                json!({"success": true, "message": "created", "event_id": "1.5-xyz"}),
            ),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path("/api/events/1.5-xyz/end"))
        .and(body_json(json!({"end_time": 3.25})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"success": true})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/events/1.5-xyz/sub_label"))
        .and(body_json(
            json!({"subLabel": "Alice", "subLabelScore": 0.8}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"success": true})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/events/1.5-xyz/description"))
        .and(body_json(json!({"description": "hi"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"success": true})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/api/events/1.5-xyz/retain"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"success": true})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/api/events/1.5-xyz"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"success": false, "message": "Event is in progress"})),
        )
        .expect(1)
        .mount(&server)
        .await;

    let id = c
        .create_event(
            "cam_a",
            "doorbell",
            &CreateEvent::new().sub_label("ring").open(),
        )
        .await
        .unwrap();
    assert_eq!(id, "1.5-xyz");
    c.end_event(&id, Some(Timestamp(3.25))).await.unwrap();
    c.set_sub_label(&id, "Alice", Some(0.8)).await.unwrap();
    c.set_description(&id, "hi").await.unwrap();
    #[allow(deprecated)]
    c.retain_event(&id, false).await.unwrap();
    match c.delete_event(&id).await {
        Err(Error::Rejected(m)) => assert_eq!(m, "Event is in progress"),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn recordings_send_both_bounds() {
    let (server, c) = setup().await;
    Mock::given(path("/api/cam_a/recordings"))
        .and(query_param("after", "100"))
        .and(query_param("before", "3700"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id": "100.0-r", "start_time": 100.0, "end_time": 110.0, "duration": 10.0, "segment_size": 1.5, "motion": 3, "objects": 0, "motion_heatmap": null}
        ])))
        .expect(1)
        .mount(&server)
        .await;
    let recs = c
        .recordings("cam_a", None, Some(Timestamp(3700.0)))
        .await
        .unwrap();
    assert_eq!(recs[0].duration, 10.0);
    assert_eq!(recs[0].motion, 3.0);
    // A null heatmap comes through as none.
    assert!(!recs[0].extra.contains_key("motion_heatmap"));

    let now = Timestamp::now().0;
    let reqs = server.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 1);
    drop(reqs);
    Mock::given(path("/api/cam_b/recordings"))
        .and(header_exists("user-agent"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .mount(&server)
        .await;
    c.recordings("cam_b", None, None).await.unwrap();
    let reqs = server.received_requests().await.unwrap();
    let url = &reqs.last().unwrap().url;
    let get = |k: &str| -> f64 {
        url.query_pairs()
            .find(|(n, _)| n == k)
            .unwrap()
            .1
            .parse()
            .unwrap()
    };
    assert!((get("before") - now).abs() < 60.0);
    assert!((get("before") - get("after") - 3600.0).abs() < 1e-6);
}

#[tokio::test]
async fn recording_summaries() {
    let (server, c) = setup().await;
    Mock::given(path("/api/cam_a/recordings/summary"))
        .and(query_param("timezone", "Europe/Berlin"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"events": 2, "hours": [{"hour": "13", "events": 2, "motion": 120, "objects": 4, "duration": 3600}], "day": "2026-12-24"}
        ])))
        .mount(&server)
        .await;
    Mock::given(path("/api/recordings/summary"))
        .and(query_param("cameras", "all"))
        .and(query_param("timezone", "utc"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"2026-12-24": true, "2026-12-25": true})),
        )
        .mount(&server)
        .await;
    let days = c
        .recordings_summary("cam_a", Some("Europe/Berlin"))
        .await
        .unwrap();
    assert_eq!(days[0].day, "2026-12-24");
    assert_eq!(days[0].hours[0].hour, "13");
    assert_eq!(days[0].hours[0].duration, 3600.0);
    assert_eq!(
        c.recording_days(&[], None).await.unwrap(),
        ["2026-12-24", "2026-12-25"]
    );
}

#[tokio::test]
async fn recording_summary_sorted_across_dst() {
    let (server, c) = setup().await;
    let h = |hour: &str, d: u32| json!({"hour": hour, "events": 0, "duration": d});
    Mock::given(path("/api/cam_a/recordings/summary"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"events": 0, "day": "2026-11-01", "hours": [h("01", 10), h("00", 10), h("03", 10), h("02", 10), h("01", 20)]},
            {"events": 0, "day": "2026-10-31", "hours": [h("23", 10)]},
            {"events": 0, "day": "2026-11-02", "hours": [h("05", 10)]}
        ])))
        .mount(&server)
        .await;
    let days = c.recordings_summary("cam_a", None).await.unwrap();
    let got: Vec<&str> = days
        .iter()
        .flat_map(|d| {
            std::iter::once(d.day.as_str()).chain(d.hours.iter().map(|h| h.hour.as_str()))
        })
        .collect();
    assert_eq!(
        got,
        [
            "2026-11-02",
            "05",
            "2026-11-01",
            "03",
            "02",
            "01",
            "01",
            "00",
            "2026-10-31",
            "23"
        ]
    );
    assert_eq!(days[1].hours[2].duration, 20.0);
}

#[tokio::test]
async fn recording_heatmap_kept_when_set() {
    let (server, c) = setup().await;
    Mock::given(path("/api/cam_a/recordings"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id": "1-a", "start_time": 1.0, "end_time": 2.0, "motion_heatmap": {"3": 7}}
        ])))
        .mount(&server)
        .await;
    let recs = c
        .recordings("cam_a", Some(Timestamp(0.0)), Some(Timestamp(10.0)))
        .await
        .unwrap();
    assert_eq!(recs[0].extra["motion_heatmap"], json!({"3": 7}));
}

#[tokio::test]
async fn recording_gaps() {
    let (server, c) = setup().await;
    Mock::given(path("/api/recordings/unavailable"))
        .and(query_param("after", "1000"))
        .and(query_param("before", "4600"))
        .and(query_param("cameras", "cam_a,cam b"))
        .and(query_param("scale", "5"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!([{"start_time": 1000, "end_time": 4600}])),
        )
        .expect(1)
        .mount(&server)
        .await;
    let gaps = c
        .recording_gaps(
            &["cam_a", "cam b"],
            Some(Timestamp(1000.0)),
            Some(Timestamp(4600.0)),
            Some(5.9),
        )
        .await
        .unwrap();
    assert_eq!(gaps.len(), 1);
    assert_eq!(gaps[0].start_time, Timestamp(1000.0));
    assert_eq!(
        gaps[0],
        RecordingGap::new(Timestamp(1000.0), Timestamp(4600.0))
    );

    Mock::given(path("/api/recordings/unavailable"))
        .and(query_param("cameras", "all"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .mount(&server)
        .await;
    let scale_of = |q: Option<f64>| {
        let c = &c;
        async move {
            c.recording_gaps(&[], Some(Timestamp(1.0)), Some(Timestamp(10.0)), q)
                .await
                .unwrap();
        }
    };
    scale_of(Some(0.2)).await;
    scale_of(Some(0.0)).await;
    scale_of(Some(-3.0)).await;
    scale_of(None).await;
    c.recording_gaps(&[], None, None, None).await.unwrap();
    scale_of(Some(1e21)).await;
    let reqs = server.received_requests().await.unwrap();
    let scale = |i: usize| {
        reqs[i]
            .url
            .query_pairs()
            .find(|(k, _)| k == "scale")
            .map(|(_, v)| v.into_owned())
    };
    assert_eq!(scale(1).as_deref(), Some("1"));
    assert_eq!(scale(2), None);
    assert_eq!(scale(3), None);
    assert_eq!(scale(4), None);
    let get = |k: &str| -> f64 {
        reqs[5]
            .url
            .query_pairs()
            .find(|(n, _)| n == k)
            .unwrap()
            .1
            .parse()
            .unwrap()
    };
    assert!((get("before") - Timestamp::now().0).abs() < 60.0);
    assert!((get("before") - get("after") - 3600.0).abs() < 1e-6);
    assert_eq!(scale(6).as_deref(), Some("2147483647"));
}

#[tokio::test]
async fn recording_gaps_need_bounds_in_range() {
    let (server, c) = setup().await;
    for (a, b) in [
        (Some(1.0), Some(f64::INFINITY)),
        (Some(f64::NAN), Some(10.0)),
        (Some(0.0), Some(10.0)),
        (Some(-5.0), Some(10.0)),
        (Some(1.0), Some(253_402_300_800.0)),
        (None, Some(-1.0)),
    ] {
        let err = c
            .recording_gaps(&[], a.map(Timestamp), b.map(Timestamp), None)
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Config(_)), "{err:?}");
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn recording_clip_checks_range() {
    let (server, c) = setup().await;
    for (s, e) in [(200.0, 200.0), (300.0, 200.0), (f64::NAN, 200.0)] {
        let err = c
            .recording_clip("cam", Timestamp(s), Timestamp(e))
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Config(_)), "{err:?}");
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn media() {
    let (server, c) = setup().await;
    let jpg = vec![0xff, 0xd8, 0xff, 0xe0, 1, 2, 3];
    Mock::given(path("/api/events/1.5-ab/snapshot.jpg"))
        .and(query_param("crop", "1"))
        .and(query_param("quality", "70"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(jpg.clone()))
        .mount(&server)
        .await;
    Mock::given(path("/api/events/1.5-ab/thumbnail.webp"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"RIFF".to_vec()))
        .mount(&server)
        .await;
    Mock::given(path("/api/cam_a/latest.jpg"))
        .and(query_param("height", "180"))
        .and(query_param_is_missing("crop"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(jpg.clone()))
        .mount(&server)
        .await;
    let clip = vec![7u8; 300_000];
    Mock::given(path("/api/events/1.5-ab/clip.mp4"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(clip.clone()))
        .mount(&server)
        .await;
    Mock::given(path("/api/events/none/snapshot.jpg"))
        .respond_with(
            ResponseTemplate::new(404)
                .set_body_json(json!({"success": false, "message": "Snapshot not available"})),
        )
        .mount(&server)
        .await;

    let got = c
        .event_snapshot("1.5-ab", &SnapshotOptions::new().crop(true).quality(70))
        .await
        .unwrap();
    assert_eq!(&got[..], &jpg[..]);
    assert_eq!(
        &c.event_thumbnail("1.5-ab", ThumbnailFormat::Webp)
            .await
            .unwrap()[..],
        b"RIFF"
    );
    let frame = c
        .latest_frame("cam_a", &SnapshotOptions::new().crop(true).height(180))
        .await
        .unwrap();
    assert_eq!(&frame[..2], &[0xff, 0xd8]);

    let resp = c.event_clip("1.5-ab").await.unwrap();
    let streamed: Vec<u8> = resp
        .bytes_stream()
        .try_fold(Vec::new(), |mut acc, chunk| async move {
            acc.extend_from_slice(&chunk);
            Ok(acc)
        })
        .await
        .unwrap();
    assert_eq!(streamed.len(), clip.len());

    let err = c
        .event_snapshot("none", &SnapshotOptions::new())
        .await
        .unwrap_err();
    assert!(err.is_not_found());
}

#[tokio::test]
async fn error_body_is_capped() {
    let (server, c) = setup().await;
    Mock::given(path("/api/stats"))
        .respond_with(ResponseTemplate::new(500).set_body_string("x".repeat(200_000)))
        .mount(&server)
        .await;
    match c.stats().await.unwrap_err() {
        Error::Api {
            status,
            body,
            message,
        } => {
            assert_eq!(status.as_u16(), 500);
            assert_eq!(body.len(), 64 << 10);
            assert_eq!(message, None);
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn decode_error_names_the_call() {
    let (server, c) = setup().await;
    Mock::given(path("/api/events"))
        .respond_with(ResponseTemplate::new(200).set_body_string("{not json"))
        .mount(&server)
        .await;
    let err = c.events(&EventsQuery::new()).await.unwrap_err();
    assert!(matches!(err, Error::Decode { .. }));
    assert!(err.to_string().contains("GET /events"), "{err}");
}

#[tokio::test]
async fn token_and_basic_auth() {
    let server = MockServer::start().await;
    Mock::given(path("/api/version"))
        .and(header("authorization", "Bearer t.o.k"))
        .respond_with(ResponseTemplate::new(200).set_body_string("1"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/api/stats"))
        .and(header("authorization", "Basic dXNlcjpwYXNz"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(1)
        .mount(&server)
        .await;
    let c = Client::builder(server.uri())
        .token("t.o.k")
        .build()
        .unwrap();
    assert_eq!(c.version().await.unwrap(), "1");
    let c = Client::builder(server.uri())
        .basic_auth("user", Some("pass"))
        .build()
        .unwrap();
    c.stats().await.unwrap();
}

#[tokio::test]
async fn login_on_401_shared_between_tasks() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/login"))
        .and(body_json(json!({"user": "viewer", "password": "pw"})))
        .respond_with(
            ResponseTemplate::new(200)
                .append_header(
                    "set-cookie",
                    "frigate_token=new.jwt.value; Path=/; HttpOnly",
                )
                .set_delay(Duration::from_millis(100)),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/api/version"))
        .and(header("authorization", "Bearer new.jwt.value"))
        .respond_with(ResponseTemplate::new(200).set_body_string("0.18.4"))
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(path("/api/version"))
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({"message": "unauthorized"})))
        .with_priority(5)
        .mount(&server)
        .await;

    let c = Client::builder(server.uri())
        .token("old.jwt.value")
        .login("viewer", "pw")
        .build()
        .unwrap();
    let tasks: Vec<_> = (0..8)
        .map(|_| {
            let c = c.clone();
            tokio::spawn(async move { c.version().await })
        })
        .collect();
    for t in tasks {
        assert_eq!(t.await.unwrap().unwrap(), "0.18.4");
    }
    assert_eq!(c.token().as_deref(), Some("new.jwt.value"));
}

#[tokio::test]
async fn login_failure_and_no_login() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/login"))
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({"message": "Login failed"})))
        .mount(&server)
        .await;
    Mock::given(path("/api/stats"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    let c = Client::builder(server.uri())
        .login("u", "bad")
        .build()
        .unwrap();
    let err = c.stats().await.unwrap_err();
    assert!(err.is_unauthorized());
    assert_eq!(err.to_string(), "frigate: 401 Unauthorized: Login failed");

    let plain = Client::new(&server.uri()).unwrap();
    assert!(plain.stats().await.unwrap_err().is_unauthorized());
}

#[tokio::test]
async fn login_custom_cookie_and_missing_cookie() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/login"))
        .respond_with(
            ResponseTemplate::new(200).append_header("set-cookie", "my_jwt=a.b.c; Path=/"),
        )
        .mount(&server)
        .await;
    let c = Client::builder(server.uri())
        .cookie_name("my_jwt")
        .build()
        .unwrap();
    assert_eq!(c.login("u", "p").await.unwrap(), "a.b.c");
    assert_eq!(c.token().as_deref(), Some("a.b.c"));

    let server2 = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/login"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server2)
        .await;
    let c = Client::new(&server2.uri()).unwrap();
    assert!(matches!(c.login("u", "p").await, Err(Error::NoToken)));
}

#[tokio::test]
async fn base_path_prefix() {
    let server = MockServer::start().await;
    Mock::given(path("/nvr/api/version"))
        .respond_with(ResponseTemplate::new(200).set_body_string("0.18.4"))
        .expect(1)
        .mount(&server)
        .await;
    let c = Client::new(&format!("{}/nvr/", server.uri())).unwrap();
    assert_eq!(c.version().await.unwrap(), "0.18.4");
}

#[tokio::test]
async fn failed_login_is_shared() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/login"))
        .respond_with(
            ResponseTemplate::new(401)
                .set_body_json(json!({"message": "Login failed"}))
                .set_delay(Duration::from_millis(100)),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/api/stats"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    let c = Client::builder(server.uri())
        .login("u", "bad")
        .build()
        .unwrap();
    let tasks: Vec<_> = (0..6)
        .map(|_| {
            let c = c.clone();
            tokio::spawn(async move { c.stats().await })
        })
        .collect();
    for t in tasks {
        let err = t.await.unwrap().unwrap_err();
        assert!(err.is_unauthorized(), "{err}");
    }
}

#[tokio::test]
async fn bad_ids_are_refused() {
    let (server, c) = setup().await;
    for id in ["", ".", ".."] {
        assert!(matches!(c.delete_event(id).await, Err(Error::Config(_))));
        assert!(matches!(c.event(id).await, Err(Error::Config(_))));
        assert!(matches!(
            c.latest_frame(id, &SnapshotOptions::new()).await,
            Err(Error::Config(_))
        ));
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn snapshot_options_can_turn_things_off() {
    let (server, c) = setup().await;
    Mock::given(path("/api/events/e/snapshot.jpg"))
        .and(query_param("bbox", "0"))
        .and(query_param("timestamp", "1"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![0xff, 0xd8]))
        .expect(1)
        .mount(&server)
        .await;
    let opts = SnapshotOptions::new().bounding_box(false).timestamp(true);
    c.event_snapshot("e", &opts).await.unwrap();
}

#[tokio::test]
async fn redirect_to_other_host_is_not_followed() {
    let other = MockServer::start().await;
    Mock::given(path("/api/stats"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(0)
        .mount(&other)
        .await;
    let server = MockServer::start().await;
    Mock::given(path("/api/stats"))
        .respond_with(
            ResponseTemplate::new(307)
                .append_header("location", format!("{}/api/stats", other.uri())),
        )
        .mount(&server)
        .await;
    Mock::given(path("/api/version"))
        .respond_with(ResponseTemplate::new(302).append_header("location", "/api/v2"))
        .mount(&server)
        .await;
    Mock::given(path("/api/v2"))
        .respond_with(ResponseTemplate::new(200).set_body_string("0.18.4"))
        .mount(&server)
        .await;
    let c = Client::builder(server.uri())
        .token("t.o.k")
        .build()
        .unwrap();
    let err = c.stats().await.unwrap_err();
    assert_eq!(err.status().map(|s| s.as_u16()), Some(307));
    assert_eq!(c.version().await.unwrap(), "0.18.4");
}
