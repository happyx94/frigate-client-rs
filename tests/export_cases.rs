use frigate_client::{
    BatchExportItem, BatchExportOptions, Client, Error, Export, ExportCaseUpdate, ExportOptions,
    ExportStream, ExportsQuery, MAX_BATCH_EXPORTS, Timestamp,
};
use serde_json::json;
use wiremock::matchers::{header, method, path, path_regex};
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn setup() -> (MockServer, Client) {
    let server = MockServer::start().await;
    let client = Client::new(&server.uri()).unwrap();
    (server, client)
}

fn ok() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({"success": true, "message": "ok"}))
}

#[test]
fn case_field() {
    for raw in [
        json!({"id": "x", "export_case": "case1"}),
        json!({"id": "x", "export_case": {"id": "case1", "name": "n", "created_at": "2026-12-28 10:00:00"}}),
        json!({"id": "x", "export_case_id": "case1"}),
    ] {
        let e: Export = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(
            (e.id.as_str(), e.case_id.as_deref()),
            ("x", Some("case1")),
            "{raw}"
        );
    }
    let e: Export =
        serde_json::from_value(json!({"id": "x", "name": "Gate", "export_case": null})).unwrap();
    assert_eq!((e.name.as_str(), e.case_id), ("Gate", None));
    assert!(e.extra.contains_key("export_case"));

    // Encoding and decoding again keeps the case.
    let e: Export = serde_json::from_value(json!({"id": "x", "export_case_id": "case1"})).unwrap();
    let back: Export = serde_json::from_str(&serde_json::to_string(&e).unwrap()).unwrap();
    assert_eq!(back, e);
}

#[tokio::test]
async fn export_falls_back_to_list_on_500() {
    let (server, c) = setup().await;
    Mock::given(method("GET"))
        .and(path_regex("^/api/exports/(in_case|gone)$"))
        .respond_with(ResponseTemplate::new(500).set_body_string("Internal Server Error"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/exports"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id": "in_case", "camera": "cam", "export_case": "c1", "in_progress": false}
        ])))
        .mount(&server)
        .await;
    let e = c.export("in_case").await.unwrap();
    assert_eq!(e.case_id.as_deref(), Some("c1"));
    let err = c.export("gone").await.unwrap_err();
    assert_eq!(err.status().map(|s| s.as_u16()), Some(500), "{err}");
}

#[tokio::test]
async fn find_exports_filters_on_both_sides() {
    let (server, c) = setup().await;
    // Like a server before 0.18, which ignores the filters.
    Mock::given(method("GET"))
        .and(path("/api/exports"))
        .and(header("x-cache-bypass", "1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id": "a", "camera": "cam1", "date": 100, "export_case": "c1"},
            {"id": "b", "camera": "cam2", "date": 200, "export_case": null},
            {"id": "c", "camera": "cam1", "date": 300, "export_case": "c2"}
        ])))
        .mount(&server)
        .await;
    let cases = [
        (ExportsQuery::new(), "a,b,c", ""),
        (ExportsQuery::new().case_id("c1"), "a", "export_case_id=c1"),
        (
            ExportsQuery::new().unassigned(),
            "b",
            "export_case_id=unassigned",
        ),
        (
            ExportsQuery::new().cameras(["cam1", "x"]),
            "a,c",
            "cameras=cam1%2Cx",
        ),
        (
            ExportsQuery::new().after(200.0).before(300.0),
            "b,c",
            "start_date=200&end_date=300",
        ),
    ];
    for (q, want, query) in cases {
        let got: Vec<String> = c
            .find_exports(&q)
            .await
            .unwrap()
            .into_iter()
            .map(|e| e.id)
            .collect();
        assert_eq!(got.join(","), want, "{q:?}");
        let reqs = server.received_requests().await.unwrap();
        assert_eq!(reqs.last().unwrap().url.query().unwrap_or(""), query);
    }
}

