//! Decodes websocket frames recorded from a real Frigate by integration/ws_capture.py.
//!
//! CI sets FRIGATE_WS_CAPTURE to the file the script wrote. Without it this test does nothing,
//! unless FRIGATE_REQUIRED is set.

use frigate_client::messages::{Message, MessageError, MessageType, decode_ws};

#[test]
fn frames_from_real_frigate() {
    let Some(path) = std::env::var_os("FRIGATE_WS_CAPTURE") else {
        assert!(
            std::env::var_os("FRIGATE_REQUIRED").is_none(),
            "FRIGATE_WS_CAPTURE not set but FRIGATE_REQUIRED is"
        );
        eprintln!("skipped: FRIGATE_WS_CAPTURE not set");
        return;
    };
    let text = std::fs::read_to_string(path).unwrap();
    let (mut decoded, mut unhandled, mut new_review, mut end_review) = (0, 0, false, false);
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let frame: String = serde_json::from_str(line).unwrap();
        match decode_ws(frame.as_bytes()) {
            Ok(m) => {
                decoded += 1;
                if let Message::Review(r) = &m.message {
                    if r.after.camera == "test_cam" {
                        assert!(!r.after.id.is_empty());
                        assert!(r.after.severity.is_known(), "{:?}", r.after.severity);
                        assert!(r.after.start_time.as_secs() > 1.6e9);
                        new_review |= r.r#type == MessageType::New;
                        if r.r#type == MessageType::End {
                            end_review = true;
                            assert!(!r.after.in_progress());
                        }
                    }
                }
            }
            Err(MessageError::UnhandledTopic { .. }) => unhandled += 1,
            Err(e) => panic!("frame failed to decode: {e}\n{frame}"),
        }
    }
    eprintln!(
        "decoded {decoded}, unhandled {unhandled}, reviews new={new_review} end={end_review}"
    );
    assert!(new_review, "no reviews new message for test_cam");
}
