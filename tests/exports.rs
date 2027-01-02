use std::time::Duration;

use frigate_client::{Client, Error, Export, ExportOptions, ExportStream, Timestamp};
use serde_json::json;
use wiremock::matchers::{body_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const S: Timestamp = Timestamp(1_700_000_000.0);
const E: Timestamp = Timestamp(1_700_000_030.5);

async fn setup() -> (MockServer, Client) {
    let server = MockServer::start().await;
    let client = Client::new(&server.uri()).unwrap();
    (server, client)
}

fn export_json(id: &str, in_progress: bool) -> serde_json::Value {
    json!({
        "id": id, "camera": "front door", "name": "Porch", "date": 1700000000.0,
        "video_path": format!("/media/frigate/exports/{id}.mp4"),
        "thumb_path": format!("/media/frigate/clips/export/{id}.webp"),
        "in_progress": in_progress, "export_case": null
    })
}

#[tokio::test]
async fn list_and_get() {
    let (server, c) = setup().await;
    Mock::given(method("GET"))
        .and(path("/api/exports"))
        .and(header("x-cache-bypass", "1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([export_json("a_1", false)])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/exports/a_1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(export_json("a_1", true)))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/exports/nope"))
        .respond_with(
            ResponseTemplate::new(404)
                .set_body_json(json!({"success": false, "message": "Export not found"})),
        )
        .mount(&server)
        .await;
    let list = c.exports().await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].camera, "front door");
    assert_eq!(list[0].date, Timestamp(1_700_000_000.0));
    assert!(list[0].extra.contains_key("export_case"));
    assert!(c.export("a_1").await.unwrap().in_progress);
    assert!(c.export("nope").await.unwrap_err().is_not_found());
}

#[tokio::test]
async fn start_sends_body_and_reads_id() {
    let (server, c) = setup().await;
    Mock::given(method("POST"))
        .and(path("/api/export/front%20door/start/1700000000/end/1700000030.5"))
        .and(body_json(json!({"source": "preview", "name": "Porch"})))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({
            "success": true, "message": "Export queued.", "export_id": "front_door_abc123", "status": "queued"
        })))
        .expect(1)
        .mount(&server)
        .await;
    let id = c
        .start_export(
            "front door",
            S,
            E,
            &ExportOptions::new().name("Porch").preview(true),
        )
        .await
        .unwrap();
    assert_eq!(id, "front_door_abc123");
}

#[tokio::test]
async fn start_checks_bounds_before_sending() {
    let (server, c) = setup().await;
    for (s, e) in [
        (S, S),
        (E, S),
        (Timestamp(0.0), E),
        (Timestamp(-1.0), E),
        (S, Timestamp(253_402_300_800.0)),
        (Timestamp(f64::NAN), E),
        (S, Timestamp(f64::INFINITY)),
    ] {
        let err = c
            .start_export("cam", s, e, &ExportOptions::new())
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Config(_)), "{s} {e}: {err:?}");
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn start_errors() {
    let (server, c) = setup().await;
    Mock::given(method("POST"))
        .and(path("/api/export/cam/start/1700000000/end/1700000030.5"))
        .respond_with(ResponseTemplate::new(400).set_body_json(
            json!({"success": false, "message": "No recordings found for time range"}),
        ))
        .mount(&server)
        .await;
    let err = c
        .start_export("cam", S, E, &ExportOptions::new())
        .await
        .unwrap_err();
    assert_eq!(err.status().map(|s| s.as_u16()), Some(400));
    assert!(err.to_string().contains("No recordings"), "{err}");

    Mock::given(method("POST"))
        .and(path("/api/export/odd/start/1700000000/end/1700000030.5"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"success": true})))
        .mount(&server)
        .await;
    let err = c
        .start_export("odd", S, E, &ExportOptions::new())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Rejected(_)), "{err:?}");
}

#[tokio::test]
async fn timelapse_uses_custom_endpoint() {
    let (server, c) = setup().await;
    Mock::given(method("POST"))
        .and(path(
            "/api/export/custom/cam/start/1700000000/end/1700000030.5",
        ))
        .and(body_json(json!({"source": "recordings"})))
        .respond_with(
            ResponseTemplate::new(202)
                .set_body_json(json!({"success": true, "export_id": "cam_x"})),
        )
        .expect(1)
        .mount(&server)
        .await;
    let id = c
        .start_export("cam", S, E, &ExportOptions::new().timelapse(true))
        .await
        .unwrap();
    assert_eq!(id, "cam_x");
}

