use bytes::Bytes;
use reqwest::StatusCode;

/// Result type used by this crate.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Everything a call can fail with.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// Frigate answered with a non-2xx status.
    #[error("frigate: {}", api_message(*status, message.as_deref(), body))]
    Api {
        /// HTTP status.
        status: StatusCode,
        /// The message from the JSON body, when Frigate sent one.
        message: Option<String>,
        /// The first 64 KiB of the body.
        body: Bytes,
    },
    /// Frigate answered 2xx but `{"success": false}`.
    #[error("frigate: {0}")]
    Rejected(String),
    /// Transport error: connect, TLS, timeout, body read.
    #[error("frigate: {0}")]
    Http(#[from] reqwest::Error),
    /// The response body was not the JSON this crate expected.
    #[error("frigate: decode {context}: {source}")]
    Decode {
        /// Method and path of the call.
        context: String,
        /// The serde error.
        #[source]
        source: serde_json::Error,
    },
    /// A bad base URL or builder setting.
    #[error("frigate: {0}")]
    Config(String),
    /// A shared re-login run by another task failed without an HTTP status.
    #[error("frigate: login failed: {0}")]
    LoginFailed(String),
    /// A response body was bigger than [`ClientBuilder::max_response_size`](crate::ClientBuilder::max_response_size).
    #[error("frigate: {context}: response is larger than {limit} bytes")]
    TooLarge {
        /// Method and path of the call.
        context: String,
        /// The cap that was hit, in bytes.
        limit: usize,
    },
    /// A wait such as [`Client::wait_for_export`](crate::Client::wait_for_export) ran out of time.
    #[error("frigate: {0}")]
    Timeout(String),
    /// Frigate reported an export job as failed or cancelled.
    #[error("frigate: export {id} {status}{}", if message.is_empty() { String::new() } else { format!(": {message}") })]
    ExportFailed {
        /// Export ID.
        id: String,
        /// `failed` or `cancelled`.
        status: String,
        /// Frigate's error message, often empty.
        message: String,
    },
    /// Login returned 2xx but no token cookie.
    #[error("frigate: login succeeded but no token cookie came back")]
    NoToken,
    /// The call needs a newer Frigate, such as export cases on a server before 0.18. `source` is
    /// what the server answered, when it was asked.
    #[error("frigate: {feature} need Frigate {version} or newer{}", source.as_ref().map(|e| format!(" ({e})")).unwrap_or_default())]
    Unsupported {
        /// What isn't supported, such as `export cases`.
        feature: &'static str,
        /// The first Frigate version that has it, such as `0.18`.
        version: &'static str,
        /// The server's answer, usually a 404 or 405.
        #[source]
        source: Option<Box<Error>>,
    },
}

impl Error {
    /// The HTTP status for [`Error::Api`], or the status reqwest saw. `None` for
    /// [`Error::Unsupported`], which keeps the server's answer in `source`.
    pub fn status(&self) -> Option<StatusCode> {
        match self {
            Error::Api { status, .. } => Some(*status),
            Error::Http(e) => e.status(),
            _ => None,
        }
    }

    /// True for a 404 from Frigate, such as an unknown event ID or an event without a snapshot.
    pub fn is_not_found(&self) -> bool {
        self.status() == Some(StatusCode::NOT_FOUND)
    }

    /// True for [`Error::Unsupported`]: the server is too old for the call.
    pub fn is_unsupported(&self) -> bool {
        matches!(self, Error::Unsupported { .. })
    }

    /// True for a 401 from Frigate.
    pub fn is_unauthorized(&self) -> bool {
        self.status() == Some(StatusCode::UNAUTHORIZED)
    }

    pub(crate) fn from_body(status: StatusCode, body: Bytes) -> Self {
        Error::Api {
            status,
            message: parse_message(&body),
            body,
        }
    }
}

fn api_message(status: StatusCode, message: Option<&str>, body: &Bytes) -> String {
    let mut msg = message.map(str::to_owned).unwrap_or_default();
    if msg.is_empty() && !looks_like_html(body) {
        msg = String::from_utf8_lossy(body).trim().to_owned();
        if msg.chars().count() > 200 {
            msg = msg.chars().take(200).collect::<String>() + "...";
        }
    }
    if msg.is_empty() {
        status.to_string()
    } else {
        format!("{status}: {msg}")
    }
}

fn looks_like_html(body: &[u8]) -> bool {
    let start = body
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(body.len());
    body[start..].starts_with(b"<")
}

/// Frigate sends `"text"`, `{"message": "..."}` or FastAPI's `{"detail": ...}`.
fn parse_message(body: &[u8]) -> Option<String> {
    let v: serde_json::Value = serde_json::from_slice(body).ok()?;
    match v {
        serde_json::Value::String(s) => Some(s),
        serde_json::Value::Object(m) => {
            if let Some(serde_json::Value::String(s)) = m.get("message") {
                if !s.is_empty() {
                    return Some(s.clone());
                }
            }
            match m.get("detail")? {
                serde_json::Value::String(s) => Some(s.clone()),
                serde_json::Value::Null => None,
                other => Some(other.to_string()),
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages() {
        let e = Error::from_body(
            StatusCode::NOT_FOUND,
            Bytes::from_static(b"{\"success\":false,\"message\":\"Event not found\"}"),
        );
        assert_eq!(e.to_string(), "frigate: 404 Not Found: Event not found");
        assert!(e.is_not_found());

        let e = Error::from_body(
            StatusCode::UNPROCESSABLE_ENTITY,
            Bytes::from_static(b"{\"detail\":[{\"loc\":[\"query\",\"limit\"]}]}"),
        );
        assert!(e.to_string().contains("loc"));

        let e = Error::from_body(
            StatusCode::BAD_GATEWAY,
            Bytes::from_static(b"  <html><body>bad gateway</body></html>"),
        );
        assert_eq!(e.to_string(), "frigate: 502 Bad Gateway");

        let e = Error::from_body(
            StatusCode::NOT_FOUND,
            Bytes::from_static(b"\"Camera not found\""),
        );
        assert_eq!(e.to_string(), "frigate: 404 Not Found: Camera not found");

        let e = Error::from_body(
            StatusCode::INTERNAL_SERVER_ERROR,
            Bytes::from_static(b"plain text"),
        );
        assert_eq!(
            e.to_string(),
            "frigate: 500 Internal Server Error: plain text"
        );
    }
}