#[tokio::test]
async fn case_calls() {
    let (server, c) = setup().await;
    let case = json!({"id": "c1", "name": "Porch", "description": null, "created_at": 1766900000.5, "updated_at": 1766900001});
    Mock::given(method("GET"))
        .and(path("/api/cases"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([case.clone()])))
        .mount(&server)
        .await;
    Mock::given(path("/api/cases/c1"))
        .and(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_json(case.clone()))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/cases"))
        .respond_with(ResponseTemplate::new(200).set_body_json(case.clone()))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/cases/nope"))
        .respond_with(
            ResponseTemplate::new(404)
                .set_body_json(json!({"success": false, "message": "Export case not found"})),
        )
        .mount(&server)
        .await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ok())
        .mount(&server)
        .await;

    let list = c.export_cases().await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].name, "Porch");
    assert_eq!(list[0].created_at, Timestamp(1_766_900_000.5));
    assert_eq!(list[0].description, "");
    assert_eq!(c.export_case("c1").await.unwrap().id, "c1");
    let err = c.export_case("nope").await.unwrap_err();
    assert!(err.is_not_found() && !err.is_unsupported(), "{err:?}");
    c.create_export_case("Porch", Some("boxes")).await.unwrap();
    c.update_export_case(
        "c1",
        &ExportCaseUpdate::new().name("Porch 2").description(""),
    )
    .await
    .unwrap();
    c.delete_export_case("c1", false).await.unwrap();
    c.delete_export_case("c1", true).await.unwrap();
    c.assign_exports(Some("c1"), &["a", "b"]).await.unwrap();
    c.assign_exports(None, &["a"]).await.unwrap();

    let got: Vec<(String, String, String, serde_json::Value)> = server
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .map(|r| {
            let body = if r.body.is_empty() {
                serde_json::Value::Null
            } else {
                serde_json::from_slice(&r.body).unwrap()
            };
            (
                r.method.to_string(),
                r.url.path().to_owned(),
                r.url.query().unwrap_or("").to_owned(),
                body,
            )
        })
        .collect();
    let want = [
        ("GET", "/api/cases", "", json!(null)),
        ("GET", "/api/cases/c1", "", json!(null)),
        ("GET", "/api/cases/nope", "", json!(null)),
        (
            "POST",
            "/api/cases",
            "",
            json!({"name": "Porch", "description": "boxes"}),
        ),
        (
            "PATCH",
            "/api/cases/c1",
            "",
            json!({"name": "Porch 2", "description": ""}),
        ),
        ("DELETE", "/api/cases/c1", "", json!(null)),
        (
            "DELETE",
            "/api/cases/c1",
            "delete_exports=true",
            json!(null),
        ),
        (
            "POST",
            "/api/exports/reassign",
            "",
            json!({"ids": ["a", "b"], "export_case_id": "c1"}),
        ),
        (
            "POST",
            "/api/exports/reassign",
            "",
            json!({"ids": ["a"], "export_case_id": null}),
        ),
    ];
    assert_eq!(got.len(), want.len(), "{got:?}");
    let sent = want.len();
    for (g, w) in got.iter().zip(want) {
        assert_eq!(
            (g.0.as_str(), g.1.as_str(), g.2.as_str(), &g.3),
            (w.0, w.1, w.2, &w.3)
        );
    }

    // Argument checks happen before anything is sent.
    let empty: [&str; 0] = [];
    for err in [
        c.update_export_case("c1", &ExportCaseUpdate::new()).await,
        c.update_export_case("c1", &ExportCaseUpdate::new().name(""))
            .await,
        c.assign_exports(Some("c1"), &empty).await,
        c.assign_exports(Some("c1"), &[""]).await,
        c.delete_exports(&empty).await,
        c.delete_exports(&["a", ""]).await,
        c.delete_export_case("", false).await,
        c.create_export_case("", None).await.map(drop),
    ] {
        assert!(matches!(err, Err(Error::Config(_))), "{err:?}");
    }
    assert_eq!(server.received_requests().await.unwrap().len(), sent);
}

