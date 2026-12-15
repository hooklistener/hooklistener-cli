use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebhookRequest {
    pub id: String,
    pub timestamp: i64,
    pub remote_addr: String,
    pub headers: HashMap<String, String>,
    pub content_length: i64,
    pub method: String,
    pub url: String,
    #[serde(default)]
    pub path: Option<String>, // Added for compatibility with tunnel
    pub query_params: HashMap<String, String>,
    pub created_at: String,
    pub body_preview: Option<String>,
    #[serde(default)]
    pub body: Option<String>, // Full body content (fetched separately)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CapturedBody<'a> {
    Complete(&'a str),
    Preview(&'a str),
    Unavailable,
}

impl CapturedBody<'_> {
    pub fn state(self) -> &'static str {
        match self {
            Self::Complete(_) => "complete",
            Self::Preview(_) => "preview",
            Self::Unavailable => "unavailable",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Complete(_) => "Full",
            Self::Preview(_) => "Preview",
            Self::Unavailable => "Unavailable",
        }
    }
}

impl WebhookRequest {
    pub fn captured_body(&self) -> CapturedBody<'_> {
        match (&self.body, &self.body_preview) {
            (Some(full), _)
                if self.content_length <= 0 || full.len() as i64 == self.content_length =>
            {
                CapturedBody::Complete(full)
            }
            (Some(part), _) | (_, Some(part)) => CapturedBody::Preview(part),
            (None, None) if self.content_length == 0 => CapturedBody::Complete(""),
            _ => CapturedBody::Unavailable,
        }
    }

    pub fn replay_body(&self) -> anyhow::Result<&str> {
        match self.captured_body() {
            CapturedBody::Complete(body) => Ok(body),
            _ => anyhow::bail!("Incomplete body. Only JSON export is available."),
        }
    }

    /// A complete HTTP payload can still be impossible to put in shell argv.
    pub fn curl_body(&self) -> Result<&str, &'static str> {
        let body = self.replay_body().map_err(|_| "cURL needs full body")?;
        if body.contains('\0') {
            return Err("NUL byte in body");
        }
        if self.method.contains('\0')
            || self
                .replay_headers()
                .any(|(key, value)| key.contains('\0') || value.contains('\0'))
        {
            return Err("NUL byte in metadata");
        }
        Ok(body)
    }

    pub fn with_query(&self, mut url: reqwest::Url) -> reqwest::Url {
        if !self.query_params.is_empty() {
            let mut pairs: Vec<_> = self.query_params.iter().collect();
            pairs.sort_unstable();
            url.query_pairs_mut().extend_pairs(pairs);
        }
        url
    }

    pub fn replay_headers(&self) -> impl Iterator<Item = (&String, &String)> {
        self.headers.iter().filter(|(key, _)| {
            let name = key.to_ascii_lowercase();
            !name.starts_with("cf-")
                && !name.starts_with("x-forwarded")
                && crate::tunnel::should_forward_request_header(key)
        })
    }
}

pub fn http_outcome(status: u16) -> &'static str {
    match status {
        200..=299 => "Success",
        300..=399 => "Redirect",
        400..=599 => "HTTP error",
        _ => "Response",
    }
}

#[derive(Debug, Clone)]
pub struct ForwardResponse {
    pub success: bool,
    pub status_code: Option<u16>,
    pub headers: HashMap<String, String>,
    pub body: String,
    pub error_message: Option<String>,
    pub target_url: String,
    pub duration_ms: u64,
}

pub(crate) fn header_value<'a>(
    headers: &'a std::collections::HashMap<String, String>,
    name: &str,
) -> Option<&'a str> {
    headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.trim())
        .filter(|value| !value.is_empty())
}

fn parse_forwarded_source(value: &str) -> Option<String> {
    value.split(';').find_map(|part| {
        let (key, value) = part.split_once('=')?;
        if key.trim().eq_ignore_ascii_case("for") {
            Some(value.trim().trim_matches('"').to_string())
        } else {
            None
        }
    })
}

pub(crate) fn tunnel_request_source(headers: &std::collections::HashMap<String, String>) -> String {
    if let Some(value) =
        header_value(headers, "cf-connecting-ip").or_else(|| header_value(headers, "x-real-ip"))
    {
        return value.to_string();
    }

    if let Some(value) = header_value(headers, "x-forwarded-for")
        && let Some(first_ip) = value.split(',').map(str::trim).find(|ip| !ip.is_empty())
    {
        return first_ip.to_string();
    }

    if let Some(value) = header_value(headers, "forwarded")
        && let Some(source) = parse_forwarded_source(value)
    {
        return source;
    }

    "--".to_string()
}
