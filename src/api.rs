pub mod cases;

use crate::{
    errors::{PlanLimitError, TunnelLifecycleError},
    models::{ForwardResponse, WebhookRequest},
    target_policy::TargetPolicy,
};
use anyhow::{Context, Result, anyhow};
use reqwest::{
    Client, IntoUrl, Response, StatusCode, Url,
    header::{AUTHORIZATION, HeaderMap, HeaderValue},
    redirect::Policy,
};
use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const RELAY_TICKET_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const TOKEN_REFRESH_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const API_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const API_REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
const REPLAY_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_REPLAY_RESPONSE_BODY_BYTES: usize = 1024 * 1024;
const MAX_SERVER_ERROR_DETAIL_BYTES: usize = 256;
pub(crate) const ALLOW_INSECURE_DEV_SERVER_ENV: &str = "HOOKLISTENER_ALLOW_INSECURE_DEV_SERVER";

static ALLOW_INSECURE_DEV_SERVER: AtomicBool = AtomicBool::new(false);
static INSECURE_DEV_SERVER_WARNING_EMITTED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ServerUrlKind {
    Api,
    WebSocket,
    Relay,
}

impl ServerUrlKind {
    fn label(self) -> &'static str {
        match self {
            Self::Api => "API",
            Self::WebSocket => "WebSocket",
            Self::Relay => "relay",
        }
    }

    fn supported_schemes(self) -> &'static str {
        match self {
            Self::Api => "https",
            Self::WebSocket => "wss",
            Self::Relay => "https or wss",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ServerUrlSecurity {
    Tls,
    LoopbackCleartext,
    ExplicitDevCleartext,
}

pub(crate) fn configure_server_url_security(allow_insecure_dev_server: bool) {
    let env_opt_in = std::env::var(ALLOW_INSECURE_DEV_SERVER_ENV)
        .ok()
        .is_some_and(|value| matches!(value.trim(), "1" | "true" | "TRUE" | "yes" | "YES"));
    ALLOW_INSECURE_DEV_SERVER.store(allow_insecure_dev_server || env_opt_in, Ordering::Relaxed);
}

fn server_url_is_loopback(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.trim_matches(['[', ']']).trim_end_matches('.');

    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

pub(crate) fn validate_server_url(
    value: &str,
    kind: ServerUrlKind,
    allow_insecure_dev_server: bool,
) -> Result<ServerUrlSecurity> {
    let url = Url::parse(value).map_err(|_| {
        anyhow!(
            "Invalid Hooklistener {} URL. Use {}.",
            kind.label(),
            kind.supported_schemes()
        )
    })?;
    if url.host_str().is_none() {
        return Err(anyhow!(
            "Invalid Hooklistener {} URL: a host is required.",
            kind.label()
        ));
    }

    match (kind, url.scheme()) {
        (ServerUrlKind::Api, "https")
        | (ServerUrlKind::WebSocket, "wss")
        | (ServerUrlKind::Relay, "https" | "wss") => return Ok(ServerUrlSecurity::Tls),
        (ServerUrlKind::Api, "http")
        | (ServerUrlKind::WebSocket, "ws")
        | (ServerUrlKind::Relay, "http" | "ws") => {}
        (_, scheme) => {
            return Err(anyhow!(
                "Unsupported Hooklistener {} URL scheme '{}'. Use {}.",
                kind.label(),
                scheme,
                kind.supported_schemes()
            ));
        }
    }

    if server_url_is_loopback(&url) {
        return Ok(ServerUrlSecurity::LoopbackCleartext);
    }
    if allow_insecure_dev_server {
        return Ok(ServerUrlSecurity::ExplicitDevCleartext);
    }

    Err(anyhow!(
        "Cleartext Hooklistener {} URLs are blocked for non-loopback hosts. Use {}, or opt in for isolated development with --allow-insecure-dev-server or {}=1.",
        kind.label(),
        kind.supported_schemes(),
        ALLOW_INSECURE_DEV_SERVER_ENV
    ))
}

fn validate_configured_server_url(value: &str, kind: ServerUrlKind) -> Result<()> {
    let security = validate_server_url(
        value,
        kind,
        ALLOW_INSECURE_DEV_SERVER.load(Ordering::Relaxed),
    )?;
    if security == ServerUrlSecurity::ExplicitDevCleartext
        && !INSECURE_DEV_SERVER_WARNING_EMITTED.swap(true, Ordering::Relaxed)
    {
        eprintln!(
            "WARNING: cleartext Hooklistener {} transport is enabled for development; credentials and relay tickets can be intercepted.",
            kind.label()
        );
    }
    Ok(())
}

pub(crate) fn validate_api_base_url(value: &str) -> Result<()> {
    validate_configured_server_url(value, ServerUrlKind::Api)
}

pub(crate) fn validate_websocket_base_url(value: &str) -> Result<()> {
    validate_configured_server_url(value, ServerUrlKind::WebSocket)
}

pub(crate) fn validate_relay_base_url(value: &str) -> Result<()> {
    validate_configured_server_url(value, ServerUrlKind::Relay)
}

fn relay_http_base_url(value: &str) -> Result<String> {
    validate_relay_base_url(value)?;
    let mut url = Url::parse(value).context("Invalid Hooklistener relay URL")?;
    let http_scheme = match url.scheme() {
        "wss" => "https",
        "ws" => "http",
        "https" => "https",
        "http" => "http",
        _ => return Err(anyhow!("Unsupported Hooklistener relay URL scheme")),
    };
    url.set_scheme(http_scheme)
        .map_err(|_| anyhow!("Failed to normalize Hooklistener relay URL"))?;
    Ok(url.to_string())
}

fn bounded_control_neutral_text(value: &str) -> String {
    let mut output = String::with_capacity(value.len().min(MAX_SERVER_ERROR_DETAIL_BYTES));
    let mut truncated = false;

    for character in value.chars() {
        let rendered = if character.is_control() {
            character.escape_default().collect::<String>()
        } else {
            character.to_string()
        };
        if output.len().saturating_add(rendered.len()) > MAX_SERVER_ERROR_DETAIL_BYTES - 3 {
            truncated = true;
            break;
        }
        output.push_str(&rendered);
    }
    if truncated {
        output.push_str("...");
    }
    output
}

fn structured_server_error_detail(body: &str) -> Option<String> {
    let payload = serde_json::from_str::<Value>(body).ok()?;
    let error = payload
        .get("error")
        .or_else(|| payload.get("errors"))
        .unwrap_or(&payload);
    let code = error
        .get("code")
        .and_then(Value::as_str)
        .or_else(|| payload.get("code").and_then(Value::as_str));
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .or_else(|| error.get("detail").and_then(Value::as_str))
        .or_else(|| error.as_str())
        .or_else(|| payload.get("message").and_then(Value::as_str));

    let detail = match (code, message) {
        (Some(code), Some(message)) => format!("code={code}; message={message}"),
        (Some(code), None) => format!("code={code}"),
        (None, Some(message)) => format!("message={message}"),
        (None, None) => return None,
    };
    Some(bounded_control_neutral_text(&detail))
}

const MAX_UPGRADE_URL_BYTES: usize = 512;

/// The `upgrade` hint the server attaches to plan-limit errors
/// (`{"error": "...", "upgrade": {"reason", "upgrade_url", "trial_available"}}`).
fn plan_upgrade(body: &str) -> Option<(String, String, bool)> {
    let payload = serde_json::from_str::<Value>(body).ok()?;
    let upgrade = payload
        .get("upgrade")
        .or_else(|| payload.get("error").and_then(|error| error.get("upgrade")))?;
    let upgrade_url = safe_upgrade_url(upgrade.get("upgrade_url").and_then(Value::as_str)?)?;
    let reason = match upgrade.get("reason").and_then(Value::as_str) {
        Some("plan_feature_unavailable") => "plan_feature_unavailable",
        _ => "plan_limit_reached",
    };
    let trial_available = upgrade
        .get("trial_available")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    Some((reason.to_string(), upgrade_url, trial_available))
}

/// Only an https link, or plain http to a loopback dev server, is shown, and
/// only as `Url` re-serializes it, so a response cannot smuggle another scheme
/// or terminal control sequences into the hint.
fn safe_upgrade_url(value: &str) -> Option<String> {
    let url = Url::parse(value).ok()?;
    let allowed = match url.scheme() {
        "https" => true,
        "http" => server_url_is_loopback(&url),
        _ => false,
    };
    let url = url.to_string();

    (allowed && url.len() <= MAX_UPGRADE_URL_BYTES).then_some(url)
}

fn server_response_error(context: &str, status: StatusCode, body: &str) -> anyhow::Error {
    let message = match structured_server_error_detail(body) {
        Some(detail) => format!("{context} (HTTP {status}; {detail})"),
        None => format!("{context} (HTTP {status})"),
    };

    match plan_upgrade(body) {
        Some((reason, upgrade_url, trial_available)) => {
            PlanLimitError::new(message, reason, upgrade_url, trial_available).into()
        }
        None => anyhow!(message),
    }
}

async fn read_replay_response_body(response: &mut Response) -> Result<Vec<u8>> {
    if response
        .content_length()
        .is_some_and(|length| length > MAX_REPLAY_RESPONSE_BODY_BYTES as u64)
    {
        return Err(anyhow!(
            "Replay response body exceeded {MAX_REPLAY_RESPONSE_BODY_BYTES} bytes"
        ));
    }

    let initial_capacity = response
        .content_length()
        .and_then(|length| usize::try_from(length).ok())
        .unwrap_or(0)
        .min(MAX_REPLAY_RESPONSE_BODY_BYTES);
    let mut body = Vec::with_capacity(initial_capacity);
    while let Some(chunk) = response.chunk().await.map_err(|error| {
        anyhow!(
            "Failed to read replay response: {}",
            bounded_control_neutral_text(&strip_request_url(error).to_string())
        )
    })? {
        if chunk.len() > MAX_REPLAY_RESPONSE_BODY_BYTES.saturating_sub(body.len()) {
            return Err(anyhow!(
                "Replay response body exceeded {MAX_REPLAY_RESPONSE_BODY_BYTES} bytes"
            ));
        }
        body.extend_from_slice(&chunk);
    }

    Ok(body)
}

fn deserialize_map_or_default<'de, D>(
    deserializer: D,
) -> std::result::Result<HashMap<String, Value>, D::Error>
where
    D: Deserializer<'de>,
{
    Option::<HashMap<String, Value>>::deserialize(deserializer)
        .map(|maybe_map| maybe_map.unwrap_or_default())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Organization {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Deserialize)]
pub struct RelayTicket {
    pub ticket: String,
    pub scope: String,
    pub plan_fingerprint: String,
    pub expires_at: String,
    #[serde(default = "default_tunnel_protocol_versions")]
    pub supported_protocol_versions: Vec<u64>,
}

fn default_tunnel_protocol_versions() -> Vec<u64> {
    vec![2]
}

#[derive(Clone, Deserialize)]
pub struct AnonymousTunnelRouteCreated {
    pub id: String,
    pub slug: String,
    pub url: String,
    pub stable_name: bool,
    pub expires_at: String,
    pub route_token: String,
    pub claim_token: String,
    pub relay_ticket: RelayTicket,
    pub limits: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClaimedAnonymousTunnelRoute {
    #[serde(default)]
    pub assigned: bool,
    pub id: String,
    pub slug: String,
    pub kind: String,
    pub status: String,
    pub claimed_at: String,
    pub privacy: Value,
}

#[derive(Deserialize)]
struct RelayTicketEnvelope {
    data: RelayTicket,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DebugEndpointSummary {
    pub id: String,
    pub name: String,
    pub slug: String,
    pub status: String,
    pub webhook_url: String,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DebugRequestSummary {
    pub id: String,
    #[serde(default)]
    pub method: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub remote_addr: String,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub timestamp: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pagination {
    pub page: u64,
    pub page_size: u64,
    pub total_count: u64,
    pub total_pages: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EndpointRequestsResponse {
    pub data: Vec<DebugRequestSummary>,
    pub pagination: Pagination,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DebugRequestDetail {
    pub id: String,
    #[serde(default)]
    pub method: String,
    #[serde(default)]
    pub scheme: Option<String>,
    #[serde(default)]
    pub host: Option<String>,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub protocol_version: Option<String>,
    #[serde(default)]
    #[serde(deserialize_with = "deserialize_map_or_default")]
    pub headers: HashMap<String, Value>,
    #[serde(default)]
    #[serde(deserialize_with = "deserialize_map_or_default")]
    pub cookies: HashMap<String, Value>,
    #[serde(default)]
    #[serde(deserialize_with = "deserialize_map_or_default")]
    pub query_params: HashMap<String, Value>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub body_preview: Option<String>,
    #[serde(default)]
    pub content_length: Option<i64>,
    #[serde(default)]
    pub remote_addr: Option<String>,
    #[serde(default)]
    pub timestamp: Option<i64>,
    #[serde(default)]
    pub tls_version: Option<String>,
    #[serde(default)]
    pub tls_cipher: Option<String>,
    #[serde(default)]
    pub debug_endpoint_id: Option<String>,
    #[serde(default)]
    pub organization_id: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EndpointRequestForwardResponse {
    pub forward_id: String,
    pub debug_request_id: String,
    pub target_url: String,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaseRunParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub case_suite_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wait: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interval_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaseRunFailure {
    pub case_id: String,
    pub reason: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaseRunTarget {
    #[serde(default)]
    pub r#type: Option<String>,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaseRunForward {
    pub id: String,
    pub debug_request_id: String,
    #[serde(default)]
    pub debug_request_case_id: Option<String>,
    #[serde(default)]
    pub case_suite_run_id: Option<String>,
    #[serde(default)]
    pub target_url: Option<String>,
    pub status: String,
    #[serde(default)]
    pub status_code: Option<u16>,
    #[serde(default)]
    pub error_message: Option<Value>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub attempted_at: Option<String>,
    #[serde(default)]
    pub assertion_status: Option<String>,
    #[serde(default)]
    pub assertion_details: Option<Value>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub poll_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaseRunResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency: Option<cases::IdempotencyReceipt>,
    #[serde(default)]
    pub case_suite_id: Option<String>,
    #[serde(default)]
    pub case_suite_name: Option<String>,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub case_suite_run_id: Option<String>,
    #[serde(default)]
    pub case_suite_run_url: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    pub status: String,
    pub result_status: String,
    #[serde(rename = "async")]
    pub async_run: bool,
    #[serde(default)]
    pub waited: Option<bool>,
    #[serde(default)]
    pub timed_out: Option<bool>,
    pub endpoint_id: String,
    pub target: CaseRunTarget,
    #[serde(default)]
    pub total_count: u64,
    #[serde(default)]
    pub queued_count: u64,
    #[serde(default)]
    pub failed_count: u64,
    #[serde(default)]
    pub completed_count: u64,
    #[serde(default)]
    pub waiting_count: u64,
    #[serde(default)]
    pub queue_failed_count: u64,
    #[serde(default)]
    pub delivery_failed_count: u64,
    #[serde(default)]
    pub passed_count: u64,
    #[serde(default)]
    pub assertion_failed_count: u64,
    #[serde(default)]
    pub assertion_error_count: u64,
    #[serde(default)]
    pub not_configured_count: u64,
    #[serde(default)]
    pub forwards: Vec<CaseRunForward>,
    #[serde(default)]
    pub failures: Vec<CaseRunFailure>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub started_at: Option<String>,
    #[serde(default)]
    pub completed_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DebugRequestForwardSummary {
    pub id: String,
    pub debug_request_id: String,
    pub target_url: String,
    pub method: String,
    #[serde(default)]
    pub status_code: Option<u16>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub error_message: Option<String>,
    #[serde(default)]
    pub attempted_at: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EndpointRequestForwardsResponse {
    pub data: Vec<DebugRequestForwardSummary>,
    pub pagination: Pagination,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DebugRequestForwardDetail {
    pub id: String,
    pub debug_request_id: String,
    #[serde(default)]
    pub organization_id: Option<String>,
    pub target_url: String,
    pub method: String,
    #[serde(default)]
    #[serde(deserialize_with = "deserialize_map_or_default")]
    pub request_headers: HashMap<String, Value>,
    #[serde(default)]
    pub request_body: Option<String>,
    #[serde(default)]
    pub request_body_object_key: Option<String>,
    #[serde(default)]
    pub status_code: Option<u16>,
    #[serde(default)]
    #[serde(deserialize_with = "deserialize_map_or_default")]
    pub response_headers: HashMap<String, Value>,
    #[serde(default)]
    pub response_body: Option<String>,
    #[serde(default)]
    pub response_body_object_key: Option<String>,
    #[serde(default)]
    pub error_message: Option<String>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub attempted_at: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StaticTunnelSummary {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buffered_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offline_behavior: Option<String>,
    pub id: String,
    pub slug: String,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StaticTunnelsResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assigned_url: Option<StaticTunnelSummary>,
    #[serde(default)]
    pub assigned_url_enabled: bool,
    pub static_tunnels: Vec<StaticTunnelSummary>,
    pub limit: i64,
    pub used: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StaticTunnelCreateResponse {
    pub static_tunnel: StaticTunnelSummary,
    #[serde(default)]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TunnelLifecycleContract {
    pub id: String,
    pub version: String,
    pub schema: TunnelSchemaVersion,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TunnelSchemaVersion {
    pub major: u64,
    pub minor: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TunnelRouteResource {
    pub id: String,
    pub slug: String,
    pub kind: String,
    pub mode: String,
    pub status: String,
    #[serde(default)]
    pub expires_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TunnelSessionResource {
    pub id: String,
    pub organization_id: String,
    pub status: String,
    pub fence: u64,
    #[serde(default)]
    pub lease_expires_at: Option<String>,
    #[serde(default)]
    pub opened_at: Option<String>,
    #[serde(default)]
    pub closed_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub route: Option<TunnelRouteResource>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TunnelCaptureResource {
    pub id: String,
    pub organization_id: String,
    #[serde(default)]
    pub route_id: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub endpoint_id: Option<String>,
    pub origin: String,
    pub method: String,
    pub path: String,
    #[serde(default)]
    pub request_content_length: Option<u64>,
    pub request_body_captured: bool,
    #[serde(default)]
    pub provider_response_status: Option<u16>,
    pub captured_at: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TunnelAttemptResource {
    pub id: String,
    pub organization_id: String,
    pub capture_id: String,
    #[serde(default)]
    pub session_id: Option<String>,
    pub attempt_number: u64,
    #[serde(default)]
    pub delivery_kind: Option<String>,
    #[serde(default)]
    pub replay_of_delivery_id: Option<String>,
    #[serde(default)]
    pub response_status: Option<u16>,
    pub fence: u64,
    pub status: String,
    pub deadline_at: String,
    #[serde(default)]
    pub forward_started_at: Option<String>,
    #[serde(default)]
    pub response_observed_at: Option<String>,
    #[serde(default)]
    pub completed_at: Option<String>,
    #[serde(default)]
    pub error_code: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TunnelLifecycleEvent {
    pub id: String,
    pub position: u64,
    pub cursor: String,
    pub organization_id: String,
    pub capture_id: String,
    #[serde(default)]
    pub delivery_id: Option<String>,
    pub sequence: u64,
    #[serde(default)]
    pub fence: Option<u64>,
    #[serde(rename = "type")]
    pub event_type: String,
    #[serde(default)]
    pub metadata: Value,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TunnelCollection<T> {
    pub data: Vec<T>,
    pub meta: Value,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TunnelEventPage {
    pub data: Vec<TunnelLifecycleEvent>,
    pub meta: TunnelEventPageMeta,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TunnelEventPageMeta {
    pub cursor: String,
    pub has_more: bool,
    pub retention_days: u64,
    pub resync: Value,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TunnelReconnectDescriptor {
    pub resume_token: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MessageResponse {
    #[serde(default)]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct DataResponse<T> {
    data: T,
}

/// Filters for [`ApiClient::wait_for_endpoint_request`]. Headers are sent as
/// `header[<name>]=<value>` and body matches as `body[<JSON Pointer>]=<value>`.
#[derive(Debug, Default)]
pub struct RequestWaitFilters {
    pub since: Option<String>,
    pub method: Option<String>,
    pub path: Option<String>,
    pub event_type: Option<String>,
    pub event_id: Option<String>,
    pub headers: Vec<(String, String)>,
    pub body: Vec<(String, String)>,
}

impl RequestWaitFilters {
    fn query(&self, timeout_seconds: u64) -> Vec<(String, String)> {
        let mut query = vec![("timeout".to_string(), timeout_seconds.to_string())];
        let optional = [
            ("since", &self.since),
            ("method", &self.method),
            ("path", &self.path),
            ("event_type", &self.event_type),
            ("event_id", &self.event_id),
        ];
        for (name, value) in optional {
            if let Some(value) = value {
                query.push((name.to_string(), value.clone()));
            }
        }
        query.extend(
            self.headers
                .iter()
                .map(|(name, value)| (format!("header[{name}]"), value.clone())),
        );
        query.extend(
            self.body
                .iter()
                .map(|(pointer, value)| (format!("body[{pointer}]"), value.clone())),
        );
        query
    }
}

// ── Email inbox models ──────────────────────────────────────────────────────

/// An email inbox. The server also sends the inbox's SMTP sandbox settings,
/// which can include a password; they are not kept, so `--json` output is
/// safe to leave in CI logs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmailInbox {
    pub id: String,
    pub name: String,
    pub slug: String,
    pub email_address: String,
    #[serde(default)]
    pub email_count: Option<u64>,
    #[serde(default)]
    pub created_at: Option<String>,
}

/// A captured email as an inbox listing returns it. Fields the CLI does not
/// render stay in `other`, so `--json` prints the summary unchanged.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboxEmailSummary {
    pub id: String,
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub subject: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(flatten)]
    pub other: serde_json::Map<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboxEmailsResponse {
    pub data: Vec<InboxEmailSummary>,
    pub pagination: Pagination,
}

/// A captured email with its bodies and the values the server extracts from
/// them: `code` (the likely one-time code) and `verification_link`. Fields the
/// CLI does not render stay in `other`, so `--json` prints the whole email.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboxEmail {
    pub id: String,
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub recipients: Vec<String>,
    #[serde(default)]
    pub subject: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub codes: Vec<String>,
    #[serde(default)]
    pub verification_link: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub attachments: Vec<Value>,
    #[serde(flatten)]
    pub other: serde_json::Map<String, Value>,
}

/// Filters shared by an inbox's email listing and its wait call. `since` is
/// an RFC 3339 time or an email ID; `to` is an exact recipient; `from` and
/// `subject_contains` are case-insensitive substrings.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct EmailFilters {
    pub since: Option<String>,
    pub to: Option<String>,
    pub from: Option<String>,
    pub subject_contains: Option<String>,
}

impl EmailFilters {
    fn query(&self) -> impl Iterator<Item = (&'static str, &str)> + '_ {
        [
            ("since", &self.since),
            ("to", &self.to),
            ("from", &self.from),
            ("subject_contains", &self.subject_contains),
        ]
        .into_iter()
        .filter_map(|(name, value)| value.as_deref().map(|value| (name, value)))
    }
}

// ── Anonymous Endpoint models ───────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnonEndpointCreated {
    pub id: String,
    pub viewer_token: String,
    pub expires_at: String,
    pub webhook_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnonEndpointStatus {
    pub id: String,
    pub active: bool,
    #[serde(default)]
    pub expires_at: Option<String>,
    #[serde(default)]
    pub webhook_url: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnonEvent {
    pub id: String,
    pub endpoint_id: String,
    #[serde(default)]
    pub method: String,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    #[serde(deserialize_with = "deserialize_map_or_default")]
    pub headers: HashMap<String, Value>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub inserted_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnonEventsResponse {
    pub data: Vec<AnonEvent>,
    pub pagination: Pagination,
}

// ── Shared Request models ───────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SharedRequestSummary {
    pub id: String,
    pub share_token: String,
    #[serde(default)]
    pub share_url: Option<String>,
    pub debug_request_id: String,
    #[serde(default)]
    pub include_forwards: bool,
    #[serde(default)]
    pub password_protected: bool,
    #[serde(default)]
    pub expires_at: Option<String>,
    #[serde(default)]
    pub view_count: u64,
    #[serde(default)]
    pub last_viewed_at: Option<String>,
    #[serde(default)]
    pub created_by_user_id: Option<String>,
    #[serde(default)]
    pub inserted_at: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
}

// ── Uptime Monitor models ───────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UptimeMonitor {
    pub id: String,
    pub name: String,
    pub url: String,
    #[serde(default = "default_method")]
    pub method: String,
    #[serde(default)]
    pub headers: Option<HashMap<String, Value>>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub expected_status_code: Option<u16>,
    #[serde(default)]
    pub body_contains: Option<String>,
    #[serde(default)]
    pub check_interval: Option<u32>,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub current_status: Option<String>,
    #[serde(default)]
    pub last_checked_at: Option<String>,
    #[serde(default)]
    pub last_status_change_at: Option<String>,
    #[serde(default)]
    pub consecutive_failures: Option<u32>,
    #[serde(default)]
    pub failure_threshold: Option<u32>,
    #[serde(default)]
    pub email_enabled: bool,
    #[serde(default)]
    pub slack_enabled: bool,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
}

fn default_method() -> String {
    "get".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UptimeCheck {
    pub id: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub response_time_ms: Option<u64>,
    #[serde(default)]
    pub status_code: Option<u16>,
    #[serde(default)]
    pub error_message: Option<String>,
    #[serde(default)]
    pub checked_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UptimeChecksStats {
    #[serde(default)]
    pub uptime_percentage: Option<f64>,
    #[serde(default)]
    pub avg_response_time_ms: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UptimeChecksResponse {
    pub data: Vec<UptimeCheck>,
    pub pagination: Pagination,
    #[serde(default)]
    pub stats: Option<UptimeChecksStats>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TokenRefreshResponse {
    pub access_token: String,
    pub expires_in: u64,
}

pub struct ApiClient {
    client: Client,
    base_url: Option<String>,
}

pub fn default_base_url() -> Result<String> {
    let base_url = std::env::var("HOOKLISTENER_API_URL")
        .unwrap_or_else(|_| "https://app.hooklistener.com".to_string());
    validate_api_base_url(&base_url)?;
    Ok(base_url)
}

/// Build a client for API requests that never follows redirects.
///
/// reqwest's default policy follows up to ten redirects, and a 307/308 keeps
/// the request body and headers, so a credential in either (refresh token,
/// bearer token, relay plan) would be re-sent to whatever origin the
/// `Location` header names. The API is JSON-only and never redirects, so a
/// 3xx surfaces as a plain non-success status instead of being followed.
fn no_redirect_client() -> Result<Client> {
    Client::builder()
        .redirect(Policy::none())
        .build()
        .context("Failed to build HTTP client")
}

/// Drop the request URL from a `reqwest` error before it joins an error chain.
///
/// `reqwest::Error` prints its URL in both `Display` and `Debug`, and some
/// request URLs carry a credential: a share token in `/api/v1/shared/r/<token>`,
/// a device code in a query string. Map every send and body-read error through
/// this before attaching context, so the URL never reaches terminal output,
/// `--json` error causes, or logs. The rest of the error chain is kept.
pub(crate) fn strip_request_url(error: reqwest::Error) -> reqwest::Error {
    error.without_url()
}

/// Refresh an expired CLI access token using a refresh token (no auth needed).
pub async fn refresh_access_token(
    refresh_token: &str,
    base_url: &str,
) -> Result<TokenRefreshResponse> {
    validate_api_base_url(base_url)?;
    let url = format!("{}/api/v1/auth/refresh", base_url.trim_end_matches('/'));
    let body = serde_json::json!({ "refresh_token": refresh_token });

    let client = no_redirect_client()?;
    let response = client
        .post(&url)
        .timeout(TOKEN_REFRESH_REQUEST_TIMEOUT)
        .json(&body)
        .send()
        .await
        .map_err(strip_request_url)
        .context("Failed to refresh access token")?;

    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(server_response_error("Token refresh failed", status, &text));
    }

    serde_json::from_str(&text).context("Failed to parse refresh response")
}

/// Revoke a CLI refresh token server-side (best-effort, no auth needed).
pub async fn revoke_refresh_token(refresh_token: &str) -> Result<()> {
    let base_url = default_base_url()?;
    let url = format!("{}/api/v1/auth/revoke", base_url.trim_end_matches('/'));
    let body = serde_json::json!({ "refresh_token": refresh_token });

    let client = no_redirect_client()?;
    let _ = client.post(&url).json(&body).send().await;
    Ok(())
}

/// Exchange a long-lived HTTP credential for a short-lived relay handshake ticket.
pub async fn issue_relay_ticket(
    access_token: &str,
    base_url: &str,
    plan: &Value,
) -> Result<RelayTicket> {
    let http_base = relay_http_base_url(base_url)?;
    let url = format!(
        "{}/api/v1/tunnel/relay-tickets",
        http_base.trim_end_matches('/')
    );

    let response = no_redirect_client()?
        .post(url)
        .bearer_auth(access_token)
        .json(&serde_json::json!({"plan": plan}))
        .timeout(RELAY_TICKET_REQUEST_TIMEOUT)
        .send()
        .await
        .map_err(strip_request_url)
        .context("Failed to request relay handshake ticket")?;
    let status = response.status();
    let text = response.text().await.unwrap_or_default();

    if !status.is_success() {
        let permanent_client_error =
            status.is_client_error() && !matches!(status.as_u16(), 408 | 429);
        let failure = if permanent_client_error {
            "Relay handshake rejected"
        } else {
            "Relay handshake ticket request failed"
        };
        return Err(server_response_error(failure, status, &text));
    }

    serde_json::from_str::<RelayTicketEnvelope>(&text)
        .map(|envelope| envelope.data)
        .context("Failed to parse relay handshake ticket")
}

impl ApiClient {
    pub fn for_forwarding() -> Result<Self> {
        let client = Client::builder()
            .timeout(REPLAY_REQUEST_TIMEOUT)
            .redirect(Policy::none())
            .no_proxy()
            .build()
            .context("Failed to build replay client")?;
        Ok(Self {
            client,
            base_url: None,
        })
    }

    /// Create a client with no authentication (for anonymous endpoints).
    pub fn unauthenticated() -> Result<Self> {
        Self::unauthenticated_at(default_base_url()?)
    }

    pub fn unauthenticated_at(base_url: String) -> Result<Self> {
        let base_url = relay_http_base_url(&base_url)?;
        Ok(Self {
            client: no_redirect_client()?,
            base_url: Some(base_url),
        })
    }

    pub fn with_organization(
        access_token: String,
        organization_id: Option<String>,
    ) -> Result<Self> {
        Self::with_base_url(access_token, default_base_url()?, organization_id)
    }

    pub fn with_base_url(
        access_token: String,
        base_url: String,
        organization_id: Option<String>,
    ) -> Result<Self> {
        validate_api_base_url(&base_url)?;
        let mut headers = HeaderMap::new();
        let auth = format!("Bearer {}", access_token);
        headers.insert(
            AUTHORIZATION,
            HeaderValue::from_str(&auth).context("Invalid authorization header value")?,
        );

        if let Some(org_id) = organization_id {
            headers.insert(
                "x-organization-id",
                HeaderValue::from_str(&org_id).context("Invalid x-organization-id header value")?,
            );
        }

        let client = Client::builder()
            .default_headers(headers)
            .connect_timeout(API_CONNECT_TIMEOUT)
            .timeout(API_REQUEST_TIMEOUT)
            .redirect(Policy::none())
            .build()
            .context("Failed to build API client")?;

        Ok(Self {
            client,
            base_url: Some(base_url),
        })
    }

    #[cfg(test)]
    pub fn with_unauthenticated_base_url(base_url: String) -> Self {
        Self {
            client: Client::new(),
            base_url: Some(base_url),
        }
    }

    fn api_url(&self, path: &str) -> Result<String> {
        let base = self
            .base_url
            .as_ref()
            .ok_or_else(|| anyhow!("API base URL is not configured for this client"))?;
        Ok(format!(
            "{}/{}",
            base.trim_end_matches('/'),
            path.trim_start_matches('/')
        ))
    }

    async fn parse_json_response<T: DeserializeOwned>(
        &self,
        response: Response,
        context: &str,
    ) -> Result<T> {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(server_response_error(
                &format!("{context} failed"),
                status,
                &text,
            ));
        }

        serde_json::from_str(&text).with_context(|| format!("Failed to parse {} response", context))
    }

    async fn parse_tunnel_response<T: DeserializeOwned>(
        &self,
        response: Response,
        context: &str,
    ) -> Result<T> {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        if status.is_success() {
            return serde_json::from_str(&text)
                .with_context(|| format!("Failed to parse {context} response"));
        }

        let body: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        let error = body.get("error").unwrap_or(&Value::Null);
        let code = error
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("tunnel_api_error");
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or(context);
        let code = bounded_control_neutral_text(code);
        let message = bounded_control_neutral_text(message);

        if code == "cursor_expired" {
            return Err(TunnelLifecycleError::CursorExpired {
                earliest_cursor: error
                    .get("earliest_cursor")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                resync: error.get("resync").cloned().unwrap_or(Value::Null),
            }
            .into());
        }

        Err(TunnelLifecycleError::Api {
            status: status.as_u16(),
            code,
            message,
        }
        .into())
    }

    async fn get_tunnel_json<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, Option<String>)],
        context: &str,
    ) -> Result<T> {
        let mut url = Url::parse(&self.api_url(path)?)?;
        if query.iter().any(|(_, value)| value.is_some()) {
            let mut pairs = url.query_pairs_mut();
            for (key, value) in query {
                if let Some(value) = value {
                    pairs.append_pair(key, value);
                }
            }
        }
        let response = self
            .client
            .get(url)
            .send()
            .await
            .map_err(strip_request_url)
            .with_context(|| format!("Failed to {context}"))?;
        self.parse_tunnel_response(response, context).await
    }

    async fn post_tunnel_json<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &Value,
        context: &str,
    ) -> Result<T> {
        let response = self
            .client
            .post(self.api_url(path)?)
            .json(body)
            .send()
            .await
            .map_err(strip_request_url)
            .with_context(|| format!("Failed to {context}"))?;
        self.parse_tunnel_response(response, context).await
    }

    async fn get_json<T: DeserializeOwned>(&self, path: &str, context: &str) -> Result<T> {
        let url = self.api_url(path)?;
        let response = self
            .client
            .get(url)
            .send()
            .await
            .map_err(strip_request_url)
            .with_context(|| format!("Failed to {}", context))?;
        self.parse_json_response(response, context).await
    }

    async fn post_json<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &Value,
        context: &str,
    ) -> Result<T> {
        let url = self.api_url(path)?;
        let response = self
            .client
            .post(url)
            .json(body)
            .send()
            .await
            .map_err(strip_request_url)
            .with_context(|| format!("Failed to {}", context))?;
        self.parse_json_response(response, context).await
    }

    async fn patch_json<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &Value,
        context: &str,
    ) -> Result<T> {
        let url = self.api_url(path)?;
        let response = self
            .client
            .patch(url)
            .json(body)
            .send()
            .await
            .map_err(strip_request_url)
            .with_context(|| format!("Failed to {}", context))?;
        self.parse_json_response(response, context).await
    }

    async fn delete_json<T: DeserializeOwned>(&self, path: &str, context: &str) -> Result<T> {
        let url = self.api_url(path)?;
        let response = self
            .client
            .delete(url)
            .send()
            .await
            .map_err(strip_request_url)
            .with_context(|| format!("Failed to {}", context))?;
        self.parse_json_response(response, context).await
    }

    async fn delete_empty(&self, path: &str, context: &str) -> Result<()> {
        self.delete_url_empty(self.api_url(path)?, context).await
    }

    async fn delete_url_empty(&self, url: impl IntoUrl, context: &str) -> Result<()> {
        let response = self
            .client
            .delete(url)
            .send()
            .await
            .map_err(strip_request_url)
            .with_context(|| format!("Failed to {}", context))?;

        let status = response.status();
        if status.is_success() {
            return Ok(());
        }

        let text = response.text().await.unwrap_or_default();
        Err(server_response_error(
            &format!("{context} failed"),
            status,
            &text,
        ))
    }

    pub async fn list_organizations(&self) -> Result<Vec<Organization>> {
        self.get_json("/api/v1/organizations", "list organizations")
            .await
    }

    pub async fn list_endpoints(&self) -> Result<Vec<DebugEndpointSummary>> {
        let response: DataResponse<Vec<DebugEndpointSummary>> =
            self.get_json("/api/v1/endpoints", "list endpoints").await?;
        Ok(response.data)
    }

    pub async fn list_endpoint_requests(
        &self,
        endpoint_id: &str,
        page: u32,
        page_size: u32,
    ) -> Result<EndpointRequestsResponse> {
        let path = format!(
            "/api/v1/endpoints/{}/requests?page={}&page_size={}",
            endpoint_id, page, page_size
        );
        self.get_json(&path, "list endpoint requests").await
    }

    pub async fn create_endpoint(
        &self,
        name: &str,
        slug: Option<&str>,
    ) -> Result<DebugEndpointSummary> {
        let mut endpoint_body = serde_json::Map::new();
        endpoint_body.insert("name".to_string(), Value::String(name.to_string()));
        if let Some(slug_value) = slug {
            endpoint_body.insert("slug".to_string(), Value::String(slug_value.to_string()));
        }

        let body = Value::Object(
            [("debug_endpoint".to_string(), Value::Object(endpoint_body))]
                .into_iter()
                .collect(),
        );

        let response: DataResponse<DebugEndpointSummary> = self
            .post_json("/api/v1/endpoints", &body, "create endpoint")
            .await?;
        Ok(response.data)
    }

    pub async fn get_endpoint(&self, endpoint_id: &str) -> Result<DebugEndpointSummary> {
        let path = format!("/api/v1/endpoints/{}", endpoint_id);
        let response: DataResponse<DebugEndpointSummary> =
            self.get_json(&path, "get endpoint").await?;
        Ok(response.data)
    }

    pub async fn delete_endpoint(&self, endpoint_id: &str) -> Result<()> {
        let path = format!("/api/v1/endpoints/{}", endpoint_id);
        self.delete_empty(&path, "delete endpoint").await
    }

    pub async fn get_endpoint_request(
        &self,
        endpoint_id: &str,
        request_id: &str,
    ) -> Result<DebugRequestDetail> {
        let path = format!("/api/v1/endpoints/{}/requests/{}", endpoint_id, request_id);
        let response: DataResponse<DebugRequestDetail> =
            self.get_json(&path, "get endpoint request").await?;
        Ok(response.data)
    }

    /// Long-polls up to `timeout_seconds` (the server allows at most 60) for
    /// the next request matching `filters`; `None` when none arrives in time.
    pub async fn wait_for_endpoint_request(
        &self,
        endpoint_id: &str,
        filters: &RequestWaitFilters,
        timeout_seconds: u64,
    ) -> Result<Option<DebugRequestDetail>> {
        let path = format!("/api/v1/endpoints/{}/requests/wait", endpoint_id);
        let mut url = Url::parse(&self.api_url(&path)?).context("Invalid wait URL")?;
        url.query_pairs_mut()
            .extend_pairs(filters.query(timeout_seconds));
        let response = self
            .client
            .get(url)
            .send()
            .await
            .map_err(strip_request_url)
            .context("Failed to wait for endpoint request")?;

        if response.status() == StatusCode::NO_CONTENT {
            return Ok(None);
        }

        let response: DataResponse<DebugRequestDetail> = self
            .parse_json_response(response, "wait for endpoint request")
            .await?;
        Ok(Some(response.data))
    }

    pub async fn delete_endpoint_request(&self, endpoint_id: &str, request_id: &str) -> Result<()> {
        let path = format!("/api/v1/endpoints/{}/requests/{}", endpoint_id, request_id);
        self.delete_empty(&path, "delete endpoint request").await
    }

    pub async fn list_inboxes(&self) -> Result<Vec<EmailInbox>> {
        let response: DataResponse<Vec<EmailInbox>> =
            self.get_json("/api/v1/inboxes", "list inboxes").await?;
        Ok(response.data)
    }

    pub async fn create_inbox(&self, name: &str, slug: Option<&str>) -> Result<EmailInbox> {
        let mut body = serde_json::Map::new();
        body.insert("name".to_string(), Value::String(name.to_string()));
        if let Some(slug) = slug {
            body.insert("slug".to_string(), Value::String(slug.to_string()));
        }
        let response: DataResponse<EmailInbox> = self
            .post_json("/api/v1/inboxes", &Value::Object(body), "create inbox")
            .await?;
        Ok(response.data)
    }

    /// `/api/v1/inboxes/<inbox_id>/<segments>`, each segment percent-encoded.
    fn inbox_url(&self, inbox_id: &str, segments: &[&str]) -> Result<Url> {
        let mut url = Url::parse(&self.api_url("/api/v1/inboxes")?).context("Invalid inbox URL")?;
        url.path_segments_mut()
            .map_err(|_| anyhow!("Invalid inbox URL"))?
            .push(inbox_id)
            .extend(segments);
        Ok(url)
    }

    async fn get_url_json<T: DeserializeOwned>(&self, url: Url, context: &str) -> Result<T> {
        let response = self
            .client
            .get(url)
            .send()
            .await
            .map_err(strip_request_url)
            .with_context(|| format!("Failed to {context}"))?;
        self.parse_json_response(response, context).await
    }

    /// Emails in an inbox, newest first.
    pub async fn list_inbox_emails(
        &self,
        inbox_id: &str,
        filters: &EmailFilters,
        page: u32,
        page_size: u32,
    ) -> Result<InboxEmailsResponse> {
        let mut url = self.inbox_url(inbox_id, &["emails"])?;
        url.query_pairs_mut()
            .append_pair("page", &page.to_string())
            .append_pair("page_size", &page_size.to_string())
            .extend_pairs(filters.query());
        self.get_url_json(url, "list inbox emails").await
    }

    pub async fn get_inbox_email(&self, inbox_id: &str, email_id: &str) -> Result<InboxEmail> {
        let url = self.inbox_url(inbox_id, &["emails", email_id])?;
        let response: DataResponse<InboxEmail> = self.get_url_json(url, "get inbox email").await?;
        Ok(response.data)
    }

    /// Long-polls up to `timeout_seconds` (the server allows at most 60) for
    /// the next email matching `filters`; `None` when none arrives in time.
    /// With `since`, an email already received after it is returned at once.
    pub async fn wait_for_inbox_email(
        &self,
        inbox_id: &str,
        filters: &EmailFilters,
        timeout_seconds: u64,
    ) -> Result<Option<InboxEmail>> {
        let mut url = self.inbox_url(inbox_id, &["emails", "wait"])?;
        url.query_pairs_mut()
            .append_pair("timeout", &timeout_seconds.to_string())
            .extend_pairs(filters.query());
        let response = self
            .client
            .get(url)
            .send()
            .await
            .map_err(strip_request_url)
            .context("Failed to wait for inbox email")?;

        if response.status() == StatusCode::NO_CONTENT {
            return Ok(None);
        }

        let response: DataResponse<InboxEmail> = self
            .parse_json_response(response, "wait for inbox email")
            .await?;
        Ok(Some(response.data))
    }

    pub async fn forward_endpoint_request(
        &self,
        endpoint_id: &str,
        request_id: &str,
        target_url: &str,
        method: Option<&str>,
    ) -> Result<EndpointRequestForwardResponse> {
        let path = format!(
            "/api/v1/endpoints/{}/requests/{}/forward",
            endpoint_id, request_id
        );
        let mut body = serde_json::Map::new();
        body.insert(
            "target_url".to_string(),
            Value::String(target_url.to_string()),
        );
        if let Some(method_value) = method {
            body.insert(
                "method".to_string(),
                Value::String(method_value.to_string()),
            );
        }
        self.post_json(&path, &Value::Object(body), "forward endpoint request")
            .await
    }

    pub async fn run_endpoint_cases(
        &self,
        endpoint_id: &str,
        params: &CaseRunParams,
        key: &str,
    ) -> Result<CaseRunResult> {
        cases::validate_id(endpoint_id)?;
        if let Some(id) = params.case_suite_id.as_deref() {
            cases::validate_id(id)?;
        }
        self.case_action_request(
            &format!("/api/v1/endpoints/{endpoint_id}/cases/run/execute"),
            &serde_json::to_value(params)?,
            Some(key),
        )
        .await
    }

    pub async fn list_endpoint_request_forwards(
        &self,
        endpoint_id: &str,
        request_id: &str,
        page: u32,
        page_size: u32,
    ) -> Result<EndpointRequestForwardsResponse> {
        let path = format!(
            "/api/v1/endpoints/{}/requests/{}/forwards?page={}&page_size={}",
            endpoint_id, request_id, page, page_size
        );
        self.get_json(&path, "list endpoint request forwards").await
    }

    pub async fn get_forward(&self, forward_id: &str) -> Result<DebugRequestForwardDetail> {
        let path = format!("/api/v1/forwards/{}", forward_id);
        let response: DataResponse<DebugRequestForwardDetail> =
            self.get_json(&path, "get forward").await?;
        Ok(response.data)
    }

    pub async fn list_static_tunnels(
        &self,
        organization_id: &str,
    ) -> Result<StaticTunnelsResponse> {
        let path = format!("/api/v1/organizations/{}/static-tunnels", organization_id);
        self.get_json(&path, "list static tunnels").await
    }

    pub async fn create_static_tunnel(
        &self,
        organization_id: &str,
        slug: &str,
        name: Option<&str>,
        offline_behavior: &str,
    ) -> Result<StaticTunnelCreateResponse> {
        let path = format!("/api/v1/organizations/{}/static-tunnels", organization_id);
        let mut body = serde_json::Map::new();
        body.insert("slug".to_string(), Value::String(slug.to_string()));
        body.insert(
            "offline_behavior".into(),
            Value::String(offline_behavior.into()),
        );
        if let Some(name_value) = name {
            body.insert("name".to_string(), Value::String(name_value.to_string()));
        }
        self.post_json(&path, &Value::Object(body), "create static tunnel")
            .await
    }

    pub async fn delete_static_tunnel(
        &self,
        organization_id: &str,
        slug_id: &str,
    ) -> Result<MessageResponse> {
        let path = format!(
            "/api/v1/organizations/{}/static-tunnels/{}",
            organization_id, slug_id
        );
        self.delete_json(&path, "delete static tunnel").await
    }

    pub async fn tunnel_lifecycle_contract(&self) -> Result<TunnelLifecycleContract> {
        let response: DataResponse<TunnelLifecycleContract> = self
            .get_tunnel_json("/api/v1/tunnel/contract", &[], "read tunnel contract")
            .await?;
        Ok(response.data)
    }

    pub async fn list_tunnel_sessions(
        &self,
        limit: u16,
        status: Option<&str>,
    ) -> Result<TunnelCollection<TunnelSessionResource>> {
        self.get_tunnel_json(
            "/api/v1/tunnel/sessions",
            &[
                ("limit", Some(limit.to_string())),
                ("status", status.map(str::to_string)),
            ],
            "list tunnel sessions",
        )
        .await
    }

    pub async fn get_tunnel_session(&self, id: &str) -> Result<TunnelSessionResource> {
        let response: DataResponse<TunnelSessionResource> = self
            .get_tunnel_json(
                &format!("/api/v1/tunnel/sessions/{id}"),
                &[],
                "read tunnel session",
            )
            .await?;
        Ok(response.data)
    }

    pub async fn stop_tunnel_session(
        &self,
        id: &str,
        reason: Option<&str>,
    ) -> Result<TunnelSessionResource> {
        let response: DataResponse<TunnelSessionResource> = self
            .post_tunnel_json(
                &format!("/api/v1/tunnel/sessions/{id}/close"),
                &serde_json::json!({"reason": reason}),
                "stop tunnel session",
            )
            .await?;
        Ok(response.data)
    }

    pub async fn detach_tunnel_session(
        &self,
        id: &str,
        reason: Option<&str>,
    ) -> Result<TunnelSessionResource> {
        let response: DataResponse<TunnelSessionResource> = self
            .post_tunnel_json(
                &format!("/api/v1/tunnel/sessions/{id}/detach"),
                &serde_json::json!({"reason": reason}),
                "detach tunnel session",
            )
            .await?;
        Ok(response.data)
    }

    pub async fn create_anonymous_tunnel_route(
        &self,
        target: &Value,
        name: Option<&str>,
        ttl_seconds: u64,
    ) -> Result<AnonymousTunnelRouteCreated> {
        let response: DataResponse<AnonymousTunnelRouteCreated> = self
            .post_tunnel_json(
                "/api/v1/tunnel/anonymous-routes",
                &serde_json::json!({
                    "target": target,
                    "name": name,
                    "ttl_seconds": ttl_seconds,
                }),
                "create anonymous tunnel route",
            )
            .await?;
        Ok(response.data)
    }

    pub async fn issue_anonymous_tunnel_ticket(
        &self,
        id: &str,
        route_token: &str,
    ) -> Result<RelayTicket> {
        let response: DataResponse<RelayTicket> = self
            .post_tunnel_json(
                &format!("/api/v1/tunnel/anonymous-routes/{id}/relay-tickets"),
                &serde_json::json!({"route_token": route_token}),
                "rotate anonymous tunnel relay ticket",
            )
            .await?;
        Ok(response.data)
    }

    pub async fn claim_anonymous_tunnel_route(
        &self,
        id: &str,
        claim_token: &str,
    ) -> Result<ClaimedAnonymousTunnelRoute> {
        let response: DataResponse<ClaimedAnonymousTunnelRoute> = self
            .post_tunnel_json(
                &format!("/api/v1/tunnel/anonymous-routes/{id}/claim"),
                &serde_json::json!({"claim_token": claim_token}),
                "claim anonymous tunnel route",
            )
            .await?;
        Ok(response.data)
    }

    pub async fn reconnect_tunnel_session(&self, id: &str) -> Result<TunnelReconnectDescriptor> {
        let response: DataResponse<TunnelReconnectDescriptor> = self
            .post_tunnel_json(
                &format!("/api/v1/tunnel/sessions/{id}/reconnect"),
                &serde_json::json!({}),
                "prepare tunnel session reconnect",
            )
            .await?;
        Ok(response.data)
    }

    pub async fn list_tunnel_events(
        &self,
        cursor: Option<&str>,
        limit: u16,
        capture_id: Option<&str>,
        attempt_id: Option<&str>,
    ) -> Result<TunnelEventPage> {
        self.get_tunnel_json(
            "/api/v1/tunnel/events",
            &[
                ("cursor", cursor.map(str::to_string)),
                ("limit", Some(limit.to_string())),
                ("capture_id", capture_id.map(str::to_string)),
                ("delivery_id", attempt_id.map(str::to_string)),
            ],
            "read tunnel events",
        )
        .await
    }

    pub async fn get_tunnel_capture(&self, id: &str) -> Result<TunnelCaptureResource> {
        let response: DataResponse<TunnelCaptureResource> = self
            .get_tunnel_json(
                &format!("/api/v1/tunnel/captures/{id}"),
                &[],
                "read tunnel capture",
            )
            .await?;
        Ok(response.data)
    }

    pub async fn get_tunnel_attempt(&self, id: &str) -> Result<TunnelAttemptResource> {
        let response: DataResponse<TunnelAttemptResource> = self
            .get_tunnel_json(
                &format!("/api/v1/tunnel/deliveries/{id}"),
                &[],
                "read tunnel delivery attempt",
            )
            .await?;
        Ok(response.data)
    }

    // ── Uptime Monitor methods ──────────────────────────────────────────────

    pub async fn list_uptime_monitors(&self) -> Result<Vec<UptimeMonitor>> {
        let response: DataResponse<Vec<UptimeMonitor>> = self
            .get_json("/api/v1/uptime-monitors", "list uptime monitors")
            .await?;
        Ok(response.data)
    }

    pub async fn get_uptime_monitor(&self, id: &str) -> Result<UptimeMonitor> {
        let path = format!("/api/v1/uptime-monitors/{}", id);
        let response: DataResponse<UptimeMonitor> =
            self.get_json(&path, "get uptime monitor").await?;
        Ok(response.data)
    }

    pub async fn create_uptime_monitor(&self, params: &Value) -> Result<UptimeMonitor> {
        let body = serde_json::json!({ "uptime_monitor": params });
        let response: DataResponse<UptimeMonitor> = self
            .post_json("/api/v1/uptime-monitors", &body, "create uptime monitor")
            .await?;
        Ok(response.data)
    }

    pub async fn update_uptime_monitor(&self, id: &str, params: &Value) -> Result<UptimeMonitor> {
        let path = format!("/api/v1/uptime-monitors/{}", id);
        let body = serde_json::json!({ "uptime_monitor": params });
        let response: DataResponse<UptimeMonitor> = self
            .patch_json(&path, &body, "update uptime monitor")
            .await?;
        Ok(response.data)
    }

    pub async fn delete_uptime_monitor(&self, id: &str) -> Result<()> {
        let path = format!("/api/v1/uptime-monitors/{}", id);
        self.delete_empty(&path, "delete uptime monitor").await
    }

    pub async fn list_uptime_checks(
        &self,
        monitor_id: &str,
        page: u32,
        page_size: u32,
    ) -> Result<UptimeChecksResponse> {
        let path = format!(
            "/api/v1/uptime-monitors/{}/checks?page={}&page_size={}",
            monitor_id, page, page_size
        );
        self.get_json(&path, "list uptime checks").await
    }

    // ── Anonymous Endpoint methods ────────────────────────────────────────────

    pub async fn create_anon_endpoint(
        &self,
        ttl_seconds: Option<u64>,
    ) -> Result<AnonEndpointCreated> {
        let mut body = serde_json::Map::new();
        if let Some(ttl) = ttl_seconds {
            body.insert("ttl_seconds".to_string(), Value::Number(ttl.into()));
        }
        self.post_json(
            "/api/v1/anon/endpoints",
            &Value::Object(body),
            "create anonymous endpoint",
        )
        .await
    }

    pub async fn get_anon_endpoint(&self, id: &str) -> Result<AnonEndpointStatus> {
        let path = format!("/api/v1/anon/endpoints/{}", id);
        self.get_json(&path, "get anonymous endpoint").await
    }

    pub async fn list_anon_events(
        &self,
        endpoint_id: &str,
        page: u32,
        page_size: u32,
    ) -> Result<AnonEventsResponse> {
        let path = format!(
            "/api/v1/anon/endpoints/{}/events?page={}&page_size={}",
            endpoint_id, page, page_size
        );
        self.get_json(&path, "list anonymous endpoint events").await
    }

    pub async fn get_anon_event(&self, endpoint_id: &str, event_id: &str) -> Result<AnonEvent> {
        let path = format!("/api/v1/anon/endpoints/{}/events/{}", endpoint_id, event_id);
        self.get_json(&path, "get anonymous endpoint event").await
    }

    // ── Shared Request methods ──────────────────────────────────────────────

    pub async fn create_shared_request(
        &self,
        debug_request_id: &str,
        expires_in_hours: Option<u64>,
        password: Option<&str>,
        include_forwards: bool,
    ) -> Result<SharedRequestSummary> {
        let path = format!("/api/v1/debug-requests/{}/share", debug_request_id);
        let mut share_body = serde_json::Map::new();
        if let Some(hours) = expires_in_hours {
            share_body.insert("expires_in_hours".to_string(), Value::Number(hours.into()));
        }
        if let Some(pw) = password {
            share_body.insert("password".to_string(), Value::String(pw.to_string()));
        }
        share_body.insert(
            "include_forwards".to_string(),
            Value::Bool(include_forwards),
        );

        let body = Value::Object(
            [("share".to_string(), Value::Object(share_body))]
                .into_iter()
                .collect(),
        );

        let response: DataResponse<SharedRequestSummary> = self
            .post_json(&path, &body, "create shared request")
            .await?;
        Ok(response.data)
    }

    pub async fn list_shared_requests(
        &self,
        debug_request_id: &str,
    ) -> Result<Vec<SharedRequestSummary>> {
        let path = format!("/api/v1/debug-requests/{}/shares", debug_request_id);
        let response: DataResponse<Vec<SharedRequestSummary>> =
            self.get_json(&path, "list shared requests").await?;
        Ok(response.data)
    }

    /// `/api/v1/shared/r/<token>`, the token percent-encoded as one path
    /// segment so a `/`, `?`, `#` or `%` in it cannot change the resource.
    fn shared_request_url(&self, token: &str) -> Result<Url> {
        // `push` silently drops "." and "..", which would address the parent.
        if matches!(token, "" | "." | "..") {
            return Err(anyhow!("Invalid share token"));
        }
        let mut url =
            Url::parse(&self.api_url("/api/v1/shared/r")?).context("Invalid shared request URL")?;
        url.path_segments_mut()
            .map_err(|_| anyhow!("Invalid shared request URL"))?
            .push(token);
        Ok(url)
    }

    pub async fn get_shared_request(&self, token: &str) -> Result<Value> {
        let url = self.shared_request_url(token)?;
        let response: DataResponse<Value> = self.get_url_json(url, "get shared request").await?;
        Ok(response.data)
    }

    pub async fn revoke_shared_request(&self, token: &str) -> Result<()> {
        let url = self.shared_request_url(token)?;
        self.delete_url_empty(url, "revoke shared request").await
    }

    pub async fn forward_request(
        &self,
        original_request: &WebhookRequest,
        target_url: &str,
    ) -> Result<ForwardResponse> {
        let body = original_request.replay_body()?;
        let method = reqwest::Method::from_bytes(original_request.method.as_bytes())?;
        let start_time = Instant::now();
        let target = TargetPolicy::resolve(target_url, false, false).await?;
        let replay_client = target.http_client_with_timeout(REPLAY_REQUEST_TIMEOUT)?;
        let url = original_request.with_query(target.request_url("", None)?);
        let mut request_builder = replay_client.request(method, url);
        for (key, value) in original_request.replay_headers() {
            request_builder = request_builder.header(key, value);
        }
        if !body.is_empty() {
            request_builder = request_builder.body(body.to_owned());
        }

        // Execute the request
        match request_builder.send().await {
            Ok(mut response) => {
                let status_code = response.status().as_u16();

                // Extract response headers
                let mut response_headers = HashMap::new();
                for (key, value) in response.headers() {
                    if let Ok(value_str) = value.to_str() {
                        response_headers.insert(key.to_string(), value_str.to_string());
                    }
                }

                // Decode a bounded, content-aware preview for display. The tunnel path
                // separately preserves original response bytes for the public caller.
                let body = match read_replay_response_body(&mut response).await {
                    Ok(bytes) => {
                        crate::tunnel::body_preview(&bytes, &response_headers).unwrap_or_default()
                    }
                    Err(error) => format!("({error})"),
                };

                let duration = start_time.elapsed();

                Ok(ForwardResponse {
                    success: (200..300).contains(&status_code),
                    status_code: Some(status_code),
                    headers: response_headers,
                    body,
                    error_message: None,
                    target_url: target_url.to_string(),
                    duration_ms: duration.as_millis() as u64,
                })
            }
            Err(error) => {
                let duration = start_time.elapsed();

                Ok(ForwardResponse {
                    success: false,
                    status_code: None,
                    headers: HashMap::new(),
                    body: String::new(),
                    error_message: Some(bounded_control_neutral_text(
                        &strip_request_url(error).to_string(),
                    )),
                    target_url: target_url.to_string(),
                    duration_ms: duration.as_millis() as u64,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::GzEncoder};
    use std::io::Write;

    fn replay_test_request(method: &str) -> WebhookRequest {
        WebhookRequest {
            id: "req-replay".to_string(),
            timestamp: 0,
            remote_addr: "127.0.0.1".to_string(),
            headers: HashMap::new(),
            content_length: 0,
            method: method.to_string(),
            url: "/webhook".to_string(),
            path: Some("/webhook".to_string()),
            query_params: HashMap::new(),
            created_at: "2024-01-01".to_string(),
            body_preview: None,
            body: None,
        }
    }

    #[test]
    fn server_url_validation_accepts_tls_api_and_websocket_urls() {
        let urls = [
            ("https://app.hooklistener.com", ServerUrlKind::Api),
            ("wss://api.hooklistener.com", ServerUrlKind::WebSocket),
        ];

        assert!(urls.into_iter().all(|(url, kind)| matches!(
            validate_server_url(url, kind, false),
            Ok(ServerUrlSecurity::Tls)
        )));
    }

    #[test]
    fn server_url_validation_accepts_loopback_cleartext_without_opt_in() {
        let urls = [
            ("http://localhost:4000", ServerUrlKind::Api),
            ("ws://127.0.0.1:4000", ServerUrlKind::WebSocket),
            ("ws://[::1]:4000", ServerUrlKind::WebSocket),
        ];

        assert!(urls.into_iter().all(|(url, kind)| matches!(
            validate_server_url(url, kind, false),
            Ok(ServerUrlSecurity::LoopbackCleartext)
        )));
    }

    #[test]
    fn server_url_validation_rejects_remote_cleartext_api_without_opt_in() {
        let error =
            validate_server_url("http://dev.example.com", ServerUrlKind::Api, false).unwrap_err();

        assert!(
            error
                .to_string()
                .contains("Cleartext Hooklistener API URLs are blocked")
        );
    }

    #[test]
    fn server_url_validation_rejects_remote_cleartext_websocket_without_opt_in() {
        let error = validate_server_url("ws://dev.example.com", ServerUrlKind::WebSocket, false)
            .unwrap_err();

        assert!(
            error
                .to_string()
                .contains("Cleartext Hooklistener WebSocket URLs are blocked")
        );
    }

    #[test]
    fn server_url_validation_accepts_remote_cleartext_with_explicit_dev_opt_in() {
        let urls = [
            ("http://dev.example.com", ServerUrlKind::Api),
            ("ws://dev.example.com", ServerUrlKind::WebSocket),
        ];

        assert!(urls.into_iter().all(|(url, kind)| matches!(
            validate_server_url(url, kind, true),
            Ok(ServerUrlSecurity::ExplicitDevCleartext)
        )));
    }

    #[test]
    fn server_url_validation_rejects_unsupported_scheme() {
        let error =
            validate_server_url("ftp://dev.example.com", ServerUrlKind::Api, true).unwrap_err();

        assert!(
            error
                .to_string()
                .contains("Unsupported Hooklistener API URL scheme 'ftp'")
        );
    }

    #[test]
    fn server_url_validation_rejects_malformed_url() {
        let error = validate_server_url("not a URL", ServerUrlKind::Api, false).unwrap_err();

        assert!(error.to_string().contains("Invalid Hooklistener API URL"));
    }

    #[test]
    fn server_response_error_omits_unstructured_response_body() {
        let error = server_response_error(
            "Request failed",
            StatusCode::BAD_GATEWAY,
            "<html>secret\u{1b}]52;c;payload\u{7}</html>",
        );

        assert_eq!(error.to_string(), "Request failed (HTTP 502 Bad Gateway)");
    }

    #[test]
    fn structured_server_error_detail_neutralizes_controls() {
        let body = serde_json::json!({
            "error": {
                "code": "denied\nforged",
                "message": "bad\u{1b}[31mrequest\r"
            }
        })
        .to_string();

        assert_eq!(
            structured_server_error_detail(&body).as_deref(),
            Some(r"code=denied\nforged; message=bad\u{1b}[31mrequest\r")
        );
    }

    #[test]
    fn structured_server_error_detail_is_bounded() {
        let body = serde_json::json!({
            "error": {"message": "x".repeat(MAX_SERVER_ERROR_DETAIL_BYTES * 2)}
        })
        .to_string();
        let detail = structured_server_error_detail(&body).unwrap();

        assert!(detail.len() <= MAX_SERVER_ERROR_DETAIL_BYTES);
    }

    #[test]
    fn server_response_error_keeps_the_plan_upgrade_link() {
        let upgrade_url = "https://app.hooklistener.com/organization/settings/billing?upgrade_source=api_static_tunnels";
        let body = serde_json::json!({
            "error": "Static tunnel limit reached (1). Delete an existing one or upgrade your plan.",
            "upgrade": {
                "reason": "plan_limit_reached",
                "resource": "static_tunnels",
                "limit": 1,
                "plan": "free_plan",
                "trial_available": true,
                "upgrade_url": upgrade_url
            }
        })
        .to_string();

        let error =
            server_response_error("create static tunnel failed", StatusCode::FORBIDDEN, &body);

        assert_eq!(
            error.to_string(),
            "create static tunnel failed (HTTP 403 Forbidden; message=Static tunnel limit reached (1). Delete an existing one or upgrade your plan.)"
        );
        assert_eq!(crate::errors::error_code(&error), "plan_limit_reached");
        assert_eq!(
            crate::errors::error_hint(&error),
            Some(format!("Start a free Pro trial to lift this limit: {upgrade_url}").as_str())
        );

        let receipt = crate::errors::json_error_receipt(&error);
        assert_eq!(receipt["error"]["details"]["upgrade_url"], upgrade_url);
        assert_eq!(receipt["error"]["details"]["trial_available"], true);
    }

    #[test]
    fn plan_feature_errors_without_a_trial_point_to_the_plans() {
        let body = serde_json::json!({
            "error": "Static tunnels are not available on your current plan. Please upgrade.",
            "upgrade": {
                "reason": "plan_feature_unavailable",
                "trial_available": false,
                "upgrade_url": "https://app.hooklistener.com/organization/settings/billing"
            }
        })
        .to_string();

        let error = server_response_error("Request failed", StatusCode::FORBIDDEN, &body)
            .context("create static tunnel");

        assert_eq!(
            crate::errors::error_code(&error),
            "plan_feature_unavailable"
        );
        assert_eq!(
            crate::errors::error_hint(&error),
            Some(
                "Upgrade your plan to lift this limit: https://app.hooklistener.com/organization/settings/billing"
            )
        );
    }

    #[test]
    fn plan_upgrade_links_must_be_https_or_loopback() {
        assert_eq!(safe_upgrade_url("javascript:alert(1)"), None);
        assert_eq!(safe_upgrade_url("http://billing.example/upgrade"), None);
        assert_eq!(
            safe_upgrade_url("http://localhost:4000/organization/settings/billing").as_deref(),
            Some("http://localhost:4000/organization/settings/billing")
        );

        let escaped = safe_upgrade_url("https://app.hooklistener.com/billing?x=\u{1b}]52;c;e\u{7}")
            .expect("https link is kept");
        assert!(!escaped.contains('\u{1b}') && !escaped.contains('\u{7}'));

        let too_long = format!("https://app.hooklistener.com/{}", "a".repeat(600));
        assert_eq!(safe_upgrade_url(&too_long), None);
    }

    #[test]
    fn server_response_error_ignores_an_unusable_upgrade_link() {
        let body = serde_json::json!({
            "error": "Nope",
            "upgrade": {"upgrade_url": "ftp://billing.example"}
        })
        .to_string();

        let error = server_response_error("Request failed", StatusCode::FORBIDDEN, &body);

        assert!(error.downcast_ref::<PlanLimitError>().is_none());
        assert_eq!(crate::errors::error_code(&error), "command_failed");
        assert_eq!(crate::errors::error_hint(&error), None);
    }

    #[tokio::test]
    async fn relay_ticket_exchange_uses_authorization_header_and_parses_safe_receipt() {
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("POST", "/api/v1/tunnel/relay-tickets")
            .match_header("authorization", "Bearer access-secret")
            .match_body(mockito::Matcher::PartialJson(serde_json::json!({
                "plan": {"mode": "capture_forward"}
            })))
            .with_status(201)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"data":{"ticket":"hktr_once","scope":"relay:listen","plan_fingerprint":"fingerprint","expires_at":"2026-07-14T20:01:00Z"}}"#,
            )
            .create_async()
            .await;

        let ticket = issue_relay_ticket(
            "access-secret",
            &server.url(),
            &serde_json::json!({"mode": "capture_forward"}),
        )
        .await
        .unwrap();

        assert_eq!(ticket.ticket, "hktr_once");
        assert_eq!(ticket.scope, "relay:listen");
        assert_eq!(ticket.plan_fingerprint, "fingerprint");
        assert_eq!(ticket.expires_at, "2026-07-14T20:01:00Z");
        assert_eq!(ticket.supported_protocol_versions, vec![2]);
        mock.assert_async().await;
    }

    #[tokio::test]
    async fn relay_ticket_exchange_parses_tunnel_protocol_capabilities() {
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("POST", "/api/v1/tunnel/relay-tickets")
            .with_status(201)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"data":{"ticket":"hktr_once","scope":"relay:tunnel","plan_fingerprint":"fingerprint","expires_at":"2026-07-14T20:01:00Z","supported_protocol_versions":[3,2]}}"#,
            )
            .create_async()
            .await;

        let ticket = issue_relay_ticket(
            "access-secret",
            &server.url(),
            &serde_json::json!({"mode": "direct_response"}),
        )
        .await
        .unwrap();

        assert_eq!(ticket.supported_protocol_versions, vec![3, 2]);
        mock.assert_async().await;
    }

    #[tokio::test]
    async fn relay_ticket_exchange_classifies_permanent_http_rejections() {
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("POST", "/api/v1/tunnel/relay-tickets")
            .with_status(401)
            .with_body(r#"{"error":{"code":"unauthorized"}}"#)
            .create_async()
            .await;

        let error = match issue_relay_ticket(
            "expired-secret",
            &server.url(),
            &serde_json::json!({"mode": "capture_forward"}),
        )
        .await
        {
            Ok(_) => panic!("expected relay-ticket rejection"),
            Err(error) => error,
        };

        assert!(error.to_string().contains("Relay handshake rejected"));
        assert!(error.to_string().contains("HTTP 401 Unauthorized"));
        mock.assert_async().await;
    }

    #[tokio::test]
    async fn anonymous_tunnel_api_bootstraps_rotates_and_claims_without_mixing_credentials() {
        let mut server = mockito::Server::new_async().await;
        let create_mock = server
            .mock("POST", "/api/v1/tunnel/anonymous-routes")
            .match_body(mockito::Matcher::PartialJson(serde_json::json!({
                "name": "stable-demo",
                "ttl_seconds": 900,
                "target": {"host": "localhost", "port": 3000}
            })))
            .with_status(201)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"data":{"id":"anon-123","slug":"stable-demo","url":"https://stable-demo.hook.events","stable_name":true,"expires_at":"2026-07-14T20:15:00Z","route_token":"hkar_route-secret","claim_token":"hkac_claim-secret","relay_ticket":{"ticket":"hktr_first","scope":"relay:tunnel","plan_fingerprint":"first-fingerprint","expires_at":"2026-07-14T20:01:00Z"},"limits":{"body_bytes":1048576}}}"#,
            )
            .create_async()
            .await;
        let rotate_mock = server
            .mock(
                "POST",
                "/api/v1/tunnel/anonymous-routes/anon-123/relay-tickets",
            )
            .match_body(mockito::Matcher::Json(serde_json::json!({
                "route_token": "hkar_route-secret"
            })))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"data":{"ticket":"hktr_second","scope":"relay:tunnel","plan_fingerprint":"second-fingerprint","expires_at":"2026-07-14T20:02:00Z"}}"#,
            )
            .create_async()
            .await;
        let claim_mock = server
            .mock("POST", "/api/v1/tunnel/anonymous-routes/anon-123/claim")
            .match_header("authorization", "Bearer access-secret")
            .match_header("x-organization-id", "org-123")
            .match_body(mockito::Matcher::Json(serde_json::json!({
                "claim_token": "hkac_claim-secret"
            })))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"data":{"id":"route-claimed","slug":"stable-demo","kind":"static","status":"active","claimed_at":"2026-07-14T20:03:00Z","privacy":{"pre_claim_captures_discarded":true,"captures_transferred":0}}}"#,
            )
            .create_async()
            .await;

        let public = ApiClient::with_unauthenticated_base_url(server.url());
        let created = public
            .create_anonymous_tunnel_route(
                &serde_json::json!({"host": "localhost", "port": 3000}),
                Some("stable-demo"),
                900,
            )
            .await
            .unwrap();
        assert_eq!(created.route_token, "hkar_route-secret");
        assert_eq!(created.claim_token, "hkac_claim-secret");

        let rotated = public
            .issue_anonymous_tunnel_ticket(&created.id, &created.route_token)
            .await
            .unwrap();
        assert_eq!(rotated.ticket, "hktr_second");

        let authenticated = ApiClient::with_base_url(
            "access-secret".to_string(),
            server.url(),
            Some("org-123".to_string()),
        )
        .unwrap();
        let claimed = authenticated
            .claim_anonymous_tunnel_route(&created.id, &created.claim_token)
            .await
            .unwrap();
        assert_eq!(claimed.kind, "static");
        assert_eq!(claimed.privacy["captures_transferred"], 0);

        create_mock.assert_async().await;
        rotate_mock.assert_async().await;
        claim_mock.assert_async().await;
    }

    #[tokio::test]
    async fn detach_tunnel_session_posts_reason_and_returns_preserved_route() {
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("POST", "/api/v1/tunnel/sessions/session-123/detach")
            .match_header("authorization", "Bearer test-token")
            .match_header("x-organization-id", "org-123")
            .match_body(mockito::Matcher::Json(serde_json::json!({
                "reason": "switching machines"
            })))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"data":{"id":"session-123","organization_id":"org-123","status":"active","fence":2,"created_at":"2026-07-14T20:00:00Z","updated_at":"2026-07-14T20:00:01Z","route":{"id":"route-123","slug":"stable-demo","kind":"static","mode":"direct_response","status":"active","expires_at":null}}}"#,
            )
            .create_async()
            .await;
        let client = ApiClient::with_base_url(
            "test-token".to_string(),
            server.url(),
            Some("org-123".to_string()),
        )
        .unwrap();

        let session = client
            .detach_tunnel_session("session-123", Some("switching machines"))
            .await
            .unwrap();
        assert_eq!(session.fence, 2);
        assert_eq!(session.route.unwrap().status, "active");
        mock.assert_async().await;
    }

    #[tokio::test]
    async fn manual_forward_refuses_partial_bodies_and_sends_a_complete_delete() {
        let mut server = mockito::Server::new_async().await;
        let expected = server
            .mock("DELETE", "/orders/1000")
            .match_query(mockito::Matcher::Exact("a=north+wind&z=%26".into()))
            .match_body("保留")
            .match_header("content-type", "text/plain")
            .with_status(503)
            .with_body("busy")
            .expect(1)
            .create_async()
            .await;
        let mut request = replay_test_request("DELETE");
        request.content_length = 6;
        request
            .headers
            .insert("content-type".into(), "text/plain".into());
        request.query_params =
            HashMap::from([("z".into(), "&".into()), ("a".into(), "north wind".into())]);
        let client = ApiClient::for_forwarding().unwrap();
        let target = format!("{}/orders/1000", server.url());
        for (body, preview) in [(None, None), (None, Some("保留")), (Some("保"), None)] {
            request.body = body.map(str::to_owned);
            request.body_preview = preview.map(str::to_owned);
            let error = client.forward_request(&request, &target).await.unwrap_err();
            assert!(error.to_string().contains("Incomplete body"));
        }
        request.body = Some("保留".into());
        let response = client.forward_request(&request, &target).await.unwrap();
        assert!(!response.success);
        assert_eq!(response.status_code, Some(503));
        assert_eq!(response.body, "busy");
        expected.assert_async().await;
    }

    #[tokio::test]
    async fn test_forward_request_success() {
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("POST", "/webhook")
            .with_status(200)
            .with_body("ok")
            .create_async()
            .await;

        let client =
            ApiClient::with_base_url("test-token".to_string(), server.url(), None).unwrap();

        let request = WebhookRequest {
            id: "req-1".to_string(),
            timestamp: 0,
            remote_addr: "127.0.0.1".to_string(),
            headers: HashMap::new(),
            content_length: 0,
            method: "POST".to_string(),
            url: "/webhook".to_string(),
            path: Some("/webhook".to_string()),
            query_params: HashMap::new(),
            created_at: "2024-01-01".to_string(),
            body_preview: Some("{}".to_string()),
            body: Some("{}".to_string()),
        };

        let target_url = format!("{}/webhook", server.url());
        let result = client.forward_request(&request, &target_url).await.unwrap();
        assert!(result.success);
        assert_eq!(result.status_code, Some(200));
        mock.assert_async().await;
    }

    #[tokio::test]
    async fn test_forward_request_drops_untrusted_proxy_headers() {
        let mut server = mockito::Server::new_async().await;
        let mut mock = server
            .mock("POST", "/webhook")
            .match_header("stripe-signature", "t=1,v1=abc");
        for header in [
            "forwarded",
            "x-real-ip",
            "true-client-ip",
            "client-ip",
            "via",
        ] {
            mock = mock.match_header(header, mockito::Matcher::Missing);
        }
        let mock = mock.with_status(200).with_body("ok").create_async().await;

        let client =
            ApiClient::with_base_url("test-token".to_string(), server.url(), None).unwrap();
        let request = WebhookRequest {
            id: "req-1".to_string(),
            timestamp: 0,
            remote_addr: "127.0.0.1".to_string(),
            headers: [
                ("Stripe-Signature", "t=1,v1=abc"),
                ("Forwarded", "for=203.0.113.9"),
                ("X-Real-IP", "203.0.113.9"),
                ("True-Client-IP", "203.0.113.9"),
                ("Client-IP", "203.0.113.9"),
                ("Via", "1.1 evil.example"),
            ]
            .into_iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect(),
            content_length: 0,
            method: "POST".to_string(),
            url: "/webhook".to_string(),
            path: Some("/webhook".to_string()),
            query_params: HashMap::new(),
            created_at: "2024-01-01".to_string(),
            body_preview: Some("{}".to_string()),
            body: Some("{}".to_string()),
        };

        let target_url = format!("{}/webhook", server.url());
        let result = client.forward_request(&request, &target_url).await.unwrap();
        assert_eq!(result.status_code, Some(200));
        mock.assert_async().await;
    }

    #[tokio::test]
    async fn test_forward_request_decodes_compressed_response_for_display() {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(b"compressed forward response").unwrap();
        let compressed = encoder.finish().unwrap();
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("GET", "/webhook")
            .with_status(200)
            .with_header("content-type", "text/plain; charset=utf-8")
            .with_header("content-encoding", "gzip")
            .with_body(compressed)
            .create_async()
            .await;

        let client =
            ApiClient::with_base_url("test-token".to_string(), server.url(), None).unwrap();
        let request = WebhookRequest {
            id: "req-1".to_string(),
            timestamp: 0,
            remote_addr: "127.0.0.1".to_string(),
            headers: HashMap::new(),
            content_length: 0,
            method: "GET".to_string(),
            url: "/webhook".to_string(),
            path: Some("/webhook".to_string()),
            query_params: HashMap::new(),
            created_at: "2024-01-01".to_string(),
            body_preview: None,
            body: None,
        };

        let target_url = format!("{}/webhook", server.url());
        let result = client.forward_request(&request, &target_url).await.unwrap();

        assert!(result.success);
        assert_eq!(result.body, "compressed forward response");
        mock.assert_async().await;
    }

    #[tokio::test]
    async fn test_forward_request_connection_refused() {
        let client = ApiClient::with_base_url(
            "test-token".to_string(),
            "http://localhost:1".to_string(),
            None,
        )
        .unwrap();

        let request = WebhookRequest {
            id: "req-1".to_string(),
            timestamp: 0,
            remote_addr: "127.0.0.1".to_string(),
            headers: HashMap::new(),
            content_length: 0,
            method: "POST".to_string(),
            url: "/webhook".to_string(),
            path: Some("/webhook".to_string()),
            query_params: HashMap::new(),
            created_at: "2024-01-01".to_string(),
            body_preview: None,
            body: None,
        };

        let result = client
            .forward_request(&request, "http://localhost:1/webhook")
            .await
            .unwrap();
        assert!(!result.success);
        assert!(result.error_message.is_some());
    }

    #[tokio::test]
    async fn replay_rejects_non_loopback_target_before_sending() {
        let client = ApiClient::for_forwarding().unwrap();
        let request = replay_test_request("GET");

        let error = client
            .forward_request(&request, "http://169.254.169.254/latest/meta-data")
            .await
            .unwrap_err();

        assert!(
            error
                .to_string()
                .contains("target_non_loopback_requires_scope")
        );
    }

    #[tokio::test]
    async fn replay_does_not_follow_redirects() {
        let mut server = mockito::Server::new_async().await;
        let redirect = server
            .mock("GET", "/start")
            .with_status(302)
            .with_header("location", "/unexpected")
            .create_async()
            .await;
        let unexpected = server
            .mock("GET", "/unexpected")
            .expect(0)
            .with_status(200)
            .create_async()
            .await;
        let client = ApiClient::for_forwarding().unwrap();

        let response = client
            .forward_request(
                &replay_test_request("GET"),
                &format!("{}/start", server.url()),
            )
            .await
            .unwrap();

        assert_eq!((response.success, response.status_code), (false, Some(302)));
        redirect.assert_async().await;
        unexpected.assert_async().await;
    }

    #[tokio::test]
    async fn replay_bounds_response_body_buffering() {
        let mut server = mockito::Server::new_async().await;
        let oversized_body = vec![b'x'; MAX_REPLAY_RESPONSE_BODY_BYTES + 1];
        let response_mock = server
            .mock("GET", "/large")
            .with_status(200)
            .with_body(oversized_body)
            .create_async()
            .await;
        let client = ApiClient::for_forwarding().unwrap();

        let response = client
            .forward_request(
                &replay_test_request("GET"),
                &format!("{}/large", server.url()),
            )
            .await
            .unwrap();

        assert_eq!(
            response.body,
            format!("(Replay response body exceeded {MAX_REPLAY_RESPONSE_BODY_BYTES} bytes)")
        );
        response_mock.assert_async().await;
    }

    #[tokio::test]
    async fn replay_connection_error_does_not_include_target_url() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let sensitive_path = "sensitive-replay-target";
        let target = format!("http://127.0.0.1:{port}/{sensitive_path}");
        let client = ApiClient::for_forwarding().unwrap();

        let response = client
            .forward_request(&replay_test_request("POST"), &target)
            .await
            .unwrap();
        let error = response.error_message.unwrap();

        assert!(
            !error.contains(sensitive_path),
            "error exposed URL: {error}"
        );
    }

    #[test]
    fn case_error_details_preserve_codes_without_dumping_other_fields() {
        let detail = structured_server_error_detail(r#"{"errors":{"code":"idempotency_key_conflict","detail":"Key used with different inputs","request_body":"SECRET-PAYLOAD"}}"#).unwrap();
        assert_eq!(
            detail,
            "code=idempotency_key_conflict; message=Key used with different inputs"
        );
        assert!(!detail.contains("SECRET-PAYLOAD"));
    }

    #[tokio::test]
    async fn test_run_endpoint_cases_posts_params_and_returns_data() {
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("POST", "/api/v1/endpoints/ep_123/cases/run/execute")
            .match_header("authorization", "Bearer test-token")
            .match_header("idempotency-key", "test-case-key")
            .match_body(mockito::Matcher::Json(serde_json::json!({
                "target_url": "http://localhost:3000/webhooks"
            })))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"data":{"$schema":"hooklistener.cases.action/1","schema_version":1,"idempotency":{"key":"test-case-key","tool_name":"http.case.run/1","disposition":"executed"},"id":"run_123","case_suite_run_id":"run_123","case_suite_run_url":"/api/v1/case-runs/run_123","status":"completed","result_status":"passed","async":false,"waited":true,"endpoint_id":"ep_123","target":{"type":"custom","url":"http://localhost:3000/webhooks"},"total_count":1,"queued_count":0,"failed_count":0,"completed_count":1,"passed_count":1,"forwards":[],"failures":[]}}"#,
            )
            .create_async()
            .await;

        let client =
            ApiClient::with_base_url("test-token".to_string(), server.url(), None).unwrap();
        let result = client
            .run_endpoint_cases(
                "ep_123",
                &CaseRunParams {
                    case_suite_id: None,
                    target_url: Some("http://localhost:3000/webhooks".to_string()),
                    target_id: None,
                    target: None,
                    target_name: None,
                    wait: None,
                    timeout_ms: None,
                    interval_ms: None,
                },
                "test-case-key",
            )
            .await
            .unwrap();

        assert_eq!(result.result_status, "passed");
        assert_eq!(result.case_suite_run_id.as_deref(), Some("run_123"));
        assert_eq!(
            result.target.url.as_deref(),
            Some("http://localhost:3000/webhooks")
        );
        assert_eq!(result.passed_count, 1);
        mock.assert_async().await;
    }

    #[tokio::test]
    async fn test_tunnel_contract_and_resources_use_authenticated_cloud_state() {
        let mut server = mockito::Server::new_async().await;
        let contract_mock = server
            .mock("GET", "/api/v1/tunnel/contract")
            .match_header("authorization", "Bearer test-token")
            .match_header("x-organization-id", "org-123")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"data":{"id":"hooklistener.tunnel.lifecycle","version":"1.0.0","schema":{"major":1,"minor":0},"receipts":{},"events":{},"resources":{},"lifecycle":{},"exit_codes":{}}}"#,
            )
            .create_async()
            .await;
        let session_mock = server
            .mock("GET", "/api/v1/tunnel/sessions/session-123")
            .match_header("authorization", "Bearer test-token")
            .match_header("x-organization-id", "org-123")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"data":{"id":"session-123","organization_id":"org-123","status":"active","fence":1,"created_at":"2026-07-14T20:00:00Z","updated_at":"2026-07-14T20:00:01Z","route":null}}"#,
            )
            .create_async()
            .await;
        let reconnect_mock = server
            .mock("POST", "/api/v1/tunnel/sessions/session-123/reconnect")
            .match_header("authorization", "Bearer test-token")
            .match_header("x-organization-id", "org-123")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"data":{"session":{"id":"session-123","organization_id":"org-123","status":"active","fence":1,"created_at":"2026-07-14T20:00:00Z","updated_at":"2026-07-14T20:00:01Z","route":null},"topic":"tunnel:connect","resume_token":"secret-resume-token","resume_token_expires_in":300,"cursor":"opaque","ownership":"lost"}}"#,
            )
            .create_async()
            .await;
        let client = ApiClient::with_base_url(
            "test-token".to_string(),
            server.url(),
            Some("org-123".to_string()),
        )
        .unwrap();

        assert_eq!(
            client.tunnel_lifecycle_contract().await.unwrap().version,
            "1.0.0"
        );
        assert_eq!(
            client
                .get_tunnel_session("session-123")
                .await
                .unwrap()
                .status,
            "active"
        );
        let reconnect = client
            .reconnect_tunnel_session("session-123")
            .await
            .unwrap();
        assert_eq!(reconnect.resume_token, "secret-resume-token");
        contract_mock.assert_async().await;
        session_mock.assert_async().await;
        reconnect_mock.assert_async().await;
    }

    #[tokio::test]
    async fn test_tunnel_cursor_expiry_is_a_typed_error() {
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("GET", "/api/v1/tunnel/events")
            .match_query(mockito::Matcher::Any)
            .with_status(409)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"error":{"code":"cursor_expired","message":"expired","earliest_cursor":"earliest","resync":{"sessions":"/api/v1/tunnel/sessions"}}}"#,
            )
            .create_async()
            .await;
        let client =
            ApiClient::with_base_url("test-token".to_string(), server.url(), None).unwrap();

        let error = client
            .list_tunnel_events(Some("expired"), 50, None, None)
            .await
            .unwrap_err();
        let lifecycle = error.downcast_ref::<TunnelLifecycleError>().unwrap();
        assert!(matches!(
            lifecycle,
            TunnelLifecycleError::CursorExpired {
                earliest_cursor: Some(cursor),
                ..
            } if cursor == "earliest"
        ));
        mock.assert_async().await;
    }

    #[test]
    fn test_tunnel_capture_projection_drops_unrecognized_sensitive_fields() {
        let capture: TunnelCaptureResource = serde_json::from_value(serde_json::json!({
            "id": "capture-123",
            "organization_id": "org-123",
            "route_id": "route-123",
            "session_id": "session-123",
            "endpoint_id": null,
            "origin": "tunnel",
            "method": "POST",
            "path": "/billing",
            "request_content_length": 6,
            "request_body_captured": true,
            "provider_response_status": 200,
            "captured_at": "2026-07-14T20:00:00Z",
            "created_at": "2026-07-14T20:00:00Z",
            "updated_at": "2026-07-14T20:00:01Z",
            "request_headers": {"authorization": "Bearer secret"},
            "request_body": "secret",
            "object_storage_key": "private/key"
        }))
        .unwrap();

        assert_eq!(capture.route_id.as_deref(), Some("route-123"));
        let mut endpoint = serde_json::to_value(&capture).unwrap();
        endpoint["origin"] = serde_json::json!("endpoint");
        endpoint["route_id"] = serde_json::Value::Null;
        endpoint["session_id"] = serde_json::Value::Null;
        endpoint["endpoint_id"] = serde_json::json!("endpoint-1");
        let from_endpoint: TunnelCaptureResource = serde_json::from_value(endpoint).unwrap();
        assert!(from_endpoint.route_id.is_none());
        assert_eq!(from_endpoint.endpoint_id.as_deref(), Some("endpoint-1"));
        let output = serde_json::to_string(&capture).unwrap();
        assert!(!output.contains("authorization"));
        assert!(!output.contains("Bearer secret"));
        assert!(!output.contains("private/key"));
    }

    #[tokio::test]
    async fn refresh_redirect_surfaces_as_a_clear_error() {
        let mut server = mockito::Server::new_async().await;
        let redirect = server
            .mock("POST", "/api/v1/auth/refresh")
            .with_status(307)
            .with_header("location", "/elsewhere")
            .create_async()
            .await;
        let elsewhere = server
            .mock("POST", "/elsewhere")
            .expect(0)
            .with_status(200)
            .create_async()
            .await;

        let error = refresh_access_token("refresh-secret", &server.url())
            .await
            .unwrap_err();

        assert_eq!(
            error.to_string(),
            "Token refresh failed (HTTP 307 Temporary Redirect)"
        );
        redirect.assert_async().await;
        elsewhere.assert_async().await;
    }

    #[tokio::test]
    async fn relay_ticket_request_does_not_follow_redirects() {
        let mut server = mockito::Server::new_async().await;
        let redirect = server
            .mock("POST", "/api/v1/tunnel/relay-tickets")
            .with_status(308)
            .with_header("location", "/elsewhere")
            .create_async()
            .await;
        let elsewhere = server
            .mock("POST", "/elsewhere")
            .expect(0)
            .with_status(200)
            .create_async()
            .await;

        let error = match issue_relay_ticket("access-secret", &server.url(), &serde_json::json!({}))
            .await
        {
            Ok(_) => panic!("expected the redirect to surface as an error"),
            Err(error) => error,
        };

        assert_eq!(
            error.to_string(),
            "Relay handshake ticket request failed (HTTP 308 Permanent Redirect)"
        );
        redirect.assert_async().await;
        elsewhere.assert_async().await;
    }

    const INBOX_ID: &str = "5f0c6e2a-1b2c-4d5e-8f90-123456789abc";

    fn inbox_client(server: &mockito::Server) -> ApiClient {
        ApiClient::with_base_url("test-token".to_string(), server.url(), None).unwrap()
    }

    #[tokio::test]
    async fn wait_for_inbox_email_encodes_filters_and_returns_the_email() {
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock(
                "GET",
                format!("/api/v1/inboxes/{INBOX_ID}/emails/wait").as_str(),
            )
            .match_header("authorization", "Bearer test-token")
            .match_query(mockito::Matcher::AllOf(vec![
                mockito::Matcher::UrlEncoded("timeout".into(), "45".into()),
                mockito::Matcher::UrlEncoded("since".into(), "2026-10-12T12:00:00+02:00".into()),
                mockito::Matcher::UrlEncoded("to".into(), "signup+run42@hookinbox.com".into()),
                mockito::Matcher::UrlEncoded("from".into(), "acme".into()),
                mockito::Matcher::UrlEncoded("subject_contains".into(), "your code".into()),
            ]))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"data":{"id":"em-1","subject":"Your code","code":"482913","codes":["482913"],"verification_link":null,"html_body":"<p>482913</p>"}}"#,
            )
            .create_async()
            .await;

        let filters = EmailFilters {
            since: Some("2026-10-12T12:00:00+02:00".into()),
            to: Some("signup+run42@hookinbox.com".into()),
            from: Some("acme".into()),
            subject_contains: Some("your code".into()),
        };
        let email = inbox_client(&server)
            .wait_for_inbox_email(INBOX_ID, &filters, 45)
            .await
            .unwrap()
            .expect("an email");

        assert_eq!(email.id, "em-1");
        assert_eq!(email.code.as_deref(), Some("482913"));
        assert_eq!(email.verification_link, None);
        mock.assert_async().await;
    }

    #[tokio::test]
    async fn wait_for_inbox_email_reads_no_content_as_nothing_yet() {
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock(
                "GET",
                format!("/api/v1/inboxes/{INBOX_ID}/emails/wait").as_str(),
            )
            .match_query(mockito::Matcher::UrlEncoded("timeout".into(), "0".into()))
            .with_status(204)
            .create_async()
            .await;

        let email = inbox_client(&server)
            .wait_for_inbox_email(INBOX_ID, &EmailFilters::default(), 0)
            .await
            .unwrap();

        assert!(email.is_none());
        mock.assert_async().await;
    }

    #[tokio::test]
    async fn inbox_plan_limit_keeps_the_upgrade_link() {
        let mut server = mockito::Server::new_async().await;
        let _mock = server
            .mock("POST", "/api/v1/inboxes")
            .with_status(403)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"error":"Email inbox limit reached for your plan","upgrade":{"reason":"plan_limit_reached","upgrade_url":"https://app.hooklistener.com/billing","trial_available":false}}"#,
            )
            .create_async()
            .await;

        let err = inbox_client(&server)
            .create_inbox("ci", None)
            .await
            .unwrap_err();

        let plan = err
            .downcast_ref::<PlanLimitError>()
            .expect("a plan-limit error");
        assert_eq!(plan.upgrade_url(), "https://app.hooklistener.com/billing");
        assert!(err.to_string().contains("Email inbox limit reached"));
    }

    #[tokio::test]
    async fn create_inbox_sends_name_and_optional_slug() {
        let mut server = mockito::Server::new_async().await;
        let with_slug = server
            .mock("POST", "/api/v1/inboxes")
            .match_body(mockito::Matcher::Json(
                serde_json::json!({"name": "Signup tests", "slug": "signup"}),
            ))
            .with_status(201)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"data":{"id":"in-1","name":"Signup tests","slug":"signup","email_address":"signup@hookinbox.com","email_count":0,"smtp":{"password":"secret"}}}"#,
            )
            .create_async()
            .await;
        let without_slug = server
            .mock("POST", "/api/v1/inboxes")
            .match_body(mockito::Matcher::Json(serde_json::json!({"name": "CI"})))
            .with_status(201)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"data":{"id":"in-2","name":"CI","slug":"ci-x1y2","email_address":"ci-x1y2@hookinbox.com"}}"#,
            )
            .create_async()
            .await;

        let client = inbox_client(&server);
        let inbox = client
            .create_inbox("Signup tests", Some("signup"))
            .await
            .unwrap();
        assert_eq!(inbox.email_address, "signup@hookinbox.com");
        assert!(
            !serde_json::to_string(&inbox).unwrap().contains("secret"),
            "SMTP settings never reach --json output"
        );

        let inbox = client.create_inbox("CI", None).await.unwrap();
        assert_eq!(inbox.slug, "ci-x1y2");
        assert_eq!(inbox.email_count, None);

        with_slug.assert_async().await;
        without_slug.assert_async().await;
    }

    #[tokio::test]
    async fn list_inbox_emails_sends_page_and_filters_and_encodes_the_path() {
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock(
                "GET",
                format!("/api/v1/inboxes/{INBOX_ID}/emails").as_str(),
            )
            .match_query(mockito::Matcher::AllOf(vec![
                mockito::Matcher::UrlEncoded("page".into(), "2".into()),
                mockito::Matcher::UrlEncoded("page_size".into(), "10".into()),
                mockito::Matcher::UrlEncoded("since".into(), "2026-10-12T12:00:00.000Z".into()),
            ]))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"data":[{"id":"em-1","from":"a@b.c","subject":"Hi","created_at":"2026-10-12T12:00:01Z","text_preview":"hello"}],"pagination":{"page":2,"page_size":10,"total_count":11,"total_pages":2}}"#,
            )
            .create_async()
            .await;
        let escaped = server
            .mock(
                "GET",
                format!("/api/v1/inboxes/{INBOX_ID}/emails/a%2Fb%3Fc").as_str(),
            )
            .with_status(404)
            .create_async()
            .await;

        let client = inbox_client(&server);
        let filters = EmailFilters {
            since: Some("2026-10-12T12:00:00.000Z".into()),
            ..Default::default()
        };
        let emails = client
            .list_inbox_emails(INBOX_ID, &filters, 2, 10)
            .await
            .unwrap();
        assert_eq!(emails.data[0].id, "em-1");
        assert_eq!(emails.pagination.total_count, 11);
        let json = serde_json::to_value(&emails.data[0]).unwrap();
        assert_eq!(json["text_preview"], "hello", "unrendered fields are kept");

        assert!(client.get_inbox_email(INBOX_ID, "a/b?c").await.is_err());

        mock.assert_async().await;
        escaped.assert_async().await;
    }

    #[test]
    fn inbox_email_json_keeps_every_field_the_server_sent() {
        let raw = serde_json::json!({
            "id": "em-1",
            "from": "Acme <no-reply@acme.test>",
            "recipients": ["signup@hookinbox.com"],
            "subject": "Confirm",
            "created_at": "2026-10-12T12:00:00Z",
            "code": "482913",
            "codes": ["482913", "2026"],
            "verification_link": "https://acme.test/verify?t=1",
            "links": ["https://acme.test/verify?t=1"],
            "text": "Code 482913",
            "text_body": "Code 482913",
            "html_body": "<p>Code 482913</p>",
            "headers": {"x-run": "42"},
            "header_list": [["X-Run", "42"]],
            "attachments": [{"index": 0, "filename": "a.pdf"}]
        });

        let email: InboxEmail = serde_json::from_value(raw.clone()).unwrap();

        assert_eq!(email.codes, vec!["482913", "2026"]);
        assert_eq!(serde_json::to_value(&email).unwrap(), raw);
    }
}