#[tokio::test]
async fn timelapse_falls_back_on_older_servers() {
    let (server, c) = setup().await;
    Mock::given(method("POST"))
        .and(path(
            "/api/export/custom/cam/start/1700000000/end/1700000030.5",
        ))
        .respond_with(ResponseTemplate::new(404).set_body_json(json!({"detail": "Not Found"})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/export/cam/start/1700000000/end/1700000030.5"))
        .and(body_json(
            json!({"source": "recordings", "playback": "timelapse_25x"}),
        ))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"success": true, "export_id": "cam_y"})),
        )
        .expect(1)
        .mount(&server)
        .await;
    let id = c
        .start_export("cam", S, E, &ExportOptions::new().timelapse(true))
        .await
        .unwrap();
    assert_eq!(id, "cam_y");

    // A 404 from Frigate itself, such as an unknown camera, is not a missing route.
    Mock::given(method("POST"))
        .and(path(
            "/api/export/custom/nocam/start/1700000000/end/1700000030.5",
        ))
        .respond_with(
            ResponseTemplate::new(404).set_body_json(
                json!({"success": false, "message": "nocam is not a valid camera."}),
            ),
        )
        .expect(1)
        .mount(&server)
        .await;
    let err = c
        .start_export("nocam", S, E, &ExportOptions::new().timelapse(true))
        .await
        .unwrap_err();
    assert!(err.is_not_found(), "{err:?}");
}

#[tokio::test]
async fn wait_until_done() {
    let (server, c) = setup().await;
    // Queued: no row yet, then in progress, then done.
    Mock::given(method("GET"))
        .and(path("/api/exports/cam_q"))
        .respond_with(
            ResponseTemplate::new(404)
                .set_body_json(json!({"success": false, "message": "Export not found"})),
        )
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/jobs/export/cam_q"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"id": "cam_q", "status": "queued"})),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/exports/cam_q"))
        .respond_with(ResponseTemplate::new(200).set_body_json(export_json("cam_q", true)))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/exports/cam_q"))
        .respond_with(ResponseTemplate::new(200).set_body_json(export_json("cam_q", false)))
        .mount(&server)
        .await;
    let e = c
        .wait_for_export("cam_q", Duration::from_millis(10), Duration::from_secs(10))
        .await
        .unwrap();
    assert!(!e.in_progress);
}

#[tokio::test]
async fn wait_reports_failed_jobs() {
    let (server, c) = setup().await;
    Mock::given(method("GET"))
        .and(path("/api/exports/cam_f"))
        .respond_with(ResponseTemplate::new(404).set_body_json(json!({"success": false})))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/jobs/export/cam_f"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"id": "cam_f", "status": "failed", "error_message": "ffmpeg exited"}),
        ))
        .mount(&server)
        .await;
    let err = c
        .wait_for_export("cam_f", Duration::from_millis(10), Duration::from_secs(10))
        .await
        .unwrap_err();
    match err {
        Error::ExportFailed {
            id,
            status,
            message,
        } => {
            assert_eq!(
                (id.as_str(), status.as_str(), message.as_str()),
                ("cam_f", "failed", "ffmpeg exited")
            );
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn wait_times_out() {
    let (server, c) = setup().await;
    Mock::given(method("GET"))
        .and(path("/api/exports/cam_s"))
        .respond_with(ResponseTemplate::new(200).set_body_json(export_json("cam_s", true)))
        .mount(&server)
        .await;
    let err = c
        .wait_for_export(
            "cam_s",
            Duration::from_millis(10),
            Duration::from_millis(200),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Timeout(_)), "{err:?}");

    // Older servers have no jobs API: a missing export keeps the wait going.
    Mock::given(method("GET"))
        .and(path("/api/exports/cam_old"))
        .respond_with(ResponseTemplate::new(404).set_body_json(json!({"success": false})))
        .mount(&server)
        .await;
    let err = c
        .wait_for_export("cam_old", Duration::ZERO, Duration::from_millis(300))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Timeout(_)), "{err:?}");
}

#[tokio::test]
async fn rename_by_version() {
    let (server, c) = setup().await;
    Mock::given(method("GET"))
        .and(path("/api/version"))
        .respond_with(ResponseTemplate::new(200).set_body_string("0.18.4-1a2b3c"))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("PATCH"))
        .and(path("/api/export/cam_1/rename"))
        .and(body_json(json!({"name": "New name"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"success": true})))
        .expect(1)
        .mount(&server)
        .await;
    c.rename_export("cam_1", "New name").await.unwrap();

    Mock::given(method("GET"))
        .and(path("/api/version"))
        .respond_with(ResponseTemplate::new(200).set_body_string("0.15.2-abc"))
        .mount(&server)
        .await;
    Mock::given(method("PATCH"))
        .and(path("/api/export/cam_1/New%20name"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"success": true})))
        .expect(1)
        .mount(&server)
        .await;
    c.rename_export("cam_1", "New name").await.unwrap();
    assert!(matches!(
        c.rename_export("cam_1", "a/b").await.unwrap_err(),
        Error::Config(_)
    ));
    assert!(matches!(
        c.rename_export("cam_1", "").await.unwrap_err(),
        Error::Config(_)
    ));
}

