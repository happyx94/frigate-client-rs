use frigate_client::{Client, Error, ReviewSummaryQuery, TimelineQuery, Timestamp};
use serde_json::json;
use wiremock::matchers::{body_json, method, path, query_param, query_param_is_missing};
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn setup() -> (MockServer, Client) {
    let server = MockServer::start().await;
    let client = Client::new(&server.uri()).unwrap();
    (server, client)
}

fn ok() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({"success": true, "message": "ok"}))
}

fn missing_route() -> ResponseTemplate {
    ResponseTemplate::new(404).set_body_json(json!({"detail": "Not Found"}))
}

#[tokio::test]
async fn labels_and_sub_labels() {
    let (server, c) = setup().await;
    Mock::given(method("GET"))
        .and(path("/api/labels"))
        .and(query_param_is_missing("camera"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!(["car", "person"])))
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/labels"))
        .and(query_param("camera", "front"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!(["person"])))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/labels"))
        .and(query_param("camera", "nope"))
        .respond_with(
            ResponseTemplate::new(403).set_body_json(
                json!({"success": false, "message": "Access denied to camera 'nope'"}),
            ),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/sub_labels"))
        .and(query_param_is_missing("split_joined"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            "Alice, Bob",
            null,
            "Carol"
        ])))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/sub_labels"))
        .and(query_param("split_joined", "1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!(["Alice", "Bob", "Carol"])))
        .expect(1)
        .mount(&server)
        .await;

    assert_eq!(c.labels(None).await.unwrap(), ["car", "person"]);
    assert_eq!(c.labels(Some("")).await.unwrap(), ["car", "person"]);
    assert_eq!(c.labels(Some("front")).await.unwrap(), ["person"]);
    let err = c.labels(Some("nope")).await.unwrap_err();
    assert_eq!(err.status().map(|s| s.as_u16()), Some(403), "{err}");
    assert_eq!(c.sub_labels(false).await.unwrap(), ["Alice, Bob", "Carol"]);
    assert_eq!(c.sub_labels(true).await.unwrap(), ["Alice", "Bob", "Carol"]);
}

#[tokio::test]
async fn recognized_license_plates() {
    let (server, c) = setup().await;
    Mock::given(method("GET"))
        .and(path("/api/recognized_license_plates"))
        .and(query_param("split_joined", "1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!(["ABC123", "XYZ9"])))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/recognized_license_plates"))
        .and(query_param_is_missing("split_joined"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!(null)))
        .expect(1)
        .mount(&server)
        .await;
    assert_eq!(
        c.recognized_license_plates(true).await.unwrap(),
        ["ABC123", "XYZ9"]
    );
    assert!(c.recognized_license_plates(false).await.unwrap().is_empty());
}

#[tokio::test]
async fn plates_on_old_server_are_unsupported() {
    let (server, c) = setup().await;
    // 0.15 has no plates route, so the request reaches the camera stream route /api/{camera_name}.
    Mock::given(path("/api/recognized_license_plates"))
        .respond_with(
            ResponseTemplate::new(404)
                .set_body_json(json!({"success": false, "message": "Camera not found"})),
        )
        .mount(&server)
        .await;
    Mock::given(path("/api/events/1.5-xyz/recognized_license_plate"))
        .respond_with(missing_route())
        .mount(&server)
        .await;
    let err = c.recognized_license_plates(false).await.unwrap_err();
    assert!(err.is_unsupported(), "{err}");
    assert_eq!(
        err.to_string(),
        "frigate: recognized license plates need Frigate 0.16 or newer"
    );
    let err = c
        .set_recognized_license_plate("1.5-xyz", "ABC123", None)
        .await
        .unwrap_err();
    assert!(err.is_unsupported(), "{err}");
}

#[tokio::test]
async fn set_recognized_license_plate() {
    let (server, c) = setup().await;
    Mock::given(method("POST"))
        .and(path("/api/events/1.5-xyz/recognized_license_plate"))
        .and(body_json(
            json!({"recognizedLicensePlate": "ABC123", "recognizedLicensePlateScore": 0.9}),
        ))
        .respond_with(ok())
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/events/1.5-xyz/recognized_license_plate"))
        .and(body_json(json!({"recognizedLicensePlate": ""})))
        .respond_with(ok())
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/events/9.9-gone/recognized_license_plate"))
        .respond_with(
            ResponseTemplate::new(404)
                .set_body_json(json!({"success": false, "message": "Event 9.9-gone not found."})),
        )
        .mount(&server)
        .await;
    c.set_recognized_license_plate("1.5-xyz", "ABC123", Some(0.9))
        .await
        .unwrap();
    c.set_recognized_license_plate("1.5-xyz", "", Some(0.9))
        .await
        .unwrap();
    let err = c
        .set_recognized_license_plate("9.9-gone", "ABC123", None)
        .await
        .unwrap_err();
    assert!(err.is_not_found() && !err.is_unsupported(), "{err}");
    // Checked before sending. No mock matches these bodies, so a request would get a 404.
    for score in [0.0, 1.5, f64::NAN] {
        assert!(matches!(
            c.set_recognized_license_plate("1.5-xyz", "ABC123", Some(score))
                .await,
            Err(Error::Config(_))
        ));
    }
    assert!(matches!(
        c.set_recognized_license_plate("1.5-xyz", &"X".repeat(101), None)
            .await,
        Err(Error::Config(_))
    ));
    assert!(matches!(
        c.set_recognized_license_plate("", "ABC123", None).await,
        Err(Error::Config(_))
    ));
}

#[tokio::test]
async fn timeline() {
    let (server, c) = setup().await;
    Mock::given(method("GET"))
        .and(path("/api/timeline"))
        .and(query_param("source_id", "1.5-xyz,2.5-abc"))
        .and(query_param("limit", "10"))
        .and(query_param_is_missing("camera"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"timestamp": 1.5, "camera": "front", "source": "tracked_object", "source_id": "1.5-xyz",
             "class_type": "visible", "data": {"label": "person", "sub_label": null,
             "box": [0.1, 0.1, 0.2, 0.4], "region": [0, 0, 0.5, 0.5], "attribute": "", "score": 0.7}},
            {"timestamp": 3.0, "camera": "front", "source": "tracked_object", "source_id": "1.5-xyz",
             "class_type": "entered_zone", "data": {"label": "person", "zones": ["porch"]}}
        ])))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/timeline"))
        .and(query_param("camera", "back"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .expect(1)
        .mount(&server)
        .await;

    let list = c
        .timeline(
            &TimelineQuery::new()
                .source_ids(["1.5-xyz", "2.5-abc"])
                .limit(10),
        )
        .await
        .unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].timestamp, Timestamp(1.5));
    assert_eq!(list[0].class_type, "visible");
    assert_eq!(list[0].data.label, "person");
    assert_eq!(list[0].data.region, [0.0, 0.0, 0.5, 0.5]);
    assert_eq!(list[1].data.zones, ["porch"]);
    assert!(
        c.timeline(&TimelineQuery::new().camera("back"))
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn review_summary() {
    let (server, c) = setup().await;
    Mock::given(method("GET"))
        .and(path("/api/review/summary"))
        .and(query_param("cameras", "front"))
        .and(query_param("timezone", "America/New_York"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "last24Hours": {"reviewed_alert": 1, "reviewed_detection": null, "total_alert": 4, "total_detection": 7},
            "2026-12-28": {"day": "2026-12-28", "reviewed_alert": 0, "reviewed_detection": 0, "total_alert": 2, "total_detection": 3},
            "2026-12-29": {"day": "2026-12-29", "reviewed_alert": 1, "reviewed_detection": 0, "total_alert": 2, "total_detection": 4}
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/review/summary"))
        .and(query_param("cameras", "nope"))
        .and(query_param_is_missing("timezone"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(1)
        .mount(&server)
        .await;

    let s = c
        .review_summary(
            &ReviewSummaryQuery::new()
                .cameras(["front"])
                .timezone("America/New_York"),
        )
        .await
        .unwrap();
    assert_eq!(s.last_24_hours.unreviewed_alerts(), 3);
    assert_eq!(s.last_24_hours.reviewed_detection, 0);
    assert_eq!(s.last_24_hours.total_detection, 7);
    assert_eq!(s.days.len(), 2);
    assert_eq!(s.days[0].day, "2026-12-29");
    assert_eq!(s.days[0].counts.total_detection, 4);
    assert_eq!(s.days[1].day, "2026-12-28");

    let none = c
        .review_summary(&ReviewSummaryQuery::new().cameras(["nope"]))
        .await
        .unwrap();
    assert!(none.days.is_empty());
    assert_eq!(none.last_24_hours.total_alert, 0);
}

#[tokio::test]
async fn delete_reviews() {
    let (server, c) = setup().await;
    Mock::given(method("POST"))
        .and(path("/api/reviews/delete"))
        .and(body_json(json!({"ids": ["a", "b"]})))
        .respond_with(ok())
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/reviews/delete"))
        .and(body_json(json!({"ids": ["c"]})))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"success": false, "message": "no"})),
        )
        .mount(&server)
        .await;
    // Repeats are sent once.
    c.delete_reviews(["a", "b", "a"]).await.unwrap();
    assert!(matches!(
        c.delete_reviews(["c"]).await,
        Err(Error::Rejected(m)) if m == "no"
    ));
    assert!(matches!(
        c.delete_reviews(Vec::<String>::new()).await,
        Err(Error::Config(_))
    ));
    assert!(matches!(
        c.delete_reviews(["a", ""]).await,
        Err(Error::Config(_))
    ));
}
