//! GET-only HTTP client for the Twenty REST API.
//!
//! The type exposes a single request method, [`TwentyClient::get`]: the server cannot create,
//! update or delete anything regardless of what the API key allows.

use std::{fmt, net::SocketAddr};

use reqwest::{StatusCode, header, redirect};
use serde_json::Value;
use url::Url;

use crate::{config::Config, util::truncate_chars};

pub const DETAIL_MAX_CHARS: usize = 200;
const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;

/// A failed call to Twenty, with a short message that never contains the API key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TwentyError {
    pub status: Option<u16>,
    pub message: String,
}

impl fmt::Display for TwentyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for TwentyError {}

pub struct TwentyClient {
    http: reqwest::Client,
    base: Url,
    key: String,
    timeout_secs: u64,
}

impl fmt::Debug for TwentyClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TwentyClient")
            .field("base", &self.base.as_str())
            .finish_non_exhaustive()
    }
}

impl TwentyClient {
    pub fn new(config: &Config) -> Result<Self, String> {
        let mut builder = reqwest::Client::builder()
            .redirect(redirect::Policy::none())
            .timeout(config.timeout)
            .user_agent(concat!(
                env!("CARGO_PKG_NAME"),
                "/",
                env!("CARGO_PKG_VERSION")
            ));
        // `*.localhost` names (Twenty multi-workspace subdomains) are loopback by definition
        // (RFC 6761) but the system resolver on Windows does not always know them.
        if let Some(host) = config.api_url.host_str()
            && host.to_ascii_lowercase().ends_with(".localhost")
        {
            builder = builder.resolve(host, SocketAddr::from(([127, 0, 0, 1], 0)));
        }
        let http = builder
            .build()
            .map_err(|e| format!("could not build the HTTP client: {e}"))?;
        Ok(Self {
            http,
            base: config.api_url.clone(),
            key: config.api_key.clone(),
            timeout_secs: config.timeout.as_secs(),
        })
    }

    /// `GET {base}/{segments...}?{query}` and parse the JSON body. Segments and query values
    /// are percent-encoded by `url`.
    pub async fn get(
        &self,
        segments: &[&str],
        query: &[(&str, &str)],
    ) -> Result<Value, TwentyError> {
        let mut url = self.url(segments)?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        let response = self
            .http
            .get(url)
            .header(header::AUTHORIZATION, format!("Bearer {}", self.key))
            .header(header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(|e| self.transport_error(&e))?;
        let status = response.status();
        if status.is_redirection() {
            return Err(self.error(
                Some(status),
                format!(
                    "Twenty answered with a redirect (HTTP {}); it was not followed so the API key \
                     is never sent elsewhere. Check {} (scheme, host and port)",
                    status.as_u16(),
                    crate::config::ENV_URL
                ),
            ));
        }
        if response
            .content_length()
            .is_some_and(|n| n > MAX_BODY_BYTES as u64)
        {
            return Err(self.error(
                Some(status),
                "Twenty's response is too large to read".into(),
            ));
        }
        let body = response
            .bytes()
            .await
            .map_err(|e| self.transport_error(&e))?;
        if body.len() > MAX_BODY_BYTES {
            return Err(self.error(
                Some(status),
                "Twenty's response is too large to read".into(),
            ));
        }
        if !status.is_success() {
            let mut message = format!("{} (HTTP {})", status_text(status), status.as_u16());
            let detail = self.detail(&body);
            if !detail.is_empty() {
                message.push_str(": ");
                message.push_str(&detail);
            }
            return Err(self.error(Some(status), message));
        }
        serde_json::from_slice(&body).map_err(|_| {
            self.error(
                Some(status),
                "Twenty answered with something that is not JSON".into(),
            )
        })
    }

    fn url(&self, segments: &[&str]) -> Result<Url, TwentyError> {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .map_err(|()| self.error(None, "TWENTY_API_URL cannot be used as a base URL".into()))?
            .pop_if_empty()
            .extend(segments);
        Ok(url)
    }

    fn origin(&self) -> String {
        self.base.origin().ascii_serialization()
    }

    fn transport_error(&self, e: &reqwest::Error) -> TwentyError {
        let message = if e.is_timeout() {
            format!(
                "Twenty at {} did not answer within {} s",
                self.origin(),
                self.timeout_secs
            )
        } else if e.is_connect() {
            format!(
                "Could not connect to Twenty at {}: is it running and is {} correct?",
                self.origin(),
                crate::config::ENV_URL
            )
        } else {
            format!("The request to Twenty at {} failed", self.origin())
        };
        self.error(None, message)
    }

    /// Twenty's own reason (`messages`, `message` or `error`), short and redacted.
    fn detail(&self, body: &[u8]) -> String {
        let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(body) else {
            return String::new();
        };
        let text = ["messages", "message", "error"]
            .iter()
            .find_map(|k| match map.get(*k) {
                Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
                Some(Value::Array(items)) if !items.is_empty() => Some(
                    items
                        .iter()
                        .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned))
                        .collect::<Vec<_>>()
                        .join("; "),
                ),
                _ => None,
            })
            .unwrap_or_default();
        truncate_chars(&self.redact(&text), DETAIL_MAX_CHARS)
    }

    fn redact(&self, text: &str) -> String {
        redact(text, &self.key)
    }

    fn error(&self, status: Option<StatusCode>, message: String) -> TwentyError {
        TwentyError {
            status: status.map(|s| s.as_u16()),
            message: self.redact(&message),
        }
    }
}