#[tokio::test]
async fn unsupported_on_older_servers() {
    // A 0.17 server: no /cases route at all, and the 0.18 POST routes collide with
    // GET /exports/{id}.
    let (server, c) = setup().await;
    Mock::given(method("POST"))
        .and(path_regex("^/api/exports/"))
        .respond_with(
            ResponseTemplate::new(405).set_body_json(json!({"detail": "Method Not Allowed"})),
        )
        .mount(&server)
        .await;
    Mock::given(path("/api/version"))
        .respond_with(ResponseTemplate::new(200).set_body_string("0.17.1-abc"))
        .mount(&server)
        .await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(404).set_body_json(json!({"detail": "Not Found"})))
        .mount(&server)
        .await;
    let (s, e) = (Timestamp(100.0), Timestamp(200.0));
    let errs = [
        c.export_cases().await.map(drop),
        c.create_export_case("x", None).await.map(drop),
        c.export_jobs().await.map(drop),
        c.start_exports(
            &[BatchExportItem::new("cam", s, e)],
            &BatchExportOptions::new(),
        )
        .await
        .map(drop),
        c.start_export("cam", s, e, &ExportOptions::new().case_id("c1"))
            .await
            .map(drop),
        c.assign_exports(Some("c1"), &["a"]).await,
        c.delete_export_case("c1", false).await,
        c.update_export_case("c1", &ExportCaseUpdate::new().name("x"))
            .await,
        c.export_case_archive("c1").await.map(drop),
    ];
    for (i, err) in errs.into_iter().enumerate() {
        let err = err.unwrap_err();
        assert!(err.is_unsupported(), "call {i}: {err:?}");
        assert!(
            !err.is_not_found() && err.status().is_none(),
            "call {i}: {err:?}"
        );
        assert!(err.to_string().contains("0.18"), "{err}");
    }
    // The case was never sent to the old server.
    let posts = server
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.url.path().starts_with("/api/export/"))
        .count();
    assert_eq!(posts, 0);
}

#[tokio::test]
async fn delete_exports_falls_back_one_at_a_time() {
    let (server, c) = setup().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(405).set_body_json(json!({"detail": "Method Not Allowed"})),
        )
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/api/export/bad"))
        .respond_with(
            ResponseTemplate::new(404)
                .set_body_json(json!({"success": false, "message": "Export not found."})),
        )
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .respond_with(ok())
        .mount(&server)
        .await;
    let err = c.delete_exports(&["a", "bad", "c"]).await.unwrap_err();
    assert!(err.is_not_found(), "{err:?}");
    let got: Vec<String> = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| format!("{} {}", r.method, r.url.path()))
        .collect();
    assert_eq!(
        got,
        [
            "POST /api/exports/delete",
            "DELETE /api/export/a",
            "DELETE /api/export/bad"
        ]
    );
}

#[tokio::test]
async fn export_jobs() {
    let (server, c) = setup().await;
    Mock::given(method("GET"))
        .and(path("/api/jobs/export"))
        .and(header("x-cache-bypass", "1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([{
            "id": "cam_x", "job_type": "export", "status": "running", "camera": "cam", "name": null,
            "export_case_id": "c1", "request_start_time": 100, "request_end_time": 200,
            "start_time": 150.5, "end_time": null, "error_message": null, "results": null,
            "current_step": "encoding", "progress_percent": 42.5
        }])))
        .mount(&server)
        .await;
    let jobs = c.export_jobs().await.unwrap();
    assert_eq!(jobs.len(), 1);
    let j = &jobs[0];
    assert_eq!(
        (j.status.as_str(), j.job_type.as_str(), j.case_id.as_deref()),
        ("running", "export", Some("c1"))
    );
    assert_eq!(
        (j.request_start, j.request_end),
        (Timestamp(100.0), Timestamp(200.0))
    );
    assert_eq!(j.progress_percent, 42.5);
    assert!(j.end_time.is_zero());
}

fn batch_answer() -> ResponseTemplate {
    ResponseTemplate::new(202).set_body_json(json!({
        "export_case_id": "newcase", "export_ids": ["cam_a"], "results": [
            {"camera": "cam", "export_id": "cam_a", "success": true, "status": "queued", "error": null, "item_index": 0, "client_item_id": "one"},
            {"camera": "cam", "export_id": null, "success": false, "status": null, "error": "No recordings found for time range", "item_index": 1, "client_item_id": null}
        ]
    }))
}