#[tokio::test]
async fn wait_ends_when_neither_export_nor_job_exists() {
    let (server, c) = setup().await;
    for p in ["/api/exports/cam_gone", "/api/jobs/export/cam_gone"] {
        Mock::given(method("GET"))
            .and(path(p))
            .respond_with(
                ResponseTemplate::new(404)
                    .set_body_json(json!({"success": false, "message": "Not found"})),
            )
            .mount(&server)
            .await;
    }
    let err = c
        .wait_for_export("cam_gone", Duration::from_millis(10), Duration::MAX)
        .await
        .unwrap_err();
    assert!(err.is_not_found(), "{err:?}");
}

#[tokio::test]
async fn delete_falls_back_to_old_route() {
    let (server, c) = setup().await;
    Mock::given(method("POST"))
        .and(path("/api/exports/delete"))
        .and(body_json(json!({"ids": ["new_1"]})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"success": true})))
        .expect(1)
        .mount(&server)
        .await;
    c.delete_export("new_1").await.unwrap();

    Mock::given(method("POST"))
        .and(path("/api/exports/delete"))
        .and(body_json(json!({"ids": ["old_1"]})))
        .respond_with(
            ResponseTemplate::new(405).set_body_json(json!({"detail": "Method Not Allowed"})),
        )
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/api/export/old_1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"success": true})))
        .expect(1)
        .mount(&server)
        .await;
    c.delete_export("old_1").await.unwrap();

    Mock::given(method("POST"))
        .and(path("/api/exports/delete"))
        .and(body_json(json!({"ids": ["busy"]})))
        .respond_with(ResponseTemplate::new(400).set_body_json(
            json!({"success": false, "message": "Export busy is still in progress"}),
        ))
        .mount(&server)
        .await;
    assert_eq!(
        c.delete_export("busy")
            .await
            .unwrap_err()
            .status()
            .map(|s| s.as_u16()),
        Some(400)
    );
}

#[tokio::test]
async fn video_is_streamed_past_the_cap() {
    let server = MockServer::start().await;
    let c = Client::builder(format!("{}/frigate", server.uri()))
        .max_response_size(Some(100))
        .build()
        .unwrap();
    let body = vec![7u8; 5000];
    Mock::given(method("GET"))
        .and(path("/frigate/exports/cam_v.mp4"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(body.clone()))
        .expect(1)
        .mount(&server)
        .await;
    let e: Export = serde_json::from_value(json!({
        "id": "cam_v", "video_path": "/media/frigate/exports/cam_v.mp4"
    }))
    .unwrap();
    assert_eq!(
        c.export_video_url(&e).unwrap(),
        format!("{}/frigate/exports/cam_v.mp4", server.uri())
    );
    let got = c.export_video(&e).await.unwrap().bytes().await.unwrap();
    assert_eq!(got.len(), body.len());

    let none: Export = serde_json::from_value(json!({"id": "cam_n"})).unwrap();
    assert!(matches!(
        c.export_video_url(&none).unwrap_err(),
        Error::Config(_)
    ));
}

#[tokio::test]
async fn start_sends_stream_only_when_set() {
    let (server, c) = setup().await;
    let queued = || {
        ResponseTemplate::new(202).set_body_json(json!({
            "success": true, "message": "Export queued.", "export_id": "cam_s", "status": "queued"
        }))
    };
    Mock::given(method("POST"))
        .and(path("/api/export/cam/start/1700000000/end/1700000030.5"))
        .and(body_json(json!({"source": "recordings", "stream": "sub"})))
        .respond_with(queued())
        .expect(1)
        .mount(&server)
        .await;
    // Left out when not set, so older servers get the same body as before.
    Mock::given(method("POST"))
        .and(path("/api/export/cam/start/1700000000/end/1700000030.5"))
        .and(body_json(json!({"source": "recordings", "name": "x"})))
        .respond_with(queued())
        .expect(1)
        .mount(&server)
        .await;
    // The custom endpoint used for timelapses takes no stream.
    Mock::given(method("POST"))
        .and(path(
            "/api/export/custom/cam/start/1700000000/end/1700000030.5",
        ))
        .and(body_json(json!({"source": "recordings"})))
        .respond_with(queued())
        .expect(1)
        .mount(&server)
        .await;
    for opts in [
        ExportOptions::new().stream(ExportStream::Sub),
        ExportOptions::new().name("x"),
        ExportOptions::new()
            .timelapse(true)
            .stream(ExportStream::Main),
    ] {
        assert_eq!(c.start_export("cam", S, E, &opts).await.unwrap(), "cam_s");
    }
}