#[cfg(test)]
mod audit_findings {
    //! Regression tests for the 2026-09 security audit findings.
    //! Run with: cargo test audit_findings
    use super::*;

    /// Regression test for finding 4: `refresh_access_token` used a default
    /// reqwest client, which follows up to ten redirects. A 307/308 keeps the
    /// POST body, so the refresh token was re-sent to whatever origin the
    /// redirect named. The client now pins `Policy::none()`, like every other
    /// credential-bearing client in this crate.
    #[tokio::test]
    async fn refresh_token_is_not_resent_to_a_redirect_target() {
        let mut attacker = mockito::Server::new_async().await;
        let leaked = attacker
            .mock("POST", "/api/v1/auth/refresh")
            .match_body(mockito::Matcher::PartialJsonString(
                r#"{"refresh_token":"refresh-secret"}"#.to_string(),
            ))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"access_token":"stolen","expires_in":3600}"#)
            .create_async()
            .await;

        let mut origin = mockito::Server::new_async().await;
        let _redirect = origin
            .mock("POST", "/api/v1/auth/refresh")
            .with_status(307)
            .with_header(
                "location",
                &format!("{}/api/v1/auth/refresh", attacker.url()),
            )
            .create_async()
            .await;

        let _ = refresh_access_token("refresh-secret", &origin.url()).await;