#[tokio::test]
async fn start_exports() {
    let (server, c) = setup().await;
    Mock::given(method("POST"))
        .and(path("/api/exports/batch"))
        .respond_with(batch_answer())
        .mount(&server)
        .await;
    let items = [
        BatchExportItem::new("cam", Timestamp(100.0), Timestamp(160.5))
            .name("first")
            .client_item_id("one"),
        BatchExportItem::new("cam", Timestamp(1000.0), Timestamp(1060.0)),
    ];
    let res = c
        .start_exports(
            &items,
            &BatchExportOptions::new().new_case("Porch", Some("boxes")),
        )
        .await
        .unwrap();
    assert_eq!(res.case_id.as_deref(), Some("newcase"));
    assert_eq!(res.export_ids, ["cam_a"]);
    assert_eq!(res.results.len(), 2);
    assert!(res.results[0].success && res.results[0].client_item_id.as_deref() == Some("one"));
    let r1 = &res.results[1];
    assert!(!r1.success && r1.item_index == 1 && r1.error.is_some() && r1.export_id.is_none());

    assert_eq!(
        body(&server, 0).await,
        json!({
            "items": [
                {"camera": "cam", "start_time": 100.0, "end_time": 160.5, "friendly_name": "first", "client_item_id": "one"},
                {"camera": "cam", "start_time": 1000.0, "end_time": 1060.0}
            ],
            "new_case_name": "Porch",
            "new_case_description": "boxes"
        })
    );

    // An existing case wins over a new one.
    let mut opts = BatchExportOptions::new().new_case("ignored", None);
    opts.case_id = Some("c1".into());
    c.start_exports(&items[..1], &opts).await.unwrap();
    let b = body(&server, 1).await;
    assert_eq!(b["export_case_id"], "c1");
    assert!(b.get("new_case_name").is_none(), "{b}");

    let bad: [Vec<BatchExportItem>; 5] = [
        vec![],
        vec![
            BatchExportItem::new("cam", Timestamp(100.0), Timestamp(200.0));
            MAX_BATCH_EXPORTS + 1
        ],
        vec![BatchExportItem::new("", Timestamp(100.0), Timestamp(200.0))],
        vec![BatchExportItem::new(
            "cam",
            Timestamp(200.0),
            Timestamp(100.0),
        )],
        vec![BatchExportItem::new(
            "cam",
            Timestamp(0.0),
            Timestamp(100.0),
        )],
    ];
    for b in bad {
        let err = c
            .start_exports(&b, &BatchExportOptions::new())
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Config(_)), "{err:?}");
    }
    assert_eq!(server.received_requests().await.unwrap().len(), 2);

    // Exactly the cap goes through.
    let full =
        vec![BatchExportItem::new("cam", Timestamp(100.0), Timestamp(200.0)); MAX_BATCH_EXPORTS];
    c.start_exports(&full, &BatchExportOptions::new())
        .await
        .unwrap();
    assert_eq!(
        body(&server, 2).await["items"].as_array().unwrap().len(),
        MAX_BATCH_EXPORTS
    );
}

#[tokio::test]
async fn start_export_with_case() {
    let (server, c) = setup().await;
    Mock::given(path("/api/version"))
        .respond_with(ResponseTemplate::new(200).set_body_string("0.18.4-abc"))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/export/cam/start/100/end/200"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "success": true, "message": "Export queued.", "export_id": "cam_q", "status": "queued"
        })))
        .mount(&server)
        .await;
    let id = c
        .start_export(
            "cam",
            Timestamp(100.0),
            Timestamp(200.0),
            &ExportOptions::new().case_id("c1"),
        )
        .await
        .unwrap();
    assert_eq!(id, "cam_q");
    let reqs = server.received_requests().await.unwrap();
    let post = reqs.iter().find(|r| r.method.as_str() == "POST").unwrap();
    let body: serde_json::Value = serde_json::from_slice(&post.body).unwrap();
    assert_eq!(body["export_case_id"], "c1");
}

