use frigate_client::Severity;
use frigate_client::messages::{
    Availability, DEFAULT_TOPIC_PREFIX, EventMessage, Message, MessageError, MessageType,
    ReviewMessage, ScoredName, TrackedObject, TrackedObjectUpdate, UpdateType, decode_mqtt,
    decode_ws,
};

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

fn event(m: Message) -> EventMessage {
    match m {
        Message::Event(e) => *e,
        other => panic!("got {other:?}"),
    }
}

fn review(m: Message) -> ReviewMessage {
    match m {
        Message::Review(r) => *r,
        other => panic!("got {other:?}"),
    }
}

#[test]
fn mqtt_event() {
    let ev = event(
        decode_mqtt(
            DEFAULT_TOPIC_PREFIX,
            "frigate/events",
            &fixture("mqtt_events.json"),
        )
        .unwrap(),
    );
    assert_eq!(ev.r#type, MessageType::Update);
    assert_eq!(ev.after.id, "1607123955.475377-mxklsc");
    assert_eq!(ev.after.camera, "front_door");
    assert_eq!(ev.before.sub_label, None);
    assert_eq!(
        ev.after.sub_label,
        Some(ScoredName::new("John Smith", 0.79))
    );
    assert_eq!(ev.after.end_time, None);
    let snap = ev.after.snapshot.as_ref().unwrap();
    assert_eq!(snap.score, 0.77546);
    assert_eq!(snap.r#box.len(), 4);
    assert_eq!(ev.after.attributes["face"], 0.86);
    assert_eq!(ev.after.current_attributes.len(), 1);
    assert_eq!(ev.after.current_attributes[0].label, "face");
    assert_eq!(
        ev.after.recognized_license_plate.as_ref().unwrap().name,
        "ABC12345"
    );
    assert_eq!(ev.after.plate_score(), 0.933451);
    assert!(ev.after.active && !ev.after.stationary);
    assert_eq!(ev.after.position_changes, 2);
    assert_eq!(ev.after.average_estimated_speed, 14.31);
    assert!((ev.after.start_time.as_secs() - 1607123955.475377).abs() < 1e-6);
    assert!(ev.zones_entered().is_empty());
    // Fields the struct doesn't list are kept.
    assert!(ev.after.extra.contains_key("thumbnail"));
}

#[test]
fn plate_as_pair() {
    let o: TrackedObject = serde_json::from_str(
        r#"{"id":"x","recognized_license_plate":["7XYZ123",0.91],"sub_label":["delivery",null],"end_time":1607123999.5}"#,
    )
    .unwrap();
    assert_eq!(
        o.recognized_license_plate,
        Some(ScoredName::new("7XYZ123", 0.91))
    );
    assert_eq!(o.plate_score(), 0.91);
    assert_eq!(o.sub_label, Some(ScoredName::new("delivery", 0.0)));
    assert_eq!(o.end_time.unwrap().as_secs(), 1607123999.5);
}

#[test]
fn zones_entered() {
    let m: EventMessage = serde_json::from_str(
        r#"{"type":"update","before":{"entered_zones":["yard"]},"after":{"entered_zones":["yard","driveway","driveway","porch"]}}"#,
    )
    .unwrap();
    assert_eq!(m.zones_entered(), ["driveway", "porch"]);
}

#[test]
fn mqtt_review() {
    let rv =
        review(decode_mqtt("frigate/", "frigate/reviews", &fixture("mqtt_reviews.json")).unwrap());
    assert_eq!(rv.r#type, MessageType::Update);
    assert_eq!(rv.before.severity, Severity::Detection);
    assert_eq!(rv.after.severity, Severity::Alert);
    assert!(rv.became_alert());
    assert_eq!(rv.after.data.detections.len(), 3);
    assert_eq!(rv.after.data.sub_labels, ["Bob"]);
    assert_eq!(rv.after.data.zones, ["front_yard"]);
    assert!(rv.after.in_progress());
    assert_eq!(rv.after.start_time.as_secs().trunc(), 1718987129.0);
}

#[test]
fn became_alert() {
    let msg = |t: &str, before: &str, after: &str| -> ReviewMessage {
        serde_json::from_str(&format!(
            r#"{{"type":"{t}","before":{{"id":"r","severity":"{before}"}},"after":{{"id":"r","severity":"{after}"}}}}"#
        ))
        .unwrap()
    };
    assert!(msg("new", "alert", "alert").became_alert());
    assert!(!msg("new", "detection", "detection").became_alert());
    assert!(!msg("update", "alert", "alert").became_alert());
    assert!(msg("update", "detection", "alert").became_alert());
    assert!(!msg("end", "alert", "alert").became_alert());
}

#[test]
fn tracked_object_updates() {
    let raws: Vec<serde_json::Value> =
        serde_json::from_slice(&fixture("mqtt_tracked_object_update.json")).unwrap();
    let got: Vec<TrackedObjectUpdate> = raws
        .iter()
        .map(|r| {
            match decode_mqtt(
                "frigate",
                "frigate/tracked_object_update",
                &serde_json::to_vec(r).unwrap(),
            )
            .unwrap()
            {
                Message::TrackedObjectUpdate(u) => *u,
                other => panic!("got {other:?}"),
            }
        })
        .collect();
    assert_eq!(got.len(), 5);
    assert_eq!(got[0].r#type, UpdateType::Description);
    assert!(got[0].description.as_deref().is_some_and(|d| !d.is_empty()));
    assert!(got[0].timestamp.is_zero());
    assert_eq!(got[1].r#type, UpdateType::Face);
    assert_eq!(got[1].name.as_deref(), Some("John"));
    assert_eq!(got[1].score, 0.95);
    assert!(!got[1].timestamp.is_zero());
    assert_eq!(got[2].r#type, UpdateType::Lpr);
    assert_eq!(got[2].plate.as_deref(), Some("123ABC"));
    assert_eq!(got[2].plate_box.len(), 4);
    assert_eq!(got[2].name.as_deref(), Some("John's Car"));
    assert_eq!(got[3].r#type, UpdateType::Classification);
    assert_eq!(got[3].sub_label.as_deref(), Some("delivery_person"));
    assert_eq!(got[3].model.as_deref(), Some("person_classifier"));
    assert_eq!(got[4].attribute.as_deref(), Some("yes"));

    // A face attempt with no match sends a null name.
    let u: TrackedObjectUpdate = serde_json::from_str(
        r#"{"type":"face","id":"x","name":null,"score":0.4,"camera":"c","timestamp":1.5}"#,
    )
    .unwrap();
    assert_eq!(u.name, None);
    // A type this version doesn't know still decodes.
    let u: TrackedObjectUpdate = serde_json::from_str(r#"{"type":"pose","id":"x"}"#).unwrap();
    assert_eq!(u.r#type, UpdateType::Other("pose".into()));
    assert!(!u.r#type.is_known());
}

#[test]
fn other_topics() {
    match decode_mqtt(
        "frigate",
        "frigate/triggers",
        &fixture("mqtt_triggers.json"),
    )
    .unwrap()
    {
        Message::Trigger(t) => {
            assert_eq!(t.name, "car_trigger");
            assert!(!t.event_id.is_empty());
            assert_eq!(t.score, 0.85);
        }
        other => panic!("got {other:?}"),
    }
    assert_eq!(
        decode_mqtt("frigate", "frigate/available", b"online\n").unwrap(),
        Message::Available(Availability::Online)
    );
    for topic in [
        "frigate/front_door/person",
        "frigate/front_door/detect/state",
        "other/events",
        "frigateevents",
    ] {
        match decode_mqtt("frigate", topic, b"1") {
            Err(MessageError::UnhandledTopic { topic: t, payload }) => {
                assert_eq!(t, topic);
                assert_eq!(payload, b"1");
            }
            other => panic!("{topic}: got {other:?}"),
        }
    }
    let err = decode_mqtt("frigate", "frigate/events", b"{").unwrap_err();
    assert!(matches!(err, MessageError::Decode { .. }), "{err:?}");
    assert!(!err.is_unhandled_topic());
}

#[test]
fn ws_frames() {
    let inner = String::from_utf8(fixture("mqtt_reviews.json")).unwrap();
    let frame =
        serde_json::to_vec(&serde_json::json!({"topic": "reviews", "payload": inner})).unwrap();
    let m = decode_ws(&frame).unwrap();
    assert_eq!(m.topic, "reviews");
    assert_eq!(review(m.message).after.camera, "front_cam");

    // A payload sent as an object instead of a string also works.
    let m = decode_ws(
        br#"{"topic":"triggers","payload":{"name":"n","camera":"c","event_id":"e","type":"thumbnail","score":0.5}}"#,
    )
    .unwrap();
    assert!(matches!(m.message, Message::Trigger(t) if t.camera == "c"));

    match decode_ws(br#"{"topic":"camera_activity","payload":"{\"front_door\":{}}"}"#) {
        Err(MessageError::UnhandledTopic { topic, payload }) => {
            assert_eq!(topic, "camera_activity");
            assert_eq!(payload, br#"{"front_door":{}}"#);
        }
        other => panic!("got {other:?}"),
    }
    match decode_ws(br#"{"topic":"stats","payload":{"a":1}}"#) {
        Err(MessageError::UnhandledTopic { payload, .. }) => assert_eq!(payload, br#"{"a":1}"#),
        other => panic!("got {other:?}"),
    }
    assert!(
        decode_ws(br#"{"topic":"reviews"}"#)
            .unwrap_err()
            .is_unhandled_topic()
    );
    assert!(matches!(decode_ws(b"nope"), Err(MessageError::BadFrame(_))));
    assert!(matches!(
        decode_ws(br#"{"topic":"reviews","payload":"{"}"#),
        Err(MessageError::Decode { .. })
    ));
}

#[test]
fn scored_name_forms() {
    let ok = |s: &str| -> Option<ScoredName> {
        serde_json::from_str::<TrackedObject>(&format!(r#"{{"sub_label":{s}}}"#))
            .unwrap()
            .sub_label
    };
    assert_eq!(ok("null"), None);
    assert_eq!(ok(r#""""#), None);
    assert_eq!(ok(r#""Bob""#), Some(ScoredName::new("Bob", 0.0)));
    assert_eq!(ok(r#"["Bob", 0.8]"#), Some(ScoredName::new("Bob", 0.8)));
    assert_eq!(ok(r#"["Bob"]"#), Some(ScoredName::new("Bob", 0.0)));
    assert_eq!(ok("[null, null]"), None);
    for bad in ["5", "{}", "[1, 2]", r#"["a", "b"]"#] {
        assert!(
            serde_json::from_str::<TrackedObject>(&format!(r#"{{"sub_label":{bad}}}"#)).is_err(),
            "{bad}"
        );
    }
    assert_eq!(ScoredName::new("Bob", 0.5).to_string(), "Bob");
}

#[test]
fn wire_enums() {
    assert_eq!(MessageType::from("end"), MessageType::End);
    assert_eq!(MessageType::Other("new".into()), MessageType::New);
    assert_eq!(serde_json::to_string(&UpdateType::Lpr).unwrap(), r#""lpr""#);
    assert_eq!(Availability::from("stopped").to_string(), "stopped");
    assert!(!Availability::from("rebooting").is_known());
}

#[test]
fn serialize_round_trip() {
    let ev = event(decode_mqtt("frigate", "frigate/events", &fixture("mqtt_events.json")).unwrap());
    let json = serde_json::to_value(&ev).unwrap();
    assert_eq!(
        json["after"]["sub_label"],
        serde_json::json!(["John Smith", 0.79])
    );
    let back: EventMessage = serde_json::from_value(json).unwrap();
    assert_eq!(back, ev);

    let rv =
        review(decode_mqtt("frigate", "frigate/reviews", &fixture("mqtt_reviews.json")).unwrap());
    let back: ReviewMessage = serde_json::from_str(&serde_json::to_string(&rv).unwrap()).unwrap();
    assert_eq!(back, rv);
}