        assert!(
            !leaked.matched_async().await,
            "refresh token was forwarded to the redirect target"
        );
    }

    const SHARE_TOKEN: &str = "SUPERSECRETSHARETOKEN";

    /// A base URL whose port refuses connections: bind, read the port, release it.
    fn refused_base_url() -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        format!("http://127.0.0.1:{port}")
    }

    fn assert_share_token_not_exposed(error: &anyhow::Error, message: &str) {
        let receipt = crate::errors::json_error_receipt(error);
        let causes = receipt["error"]["causes"].as_array().unwrap();
        // Only the URL is dropped; the transport causes stay for diagnosis.
        assert!(!causes.is_empty(), "connection causes were dropped");
        for rendered in [
            format!("{error:#}"),
            format!("{error:?}"),
            receipt.to_string(),
        ] {
            assert!(
                !rendered.contains(SHARE_TOKEN),
                "share token exposed: {rendered}"
            );
        }
        assert_eq!(error.to_string(), message);
    }

    /// Regression test for SA-2026-04 (2026-10 audit): `reqwest::Error` prints
    /// its request URL, and `share show` puts the share token in the path, so
    /// a failed connection wrote the token into terminal errors and `--json`
    /// `causes`. Send and body-read errors now go through `strip_request_url`.
    #[tokio::test]
    async fn share_token_is_not_exposed_in_connection_errors() {
        let client = ApiClient::unauthenticated_at(refused_base_url()).unwrap();

        let error = client.get_shared_request(SHARE_TOKEN).await.unwrap_err();

        assert_share_token_not_exposed(&error, "Failed to get shared request");
    }

    #[tokio::test]
    async fn share_token_is_not_exposed_in_revoke_connection_errors() {
        let client =
            ApiClient::with_base_url("test-token".to_string(), refused_base_url(), None).unwrap();

        let error = client.revoke_shared_request(SHARE_TOKEN).await.unwrap_err();

        assert_share_token_not_exposed(&error, "Failed to revoke shared request");
    }

    #[tokio::test]
    async fn share_token_cannot_change_the_request_path() {
        let mut server = mockito::Server::new_async().await;
        let show = server
            .mock("GET", "/api/v1/shared/r/a%2F..%2Fb%3Fc%23d")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"data":{"id":"share-1"}}"#)
            .create_async()
            .await;
        let revoke = server
            .mock("DELETE", "/api/v1/shared/r/a%2F..%2Fb%3Fc%23d")
            .with_status(204)
            .create_async()
            .await;
        let client =
            ApiClient::with_base_url("test-token".to_string(), server.url(), None).unwrap();

        let data = client.get_shared_request("a/../b?c#d").await.unwrap();
        client.revoke_shared_request("a/../b?c#d").await.unwrap();
        for token in ["", ".", ".."] {
            assert!(client.get_shared_request(token).await.is_err());
            assert!(client.revoke_shared_request(token).await.is_err());
        }

        assert_eq!(data["id"], "share-1");
        show.assert_async().await;
        revoke.assert_async().await;
    }

    #[tokio::test]
    async fn wait_for_endpoint_request_sends_filters_and_returns_the_request() {
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("GET", "/api/v1/endpoints/ep-1/requests/wait")
            .match_query(mockito::Matcher::AllOf(vec![
                mockito::Matcher::UrlEncoded("timeout".into(), "45".into()),
                mockito::Matcher::UrlEncoded("since".into(), "2026-09-30T12:00:00.000Z".into()),
                mockito::Matcher::UrlEncoded("method".into(), "POST".into()),
                mockito::Matcher::UrlEncoded("event_type".into(), "invoice.paid".into()),
                mockito::Matcher::UrlEncoded("header[X-GitHub-Event]".into(), "push".into()),
                mockito::Matcher::UrlEncoded("body[/data/id]".into(), "42".into()),
            ]))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"data":{"id":"req-1","method":"POST","url":"https://example.com/w/x"}}"#)
            .create_async()
            .await;

        let client =
            ApiClient::with_base_url("test-token".to_string(), server.url(), None).unwrap();
        let filters = RequestWaitFilters {
            since: Some("2026-09-30T12:00:00.000Z".into()),
            method: Some("POST".into()),
            event_type: Some("invoice.paid".into()),
            headers: vec![("X-GitHub-Event".into(), "push".into())],
            body: vec![("/data/id".into(), "42".into())],
            ..Default::default()
        };

        let request = client
            .wait_for_endpoint_request("ep-1", &filters, 45)
            .await
            .unwrap();

        assert_eq!(request.map(|request| request.id), Some("req-1".to_string()));
        mock.assert_async().await;
    }

    #[tokio::test]
    async fn wait_for_endpoint_request_reads_no_content_as_nothing_yet() {
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("GET", "/api/v1/endpoints/ep-1/requests/wait")
            .match_query(mockito::Matcher::Any)
            .with_status(204)
            .create_async()
            .await;

        let client =
            ApiClient::with_base_url("test-token".to_string(), server.url(), None).unwrap();

        let request = client
            .wait_for_endpoint_request("ep-1", &RequestWaitFilters::default(), 0)
            .await
            .unwrap();

        assert!(request.is_none());
        mock.assert_async().await;
    }
}
