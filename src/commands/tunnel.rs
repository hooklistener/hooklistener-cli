//! `tunnel` commands: activation and the tunnel session lifecycle.

use anyhow::{Result, anyhow};
use clap::{Args, Subcommand};
use std::time::Duration;
use tokio::{
    sync::{mpsc, watch},
    task::JoinHandle,
    time::sleep,
};

use crate::api::ApiClient;
use crate::app::{App, AppState};
use crate::cli::{MILLIS_PER_SECOND, parse_duration, resolve_millis_flag};
use crate::commands::{WorkerCompletion, supervise_json_worker};
use crate::credentials::{ensure_valid_token, refreshed_access_token_rx, require_organization};
use crate::output::Stylize;
use crate::receipts::{
    TUNNEL_EVENT_SCHEMA, TUNNEL_RECEIPT_SCHEMA, command_event_receipt, emitted_at,
    local_tunnel_target_url, reconnect_failure_reason, tunnel_event_receipt,
    tunnel_session_resource_uri, tunnel_started_receipt,
};
use crate::render::{
    OutputStatus, TerminalTextLayout, new_table, print_context, print_empty_state, print_field,
    print_json, print_json_line, print_status, sanitize_terminal, sanitize_terminal_display,
};
use crate::tui::{
    run_app, run_tunnel_forwarder_connection, setup_terminal, spawn_tunnel_forwarder_manager,
};
use crate::tunnel::TunnelEvent;
use crate::{api, config, errors, output, target_policy, tunnel};

fn parse_tunnel_port(value: &str) -> std::result::Result<u16, String> {
    if let Ok(port @ 1..) = value.parse::<u16>() {
        return Ok(port);
    }
    if value.len() <= 16 && value.chars().all(|c| c.is_ascii_alphabetic()) {
        let closest = [
            "start", "prepare", "list", "status", "capture", "attempt", "stop", "detach", "events",
        ]
        .into_iter()
        .map(|name| (strsim::damerau_levenshtein(value, name), name))
        .min();
        if let Some((0..=2, suggestion)) = closest {
            return Err(format!(
                "Unknown tunnel command '{value}'. Did you mean '{suggestion}'?"
            ));
        }
    }
    Err("Expected a port between 1 and 65535. See 'hooklistener tunnel --help'.".into())
}

#[derive(Args, Clone, Default)]
pub struct LocalTargetArgs {
    /// Local port to forward requests to [default: 3000]
    #[arg(short, long, value_parser = clap::value_parser!(u16).range(1..))]
    pub port: Option<u16>,

    /// Shorthand for --port
    #[arg(value_name = "PORT", conflicts_with = "port", value_parser = parse_tunnel_port)]
    positional_port: Option<u16>,

    /// Local HTTP(S) URL with an optional base path, instead of host and port
    #[arg(long = "target", value_name = "URL", conflicts_with_all = ["host", "port", "positional_port"])]
    target_url: Option<String>,

    /// Test a TCP connection to the pinned local target before proceeding
    #[arg(long)]
    check: bool,

    /// Local host to forward to [default: localhost]
    #[arg(long)]
    host: Option<String>,

    /// Allow a host that resolves outside loopback
    #[arg(long)]
    allow_non_loopback: bool,

    /// Keep exact inputs up to 64 KiB for replay. Active sessions require a TUI without --json
    #[arg(long)]
    capture_replay: bool,
}

#[derive(Args, Clone, Default)]
pub struct TunnelTargetArgs {
    #[command(flatten)]
    pub local: LocalTargetArgs,

    /// Organization ID (overrides the configured default)
    #[arg(short = 'o', long, value_name = "ORG_ID")]
    org: Option<String>,

    /// Static tunnel slug to attach (from `static-tunnel create`)
    #[arg(short, long)]
    slug: Option<String>,

    /// Request a temporary URL even when an assigned URL is available
    #[arg(long, conflicts_with = "slug")]
    ephemeral: bool,

    /// Do not replay requests buffered while the tunnel was offline
    #[arg(long)]
    no_replay_buffered: bool,
}

impl LocalTargetArgs {
    fn has_host_or_port(&self) -> bool {
        self.host.is_some() || self.port.is_some() || self.positional_port.is_some()
    }

    fn merge(self, action: Self) -> Result<Self> {
        if (self.target_url.is_some() && action.has_host_or_port())
            || (action.target_url.is_some() && self.has_host_or_port())
        {
            return Err(errors::UsageError(
                "Use either --target URL or a host and port across the entire command.".into(),
            )
            .into());
        }
        Ok(Self {
            target_url: action.target_url.or(self.target_url),
            check: self.check || action.check,
            port: action
                .port
                .or(action.positional_port)
                .or(self.port)
                .or(self.positional_port),
            positional_port: None,
            host: action.host.or(self.host),
            allow_non_loopback: self.allow_non_loopback || action.allow_non_loopback,
            capture_replay: self.capture_replay || action.capture_replay,
        })
    }
}