/// Replaces every occurrence of `secret` in `text` with `***`.
pub fn redact(text: &str, secret: &str) -> String {
    if secret.is_empty() {
        text.to_owned()
    } else {
        text.replace(secret, "***")
    }
}

fn status_text(status: StatusCode) -> &'static str {
    match status.as_u16() {
        400 => "Twenty rejected the request as invalid",
        401 => "Twenty did not accept the API key",
        403 => "The API key is not allowed to read this",
        404 => "Twenty did not find it",
        429 => "Twenty is rate limiting requests; wait and retry",
        500..=599 => "Twenty had an internal error",
        _ => "Twenty answered with an error",
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn client(key: &str) -> TwentyClient {
        TwentyClient::new(
            &Config::new("http://localhost:3000/", key, Duration::from_secs(1)).unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn redacts_every_occurrence() {
        assert_eq!(redact("a KEY b KEY", "KEY"), "a *** b ***");
        assert_eq!(redact("nothing", ""), "nothing");
    }

    #[test]
    fn detail_prefers_messages_and_is_redacted_and_short() {
        let c = client("sekret");
        let body = br#"{"statusCode":400,"messages":["bad sekret","two"],"error":"BadRequest"}"#;
        assert_eq!(c.detail(body), "bad ***; two");
        assert_eq!(c.detail(br#"{"message":"m"}"#), "m");
        assert_eq!(c.detail(br#"{"error":"e"}"#), "e");
        assert_eq!(c.detail(b"<html>"), "");
        let long = format!(r#"{{"message":"{}"}}"#, "x".repeat(500));
        assert!(c.detail(long.as_bytes()).chars().count() <= DETAIL_MAX_CHARS + 1);
    }

    #[test]
    fn builds_encoded_urls_under_base_path() {
        let c = TwentyClient::new(
            &Config::new(
                "https://crm.example.com/twenty/",
                "k",
                Duration::from_secs(1),
            )
            .unwrap(),
        )
        .unwrap();
        let url = c.url(&["rest", "a b"]).unwrap();
        assert_eq!(url.as_str(), "https://crm.example.com/twenty/rest/a%20b");
        assert_eq!(
            client("k").url(&["rest", "companies"]).unwrap().path(),
            "/rest/companies"
        );
    }

    #[test]
    fn status_messages() {
        assert!(status_text(StatusCode::UNAUTHORIZED).contains("API key"));
        assert!(status_text(StatusCode::BAD_GATEWAY).contains("internal"));
        assert!(status_text(StatusCode::TOO_MANY_REQUESTS).contains("rate"));
    }
}