#[tokio::test]
async fn thumbnail_and_archive() {
    let (server, c) = setup().await;
    Mock::given(method("GET"))
        .and(path("/clips/export/cam_ab12cd.webp"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"RIFF0000WEBP".to_vec()))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/cases/c1/download"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"PK\x03\x04zip".to_vec()))
        .mount(&server)
        .await;
    let thumb = |p: &str| {
        let mut e = Export::default();
        e.id = "cam_ab12cd".into();
        e.thumb_path = p.into();
        e
    };
    let e = thumb("/media/frigate/clips/export/cam_ab12cd.webp");
    let u = c.export_thumbnail_url(&e).unwrap();
    assert_eq!(u, format!("{}/clips/export/cam_ab12cd.webp", server.uri()));
    assert_eq!(&c.export_thumbnail(&e).await.unwrap()[..], b"RIFF0000WEBP");
    // A path outside the media root still maps to the export thumbnail folder.
    for p in ["/elsewhere/x.webp", "/media/frigate/clips/../../etc/x.webp"] {
        let u = c.export_thumbnail_url(&thumb(p)).unwrap();
        assert!(u.ends_with("/clips/export/x.webp"), "{p}: {u}");
    }
    assert_eq!(c.export_thumbnail_url(&thumb("")), None);
    assert_eq!(
        c.export_thumbnail_url(&thumb("/media/frigate/clips/..")),
        None
    );
    // Imported exports get a JPEG, and a path inside clips is cleaned first.
    assert!(
        c.export_thumbnail_url(&thumb("/media/frigate/clips/export/./../export/y.jpg"))
            .unwrap()
            .ends_with("/clips/export/y.jpg")
    );
    assert_eq!(c.export_thumbnail_url(&thumb("/media/")), None);
    assert!(matches!(
        c.export_thumbnail(&thumb("")).await,
        Err(Error::Config(_))
    ));

    assert_eq!(
        c.export_case_archive_url("c1").unwrap(),
        format!("{}/api/cases/c1/download", server.uri())
    );
    let zip = c.export_case_archive("c1").await.unwrap();
    let b = zip.bytes().await.unwrap();
    assert!(b.starts_with(b"PK\x03\x04"));
    assert!(c.export_case_archive("").await.is_err());

    // A real 0.18 404 stays a plain not-found error.
    Mock::given(method("GET"))
        .and(path("/api/cases/empty/download"))
        .respond_with(
            ResponseTemplate::new(404)
                .set_body_json(json!({"success": false, "message": "No exports available"})),
        )
        .mount(&server)
        .await;
    let err = c.export_case_archive("empty").await.unwrap_err();
    assert!(err.is_not_found() && !err.is_unsupported(), "{err:?}");
}

#[tokio::test]
async fn only_a_bare_route_404_is_unsupported() {
    let (server, c) = setup().await;
    Mock::given(path("/api/cases/empty"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    Mock::given(path("/api/cases/html"))
        .respond_with(ResponseTemplate::new(404).set_body_string("<html>404 Not Found</html>"))
        .mount(&server)
        .await;
    Mock::given(path("/api/cases/route"))
        .respond_with(ResponseTemplate::new(404).set_body_json(json!({"detail": "Not Found"})))
        .mount(&server)
        .await;
    for id in ["empty", "html"] {
        let err = c.export_case(id).await.unwrap_err();
        assert!(err.is_not_found() && !err.is_unsupported(), "{id}: {err:?}");
    }
    let err = c.export_case("route").await.unwrap_err();
    assert!(err.is_unsupported(), "{err:?}");
    // The server's answer is the source, not part of the message.
    assert_eq!(
        err.to_string(),
        "frigate: export cases need Frigate 0.18 or newer"
    );
    let source = std::error::Error::source(&err).unwrap();
    assert!(source.to_string().contains("404"), "{source}");
}

#[tokio::test]
async fn repeated_ids_are_sent_once() {
    let (server, c) = setup().await;
    Mock::given(method("POST"))
        .respond_with(ok())
        .mount(&server)
        .await;
    c.delete_exports(&["a", "b", "a", "c", "b"]).await.unwrap();
    c.assign_exports(Some("c1"), &["x", "x"]).await.unwrap();
    assert_eq!(body(&server, 0).await, json!({"ids": ["a", "b", "c"]}));
    assert_eq!(
        body(&server, 1).await,
        json!({"ids": ["x"], "export_case_id": "c1"})
    );
}

async fn body(server: &MockServer, n: usize) -> serde_json::Value {
    let reqs = server.received_requests().await.unwrap();
    serde_json::from_slice(&reqs[n].body).unwrap()
}

#[tokio::test]
async fn start_exports_sends_stream_only_when_set() {
    let (server, c) = setup().await;
    Mock::given(method("POST"))
        .and(path("/api/exports/batch"))
        .respond_with(batch_answer())
        .mount(&server)
        .await;
    let items = [BatchExportItem::new(
        "cam",
        Timestamp(100.0),
        Timestamp(200.0),
    )];
    c.start_exports(
        &items,
        &BatchExportOptions::new().stream(ExportStream::Auto),
    )
    .await
    .unwrap();
    assert_eq!(body(&server, 0).await["stream"], "auto");
    c.start_exports(&items, &BatchExportOptions::new())
        .await
        .unwrap();
    assert!(body(&server, 1).await.get("stream").is_none());
}