impl TunnelTargetArgs {
    fn lifecycle_org(self, leaf: Option<String>) -> Result<Option<String>> {
        if self.local.has_host_or_port()
            || self.local.target_url.is_some()
            || self.local.check
            || self.local.allow_non_loopback
            || self.local.capture_replay
            || self.slug.is_some()
            || self.ephemeral
            || self.no_replay_buffered
        {
            return Err(errors::UsageError("Target, port, slug, check and replay options only apply to tunnel activation, start or prepare.".into()).into());
        }
        Ok(leaf.or(self.org))
    }

    pub fn merge(self, action: Self) -> Result<Self> {
        let ephemeral = self.ephemeral || action.ephemeral;
        if ephemeral && (self.slug.is_some() || action.slug.is_some()) {
            return Err(errors::UsageError(
                "Use either --slug or --ephemeral across the entire command.".into(),
            )
            .into());
        }
        Ok(Self {
            ephemeral,
            local: self.local.merge(action.local)?,
            org: action.org.or(self.org),
            slug: action.slug.or(self.slug),
            no_replay_buffered: self.no_replay_buffered || action.no_replay_buffered,
        })
    }

    pub fn resolve(self) -> TunnelTarget {
        let local = self.local;
        TunnelTarget {
            target_url: local.target_url,
            check: local.check,
            port: local.port.or(local.positional_port).unwrap_or(3000),
            host: local.host.unwrap_or_else(|| "localhost".to_string()),
            org: self.org,
            slug: self.slug,
            ephemeral: self.ephemeral,
            allow_non_loopback: local.allow_non_loopback,
            capture_replay: local.capture_replay,
            no_replay_buffered: self.no_replay_buffered,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct TunnelTarget {
    pub target_url: Option<String>,
    pub check: bool,
    pub port: u16,
    pub host: String,
    pub org: Option<String>,
    pub slug: Option<String>,
    pub ephemeral: bool,
    pub allow_non_loopback: bool,
    pub capture_replay: bool,
    pub no_replay_buffered: bool,
}

#[derive(Subcommand)]
pub enum TunnelAction {
    /// Validate authentication, schema compatibility, and the activation plan without connecting
    Prepare(TunnelTargetArgs),
    /// Activate a relay (the default). --json streams JSON Lines
    #[command(alias = "activate")]
    Start(TunnelTargetArgs),
    /// List tunnel sessions
    List {
        /// Maximum number of sessions to return
        #[arg(long, value_name = "N", default_value = "50", value_parser = clap::value_parser!(u16).range(1..=100))]
        limit: u16,
        /// Only sessions in this status, such as active or stopped
        #[arg(long, value_name = "STATUS")]
        status: Option<String>,
        /// Organization ID (overrides the configured default)
        #[arg(short = 'o', long, value_name = "ORG_ID")]
        org: Option<String>,
    },
    /// Show a tunnel session
    Status {
        /// Tunnel session ID (from `tunnel list`)
        #[arg(value_name = "SESSION_ID")]
        session_id: String,
        /// Organization ID (overrides the configured default)
        #[arg(short = 'o', long, value_name = "ORG_ID")]
        org: Option<String>,
    },
    /// List lifecycle events. --json emits one line per event plus a cursor receipt
    Events {
        /// Resume after this cursor from an earlier events receipt
        #[arg(long, value_name = "CURSOR")]
        cursor: Option<String>,
        /// Maximum number of events per page
        #[arg(long, value_name = "N", default_value = "50", value_parser = clap::value_parser!(u16).range(1..=100))]
        limit: u16,
        /// Only events for this capture
        #[arg(long, value_name = "CAPTURE_ID")]
        capture_id: Option<String>,
        /// Only events for this delivery attempt
        #[arg(long, value_name = "ATTEMPT_ID")]
        attempt_id: Option<String>,
        /// Keep polling for new events until interrupted
        #[arg(long)]
        follow: bool,
        /// Poll interval for --follow, such as 500ms, 1s, or 5s
        #[arg(long, value_name = "DURATION", default_value = "1s", value_parser = parse_duration)]
        interval: Duration,
        #[arg(long, hide = true, value_name = "MS", conflicts_with = "interval")]
        interval_ms: Option<u64>,
        /// Organization ID (overrides the configured default)
        #[arg(short = 'o', long, value_name = "ORG_ID")]
        org: Option<String>,
    },
    /// Show a redacted capture
    Capture {
        /// Capture ID (from `tunnel events`)
        #[arg(value_name = "CAPTURE_ID")]
        capture_id: String,
        /// Organization ID (overrides the configured default)
        #[arg(short = 'o', long, value_name = "ORG_ID")]
        org: Option<String>,
    },
    /// Show a delivery attempt
    Attempt {
        /// Delivery attempt ID (from `tunnel events`)
        #[arg(value_name = "ATTEMPT_ID")]
        attempt_id: String,
        /// Organization ID (overrides the configured default)
        #[arg(short = 'o', long, value_name = "ORG_ID")]
        org: Option<String>,
    },
    /// Stop a tunnel session, even if its CLI process is gone
    Stop {
        /// Tunnel session ID (from `tunnel list`)
        #[arg(value_name = "SESSION_ID")]
        session_id: String,
        /// Reason recorded in the session's lifecycle events
        #[arg(long, value_name = "TEXT")]
        reason: Option<String>,
        /// Organization ID (overrides the configured default)
        #[arg(short = 'o', long, value_name = "ORG_ID")]
        org: Option<String>,
    },
    /// Detach the current owner and keep the route for recovery
    Detach {
        /// Tunnel session ID (from `tunnel list`)
        #[arg(value_name = "SESSION_ID")]
        session_id: String,
        /// Reason recorded in the session's lifecycle events
        #[arg(long, value_name = "TEXT")]
        reason: Option<String>,
        /// Organization ID (overrides the configured default)
        #[arg(short = 'o', long, value_name = "ORG_ID")]
        org: Option<String>,
    },
}

pub async fn stream_tunnel_json_events(
    local_target_url: &str,
    mut event_rx: mpsc::Receiver<TunnelEvent>,
    host: &str,
    port: u16,
    organization_id: Option<&str>,
    requested_slug: Option<&str>,
) -> Result<()> {
    // A receipt can win select! while Ctrl+C is pending. Keep the same
    // listener registered across events so the interrupt is still observed.
    let interrupt = tokio::signal::ctrl_c();
    tokio::pin!(interrupt);
    let mut sequence = 1_u64;
    loop {
        tokio::select! {
            maybe_event = event_rx.recv() => {
                let Some(event) = maybe_event else {
                    return Ok(());
                };
                let failure_reason = reconnect_failure_reason(&event);

                let mut receipt = tunnel_event_receipt(
                    local_target_url,
                    &event,
                    host,
                    port,
                    organization_id,
                    requested_slug,
                );
                receipt["sequence"] = serde_json::json!(sequence);
                sequence = sequence.saturating_add(1);
                print_json_line(&receipt)?;

                if let Some(reason) = failure_reason {
                    return Err(anyhow!("Connection lost: {reason}"));
                }
            }
            signal = &mut interrupt => {
                signal?;
                let mut receipt = command_event_receipt(
                    TUNNEL_EVENT_SCHEMA,
                    "tunnel",
                    "start_local_tunnel",
                    "stopped",
                    "stopped",
                );
                receipt["sequence"] = serde_json::json!(sequence);
                receipt["resource_uri"] =
                    serde_json::json!(tunnel_session_resource_uri(host, port));
                receipt["local_target_url"] =
                    serde_json::json!(local_target_url);
                print_json_line(&receipt)?;
                return Ok(());
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn run_tunnel_json(
    access_token_rx: watch::Receiver<String>,
    host: String,
    port: u16,
    organization_id: Option<String>,
    route: tunnel::UrlChoice,
    target: target_policy::TargetPolicy,
    replay_buffered: bool,
    anonymous_route: Option<(String, String, Option<api::RelayTicket>)>,
) -> Result<()> {
    let local_target_url = target.display_url();
    print_json_line(&tunnel_started_receipt(
        &local_target_url,
        &host,
        port,
        organization_id.as_deref(),
        route.slug(),
    ))?;

    let (event_tx, event_rx) = mpsc::channel(tunnel::PRESENTATION_QUEUE_CAPACITY);
    let worker = tokio::spawn(run_tunnel_forwarder_connection(
        false,
        access_token_rx,
        host.clone(),
        port,
        organization_id.clone(),
        route.clone(),
        target,
        event_tx,
        replay_buffered,
        anonymous_route,
    ));

    match supervise_json_worker(
        worker,
        stream_tunnel_json_events(
            &local_target_url,
            event_rx,
            &host,
            port,
            organization_id.as_deref(),
            route.slug(),
        ),
        std::future::pending(),
    )
    .await?
    {
        WorkerCompletion::Stream(result) => result,
        WorkerCompletion::Shutdown => unreachable!("shutdown is handled by the event stream"),
    }
}

pub const SUPPORTED_TUNNEL_SCHEMA_MAJOR: u64 = 1;

pub struct TunnelLifecycleContext {
    config: config::Config,
    access_token: String,
    organization_id: String,
    client: ApiClient,
    contract: api::TunnelLifecycleContract,
}

pub struct TunnelEventOptions {
    cursor: Option<String>,
    limit: u16,
    capture_id: Option<String>,
    attempt_id: Option<String>,
    follow: bool,
    interval_ms: u64,
}

pub async fn tunnel_lifecycle_context(org: Option<String>) -> Result<TunnelLifecycleContext> {
    load_tunnel_context(org, None).await
}

async fn load_tunnel_context(
    org: Option<String>,
    guest_target: Option<&TunnelTarget>,
) -> Result<TunnelLifecycleContext> {
    let mut config = config::Config::load()?;
    let organization_id = require_organization(org, &config).map_err(|err| {
        if let Some(target) = guest_target
            && config.access_token.is_none() && crate::credentials::env_access_token().is_none()
        {
            let args = if target.target_url.is_none() && target.host == "localhost" {
                format!("--port {}", target.port)
            } else {
                "--help".into()
            };
            anyhow!("No access token found. Run hooklistener login, then org list and org use <id>. For a temporary URL try hooklistener anon tunnel {args}.")
        } else {
            err
        }
    })?;
    let access_token = ensure_valid_token(&mut config).await?;
    let client = ApiClient::with_organization(access_token.clone(), Some(organization_id.clone()))?;
    let contract = client.tunnel_lifecycle_contract().await?;
    validate_tunnel_schema(&contract)?;

    Ok(TunnelLifecycleContext {
        config,
        access_token,
        organization_id,
        client,
        contract,
    })
}

pub fn validate_tunnel_schema(contract: &api::TunnelLifecycleContract) -> Result<()> {
    if contract.schema.major == SUPPORTED_TUNNEL_SCHEMA_MAJOR {
        return Ok(());
    }

    Err(errors::TunnelLifecycleError::IncompatibleSchema {
        supported: SUPPORTED_TUNNEL_SCHEMA_MAJOR,
        actual: contract.schema.major,
    }
    .into())
}

pub fn tunnel_lifecycle_receipt(
    operation: &str,
    status: &str,
    organization_id: &str,
    resource_uri: Option<&str>,
    data: serde_json::Value,
) -> serde_json::Value {
    serde_json::json!({
        "$schema": TUNNEL_RECEIPT_SCHEMA,
        "schema_version": 1,
        "type": "receipt",
        "event_id": uuid::Uuid::new_v4(),
        "sequence": 0,
        "command": "tunnel",
        "operation": operation,
        "status": status,
        "emitted_at": emitted_at(),
        "organization_id": organization_id,
        "resource_uri": resource_uri,
        "data": data,
    })
}

pub fn tunnel_lifecycle_event_envelope(event: &api::TunnelLifecycleEvent) -> serde_json::Value {
    serde_json::json!({
        "$schema": TUNNEL_EVENT_SCHEMA,
        "schema_version": 1,
        "type": "event",
        "event": event.event_type,
        "event_id": event.id,
        "position": event.position,
        "sequence": event.sequence,
        "cursor": event.cursor,
        "emitted_at": event.created_at,
        "organization_id": event.organization_id,
        "capture_id": event.capture_id,
        "attempt_id": event.delivery_id,
        "fence": event.fence,
        "metadata": safe_tunnel_event_metadata(&event.metadata),
        "resources": {
            "capture": format!("hooklistener://tunnel/captures/{}", event.capture_id),
            "attempt": event.delivery_id.as_ref().map(|id| format!("hooklistener://tunnel/attempts/{id}")),
            "event": format!("hooklistener://tunnel/events/{}", event.id),
        }
    })
}

pub fn safe_tunnel_event_metadata(metadata: &serde_json::Value) -> serde_json::Value {
    let Some(metadata) = metadata.as_object() else {
        return serde_json::json!({});
    };
    let mut safe = serde_json::Map::new();

    for key in [
        "source",
        "source_delivery_id",
        "session_id",
        "route_id",
        "delivery_id",
        "error_code",
    ] {
        if let Some(value) = metadata.get(key).filter(|value| value.is_string()) {
            safe.insert(key.to_string(), value.clone());
        }
    }
    for key in ["status_code", "duration_ms"] {
        if let Some(value) = metadata.get(key).filter(|value| value.is_number()) {
            safe.insert(key.to_string(), value.clone());
        }
    }

    serde_json::Value::Object(safe)
}

pub async fn run_tunnel_lifecycle_command(
    action: Option<TunnelAction>,
    default_target: TunnelTargetArgs,
    json: bool,
    update_handle: &mut Option<JoinHandle<Option<String>>>,
) -> Result<()> {
    match action {
        None => run_tunnel_activation(default_target.resolve(), json, update_handle).await,
        Some(TunnelAction::Start(target)) => {
            run_tunnel_activation(default_target.merge(target)?.resolve(), json, update_handle)
                .await
        }
        Some(TunnelAction::Prepare(target)) => {
            let target = default_target.merge(target)?.resolve();
            let target_policy = target.policy().await?;
            let local_target_url = target_policy.display_url();
            let replay_buffered = target.slug.is_some() && !target.no_replay_buffered;
            let context = load_tunnel_context(target.org.clone(), Some(&target)).await?;
            let receipt = tunnel_lifecycle_receipt(
                "prepare",
                "prepared",
                &context.organization_id,
                None,
                serde_json::json!({
                    "contract": {
                        "id": context.contract.id,
                        "version": context.contract.version,
                        "schema": context.contract.schema,
                    },
                    "activation": {
                        "local_target_url": local_target_url,
                        "tcp_checked": target.check,
                        "capture_replay": target.capture_replay,
                        "requested_slug": target.slug,
                        "url_preference": target.route().preference(),
                        "target": target_policy.plan(),
                        "replay_buffered": replay_buffered,
                    }
                }),
            );
            if json {
                print_json_line(&receipt)
            } else {
                print_status(OutputStatus::Ok, "TUNNEL PREPARED");
                outln!();
                print_field("TARGET", sanitize_terminal_display(&local_target_url));
                print_field(
                    "LOCAL TCP",
                    if target.check {
                        "Connected"
                    } else {
                        "Unchecked (add --check)"
                    },
                );
                print_field(
                    "OFFLINE QUEUE",
                    if target.slug.is_none() {
                        "None. Requests are rejected while offline"
                    } else if replay_buffered {
                        "Replay queued requests on connect"
                    } else {
                        "Leave queued"
                    },
                );
                print_field(
                    "ORGANIZATION",
                    sanitize_terminal_display(&context.organization_id),
                );
                print_field(
                    "CONTRACT",
                    sanitize_terminal_display(&context.contract.version),
                );
                match target.route() {
                    tunnel::UrlChoice::Slug(slug) => {
                        print_field("SLUG", sanitize_terminal_display(&slug))
                    }
                    tunnel::UrlChoice::Ephemeral => print_field("PUBLIC URL", "Temporary"),
                    tunnel::UrlChoice::Automatic => {
                        print_field("PUBLIC URL", "Assigned when available, otherwise temporary")
                    }
                }
                Ok(())
            }
        }
        Some(TunnelAction::List { limit, status, org }) => {
            let context = tunnel_lifecycle_context(default_target.lifecycle_org(org)?).await?;
            let sessions = context
                .client
                .list_tunnel_sessions(limit, status.as_deref())
                .await?;
            let receipt = tunnel_lifecycle_receipt(
                "list",
                "succeeded",
                &context.organization_id,
                Some("hooklistener://tunnel/sessions"),
                serde_json::to_value(&sessions)?,
            );
            if json {
                print_json_line(&receipt)
            } else {
                print_tunnel_sessions(&sessions.data, &context.organization_id);
                Ok(())
            }
        }
        Some(TunnelAction::Status { session_id, org }) => {
            let context = tunnel_lifecycle_context(default_target.lifecycle_org(org)?).await?;
            let session = context.client.get_tunnel_session(&session_id).await?;
            print_tunnel_lifecycle_resource(
                json,
                "status",
                "hooklistener://tunnel/sessions",
                &session.id,
                &context.organization_id,
                &session,
            )
        }
        Some(TunnelAction::Capture { capture_id, org }) => {
            let context = tunnel_lifecycle_context(default_target.lifecycle_org(org)?).await?;
            let capture = context.client.get_tunnel_capture(&capture_id).await?;
            print_tunnel_lifecycle_resource(
                json,
                "capture",
                "hooklistener://tunnel/captures",
                &capture.id,
                &context.organization_id,
                &capture,
            )
        }
        Some(TunnelAction::Attempt { attempt_id, org }) => {
            let context = tunnel_lifecycle_context(default_target.lifecycle_org(org)?).await?;
            let attempt = context.client.get_tunnel_attempt(&attempt_id).await?;
            if !json {
                print_tunnel_attempt(&attempt);
                return Ok(());
            }
            print_tunnel_lifecycle_resource(
                json,
                "attempt",
                "hooklistener://tunnel/attempts",
                &attempt.id,
                &context.organization_id,
                &attempt,
            )
        }
        Some(TunnelAction::Stop {
            session_id,
            reason,
            org,
        }) => {
            let context = tunnel_lifecycle_context(default_target.lifecycle_org(org)?).await?;
            let session = context
                .client
                .stop_tunnel_session(&session_id, reason.as_deref())
                .await?;
            print_tunnel_lifecycle_resource(
                json,
                "stop",
                "hooklistener://tunnel/sessions",
                &session.id,
                &context.organization_id,
                &session,
            )
        }
        Some(TunnelAction::Detach {
            session_id,
            reason,
            org,
        }) => {
            let context = tunnel_lifecycle_context(default_target.lifecycle_org(org)?).await?;
            let session = context
                .client
                .detach_tunnel_session(&session_id, reason.as_deref())
                .await?;
            print_tunnel_lifecycle_resource(
                json,
                "detach",
                "hooklistener://tunnel/sessions",
                &session.id,
                &context.organization_id,
                &session,
            )
        }
        Some(TunnelAction::Events {
            cursor,
            limit,
            capture_id,
            attempt_id,
            follow,
            interval,
            interval_ms,
            org,
        }) => {
            let interval_ms =
                resolve_millis_flag(Some(interval), interval_ms, "interval-ms", "interval")
                    .unwrap_or(MILLIS_PER_SECOND);
            let context = tunnel_lifecycle_context(default_target.lifecycle_org(org)?).await?;
            run_tunnel_lifecycle_events(
                &context,
                TunnelEventOptions {
                    cursor,
                    limit,
                    capture_id,
                    attempt_id,
                    follow,
                    interval_ms,
                },
                json,
            )
            .await
        }
    }
}

pub async fn run_tunnel_activation(
    target: TunnelTarget,
    json: bool,
    update_handle: &mut Option<JoinHandle<Option<String>>>,
) -> Result<()> {
    if json && target.capture_replay {
        return Err(errors::UnsupportedOutput(
            "Manual replay requires the interactive terminal. Drop --json or --capture-replay."
                .into(),
        )
        .into());
    }
    let target_policy = target.policy().await?;
    let plan = target_policy.plan();
    let replay_buffered = target.slug.is_some() && !target.no_replay_buffered;
    let context = load_tunnel_context(target.org.clone(), Some(&target)).await?;
    let access_token_rx = refreshed_access_token_rx(context.access_token, context.config);
    let selected_org = Some(context.organization_id);

    if json {
        run_tunnel_json(
            access_token_rx,
            plan.host,
            plan.port,
            selected_org,
            target.route(),
            target_policy,
            replay_buffered,
            None,
        )
        .await
    } else {
        let mut app = App::new()?;
        let mut session = setup_terminal()?;
        app.monochrome = !output::styles_enabled();
        app.state = AppState::Tunneling;
        app.tunnel_target_url = target_policy.display_url();
        app.tunnel_capture_replay = target.capture_replay;
        app.tunnel_org_id = selected_org.clone();
        app.tunnel_requested_slug = target.slug.clone();

        let (event_tx, event_rx) = mpsc::channel(tunnel::PRESENTATION_QUEUE_CAPACITY);
        let reconnect_tx = spawn_tunnel_forwarder_manager(
            access_token_rx,
            plan.host,
            plan.port,
            selected_org,
            target.route(),
            target_policy,
            event_tx.clone(),
            target.capture_replay,
            replay_buffered,
            None,
        );
        let result = run_app(
            &mut session.terminal,
            &mut app,
            event_rx,
            Some(reconnect_tx),
            Some(event_tx),
            update_handle,
        )
        .await;
        drop(session);
        result
    }
}

pub async fn run_anonymous_tunnel_activation(
    local: LocalTargetArgs,
    save_claim: bool,
    name: Option<String>,
    ttl: u64,
    json: bool,
    update_handle: &mut Option<JoinHandle<Option<String>>>,
) -> Result<()> {
    let capture_replay = local.capture_replay;
    if json && capture_replay {
        return Err(errors::UnsupportedOutput(
            "Manual replay requires the interactive terminal. Drop --json or --capture-replay."
                .into(),
        )
        .into());
    }
    let target = TunnelTargetArgs {
        local,
        no_replay_buffered: true,
        ..Default::default()
    }
    .resolve();
    let target_policy = target.policy().await?;
    let plan = target_policy.plan();
    let target_plan = serde_json::to_value(&plan)?;
    let host = plan.host;
    let port = plan.port;
    let client = ApiClient::unauthenticated()?;
    let created = client
        .create_anonymous_tunnel_route(&target_plan, name.as_deref(), ttl)
        .await?;

    let save_claim = save_claim || !json;
    if save_claim {
        super::guest_claim::save(
            &super::guest_claim::path(&created.id)?,
            &created.claim_token,
        )?;
    }

    if json {
        let mut receipt = serde_json::json!({
            "schema": if save_claim { "hooklistener.tunnel.anonymous-route/2" } else { "hooklistener.tunnel.anonymous-route/1" },
            "operation": "create_anonymous_tunnel",
            "status": "created",
            "route": {
                "id": created.id,
                "slug": created.slug,
                "url": created.url,
                "stable_name": created.stable_name,
                "expires_at": created.expires_at,
                "limits": created.limits,
            },
            "privacy": {
                "claim_transfers_captures": false,
            }
        });
        if save_claim {
            receipt["claim_saved"] = serde_json::json!(true);
        } else {
            // Existing machine clients rely on the v1 bootstrap credentials.
            receipt["credentials"] = serde_json::json!({
                "route_token": created.route_token,
                "claim_token": created.claim_token,
            });
        }
        print_json_line(&receipt)?;
    } else {
        print_status(OutputStatus::Ok, "GUEST URL RESERVED · CONNECTING");
        outln!();
        let route_id = sanitize_terminal(&created.id, TerminalTextLayout::Inline);
        print_field("ROUTE", &route_id);
        print_field(
            "PUBLIC URL",
            sanitize_terminal(&created.url, TerminalTextLayout::Inline).underlined(),
        );
        print_field(
            "EXPIRES AT",
            sanitize_terminal(&created.expires_at, TerminalTextLayout::Inline).dim(),
        );
        outln!();
        print_field("KEEP URL", format!("hooklistener anon claim {route_id}"));
        print_field(
            "CLAIM",
            if created.stable_name {
                "Sign in and claim before expiry. A chosen name needs a paid slot. Guest history is discarded."
            } else {
                "Claim before expiry. Pilot organizations need an unused assignment. Other organizations need a paid slot. Guest history is discarded."
            },
        );
    }

    let anonymous_route = Some((
        created.id.clone(),
        created.route_token.clone(),
        Some(created.relay_ticket.clone()),
    ));
    let (_token_tx, token_rx) = watch::channel(String::new());

    if json {
        run_tunnel_json(
            token_rx,
            host,
            port,
            None,
            tunnel::UrlChoice::Slug(created.slug),
            target_policy,
            false,
            anonymous_route,
        )
        .await
    } else {
        let mut app = App::new()?;
        let mut session = setup_terminal()?;
        app.monochrome = !output::styles_enabled();
        app.state = AppState::Tunneling;
        app.tunnel_target_url = target_policy.display_url();
        app.tunnel_capture_replay = capture_replay;
        app.tunnel_org_id = None;
        app.guest_named = created.stable_name;
        app.guest_route_id = uuid::Uuid::parse_str(&created.id).ok();
        app.guest_expires_at = chrono::DateTime::parse_from_rfc3339(&created.expires_at)
            .ok()
            .map(|t| t.to_utc());
        app.tunnel_requested_slug = Some(created.slug.clone());

        let (event_tx, event_rx) = mpsc::channel(tunnel::PRESENTATION_QUEUE_CAPACITY);
        let reconnect_tx = spawn_tunnel_forwarder_manager(
            token_rx,
            host,
            port,
            None,
            tunnel::UrlChoice::Slug(created.slug),
            target_policy,
            event_tx.clone(),
            capture_replay,
            false,
            anonymous_route,
        );
        let result = run_app(
            &mut session.terminal,
            &mut app,
            event_rx,
            Some(reconnect_tx),
            Some(event_tx),
            update_handle,
        )
        .await;
        drop(session);
        result
    }
}

impl TunnelTarget {
    pub(crate) fn route(&self) -> tunnel::UrlChoice {
        match &self.slug {
            Some(slug) => tunnel::UrlChoice::Slug(slug.clone()),
            None if self.ephemeral => tunnel::UrlChoice::Ephemeral,
            None => tunnel::UrlChoice::Automatic,
        }
    }

    pub(crate) async fn policy(&self) -> Result<target_policy::TargetPolicy> {
        validate_tunnel_target(self)?;
        let url = self
            .target_url
            .clone()
            .unwrap_or_else(|| local_tunnel_target_url(&self.host, self.port));
        let policy =
            target_policy::TargetPolicy::resolve(&url, self.allow_non_loopback, false).await?;
        if self.check {
            policy.check_tcp().await?;
        }
        Ok(policy)
    }
}

pub fn validate_tunnel_target(target: &TunnelTarget) -> Result<()> {
    if target.port == 0 {
        return Err(anyhow!("Tunnel target port must be between 1 and 65535"));
    }
    if target.host.contains(['/', '@', '?', '#', '\\'])
        || (target.host.contains(':')
            && target
                .host
                .trim_start_matches('[')
                .trim_end_matches(']')
                .parse::<std::net::Ipv6Addr>()
                .is_err())
    {
        return Err(anyhow!(
            "Use --host with a hostname or IP address. For HTTP(S) URLs use tunnel --target."
        ));
    }
    if target.host.trim().is_empty() {
        return Err(anyhow!("Tunnel target host cannot be empty"));
    }
    Ok(())
}

/// Only put validated identifiers into commands intended for pasting into a shell.
pub(super) fn connect_command(slug: Option<&str>, org: Option<&str>) -> String {
    let mut command = "hooklistener tunnel 3000".to_owned();
    if let Some(slug) = slug {
        if slug.is_empty()
            || slug.starts_with('-')
            || !slug.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return "Check the reservation with hooklistener static-tunnel list.".to_owned();
        }
        command.push_str(&format!(" --slug {slug}"));
    }
    if let Some(id) = org {
        let Ok(id) = uuid::Uuid::parse_str(id) else {
            return "Select the owning organization and run hooklistener static-tunnel list."
                .to_owned();
        };
        command.push_str(&format!(" --org {id}"));
    }
    command
}

pub fn print_tunnel_lifecycle_resource<T: serde::Serialize>(
    json: bool,
    operation: &str,
    collection_uri: &str,
    id: &str,
    organization_id: &str,
    resource: &T,
) -> Result<()> {
    let resource_uri = format!("{collection_uri}/{id}");
    let receipt = tunnel_lifecycle_receipt(
        operation,
        "succeeded",
        organization_id,
        Some(&resource_uri),
        serde_json::to_value(resource)?,
    );
    if json {
        print_json_line(&receipt)
    } else {
        print_status(
            OutputStatus::Ok,
            &format!("TUNNEL {}", operation.to_uppercase()),
        );
        outln!();
        print_field(
            "RESOURCE",
            sanitize_terminal(&resource_uri, TerminalTextLayout::Inline),
        );
        print_field(
            "ORGANIZATION",
            sanitize_terminal(organization_id, TerminalTextLayout::Inline),
        );
        print_json(resource)
    }
}

fn print_tunnel_attempt(attempt: &api::TunnelAttemptResource) {
    let (style, summary) = match (attempt.status.as_str(), attempt.response_status) {
        ("completed", Some(200..=299)) => (OutputStatus::Ok, "RESPONSE RECEIVED"),
        ("completed", Some(300..=399)) => (OutputStatus::Info, "REDIRECT"),
        ("completed", Some(400..=599)) => (OutputStatus::Warn, "HTTP ERROR"),
        ("completed", Some(_)) => (OutputStatus::Info, "RESPONSE RECEIVED"),
        ("completed", None) => (
            OutputStatus::Info,
            "COMPLETED WITHOUT A RECORDED HTTP STATUS",
        ),
        ("outcome_unknown", _) => (OutputStatus::Warn, "DELIVERY OUTCOME UNKNOWN"),
        ("failed_before_forward", _) => (OutputStatus::Warn, "FAILED BEFORE FORWARDING"),
        _ => (OutputStatus::Info, "TUNNEL ATTEMPT"),
    };
    print_status(style, summary);
    if let Some(code) = attempt.response_status {
        print_field(
            "RESPONSE",
            format!("HTTP {}", crate::render::style_status_code(code)),
        );
    }
    if attempt.status == "outcome_unknown" {
        print_field(
            "NEXT",
            "The handler may have run. Check its logs before retrying.",
        );
    }
    for (label, value) in [
        ("STATE", Some(attempt.status.as_str())),
        ("REASON", attempt.error_code.as_deref()),
        ("KIND", attempt.delivery_kind.as_deref()),
        ("ATTEMPT", Some(attempt.id.as_str())),
        ("REPLAY OF", attempt.replay_of_delivery_id.as_deref()),
        ("CAPTURE", Some(attempt.capture_id.as_str())),
        ("SESSION", attempt.session_id.as_deref()),
        ("ORGANIZATION", Some(attempt.organization_id.as_str())),
        ("STARTED", attempt.forward_started_at.as_deref()),
        ("FINISHED", attempt.completed_at.as_deref()),
    ] {
        if let Some(value) = value {
            print_field(label, sanitize_terminal(value, TerminalTextLayout::Inline));
        }
    }
}

pub fn print_tunnel_sessions(sessions: &[api::TunnelSessionResource], organization_id: &str) {
    print_context("Organization:", organization_id);
    if sessions.is_empty() {
        print_empty_state(
            "NO TUNNEL SESSIONS",
            "Run `hooklistener tunnel start --port 3000` to activate one.",
        );
        return;
    }

    let mut table = new_table(&["ID", "Status", "Slug", "Mode", "Updated"]);
    for session in sessions {
        table.add_row(vec![
            sanitize_terminal_display(&session.id),
            sanitize_terminal_display(&session.status),
            session
                .route
                .as_ref()
                .map(|route| sanitize_terminal_display(&route.slug))
                .unwrap_or_else(|| "-".to_string()),
            session
                .route
                .as_ref()
                .map(|route| sanitize_terminal_display(&route.mode))
                .unwrap_or_else(|| "-".to_string()),
            sanitize_terminal_display(&session.updated_at),
        ]);
    }
    outln!("{table}");
}

pub fn format_tunnel_lifecycle_event(event: &api::TunnelLifecycleEvent) -> String {
    let mut line = format!(
        "{}  {}  capture={}  attempt={}",
        event.position,
        sanitize_terminal(&event.event_type, TerminalTextLayout::Inline),
        sanitize_terminal(&event.capture_id, TerminalTextLayout::Inline),
        sanitize_terminal(
            event.delivery_id.as_deref().unwrap_or("-"),
            TerminalTextLayout::Inline,
        )
    );
    if let Some(status @ 100..=599) = event.metadata.get("status_code").and_then(|v| v.as_u64()) {
        line.push_str(&format!("  HTTP {status}"));
    }
    if let Some(code) = event.metadata.get("error_code").and_then(|v| v.as_str()) {
        line.push_str(&format!(
            "  error={}",
            sanitize_terminal(code, TerminalTextLayout::Inline)
        ));
    }
    line
}

pub async fn run_tunnel_lifecycle_events(
    context: &TunnelLifecycleContext,
    mut options: TunnelEventOptions,
    json: bool,
) -> Result<()> {
    loop {
        let page = context
            .client
            .list_tunnel_events(
                options.cursor.as_deref(),
                options.limit,
                options.capture_id.as_deref(),
                options.attempt_id.as_deref(),
            )
            .await?;

        for event in &page.data {
            if json {
                print_json_line(&tunnel_lifecycle_event_envelope(event))?;
            } else {
                outln!("{}", format_tunnel_lifecycle_event(event));
                crate::render::output_result()?;
            }
        }

        options.cursor = Some(page.meta.cursor.clone());
        if json {
            print_json_line(&tunnel_lifecycle_receipt(
                "events",
                if options.follow {
                    "following"
                } else {
                    "succeeded"
                },
                &context.organization_id,
                Some("hooklistener://tunnel/events"),
                serde_json::json!({
                    "cursor": page.meta.cursor,
                    "has_more": page.meta.has_more,
                    "retention_days": page.meta.retention_days,
                    "resync": page.meta.resync,
                    "event_count": page.data.len(),
                }),
            ))?;
        }

        if !options.follow {
            return Ok(());
        }
        if page.meta.has_more {
            continue;
        }

        tokio::select! {
            signal = tokio::signal::ctrl_c() => {
                signal?;
                if json {
                    print_json_line(&tunnel_lifecycle_receipt(
                        "events",
                        "stopped",
                        &context.organization_id,
                        Some("hooklistener://tunnel/events"),
                        serde_json::json!({"cursor": options.cursor}),
                    ))?;
                }
                return Ok(());
            }
            _ = sleep(Duration::from_millis(options.interval_ms.max(100))) => {}
        }
    }
}
