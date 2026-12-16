//! Interactive TUI event loop, tunnel forwarder tasks, and terminal setup and restore.

use anyhow::Result;
use crossterm::{
    cursor::Show,
    event::{self, Event, KeyEventKind},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use ratatui::{Terminal, backend::CrosstermBackend};
use std::io;
use std::time::{Duration, Instant};
use tokio::{
    sync::{mpsc, watch},
    task::JoinHandle,
};
use tracing::error;

use crate::app::{App, AppState, FeedbackKind};
use crate::tunnel::TunnelEvent;
use crate::{api, app, target_policy, tunnel, ui, updater};

#[allow(clippy::too_many_arguments)]
pub fn spawn_tunnel_forwarder_manager(
    access_token_rx: watch::Receiver<String>,
    host: String,
    port: u16,
    org: Option<String>,
    route: tunnel::UrlChoice,
    target: target_policy::TargetPolicy,
    event_tx: mpsc::Sender<TunnelEvent>,
    capture_replay: bool,
    replay_buffered: bool,
    anonymous_route: Option<(String, String, Option<api::RelayTicket>)>,
) -> mpsc::UnboundedSender<()> {
    let (reconnect_tx, mut reconnect_rx) = mpsc::unbounded_channel::<()>();

    tokio::spawn(async move {
        let reconnect_anonymous_route = anonymous_route
            .as_ref()
            .map(|(id, token, _ticket)| (id.clone(), token.clone(), None));
        let mut worker = tokio::spawn(run_tunnel_forwarder_connection(
            capture_replay,
            access_token_rx.clone(),
            host.clone(),
            port,
            org.clone(),
            route.clone(),
            target.clone(),
            event_tx.clone(),
            replay_buffered,
            anonymous_route.clone(),
        ));

        while reconnect_rx.recv().await.is_some() {
            worker.abort();
            let _ = worker.await;

            // Collapse bursty manual reconnect presses into a single restart.
            while reconnect_rx.try_recv().is_ok() {}

            worker = tokio::spawn(run_tunnel_forwarder_connection(
                capture_replay,
                access_token_rx.clone(),
                host.clone(),
                port,
                org.clone(),
                route.clone(),
                target.clone(),
                event_tx.clone(),
                replay_buffered,
                reconnect_anonymous_route.clone(),
            ));
        }

        worker.abort();
        let _ = worker.await;
    });

    reconnect_tx
}

#[allow(clippy::too_many_arguments)]
pub async fn run_tunnel_forwarder_connection(
    capture_replay: bool,
    access_token_rx: watch::Receiver<String>,
    host: String,
    port: u16,
    org: Option<String>,
    route: tunnel::UrlChoice,
    target: target_policy::TargetPolicy,
    event_tx: mpsc::Sender<TunnelEvent>,
    replay_buffered: bool,
    anonymous_route: Option<(String, String, Option<api::RelayTicket>)>,
) {
    let mut tunnel_forwarder = tunnel::TunnelForwarder::new(
        access_token_rx,
        host,
        port,
        target,
        org,
        route,
        event_tx,
        replay_buffered,
    );

    tunnel_forwarder.capture_replay = capture_replay;
    if let Some((route_id, route_token, initial_ticket)) = anonymous_route {
        tunnel_forwarder =
            tunnel_forwarder.with_anonymous_route(route_id, route_token, initial_ticket);
    }

    if let Err(e) = tunnel_forwarder
        .connect_with_reconnect(tunnel::ReconnectConfig::default())
        .await
    {
        error!("Tunnel forwarder error: {}", e);
    }
}

pub fn spawn_tunnel_replay(
    replay_request: std::sync::Arc<tunnel::TunnelReplayRequest>,
    event_tx: mpsc::Sender<TunnelEvent>,
) {
    tokio::spawn(async move {
        let request_id = replay_request.request_id().to_owned();
        let replay_result = replay_request.send().await;
        let event = match replay_result {
            Ok(outcome) => TunnelEvent::ReplayCompleted {
                request_id,
                outcome,
            },
            Err(error) => TunnelEvent::ReplayFailed {
                request_id,
                error: error.to_string(),
            },
        };
        let _ = event_tx.send(event).await;
    });
}

pub async fn run_app<B: ratatui::backend::Backend + Send>(
    terminal: &mut Terminal<B>,
    app: &mut App,
    mut tunnel_rx: mpsc::Receiver<TunnelEvent>,
    tunnel_reconnect_tx: Option<mpsc::UnboundedSender<()>>,
    tunnel_event_tx: Option<mpsc::Sender<TunnelEvent>>,
    update_handle: &mut Option<JoinHandle<Option<String>>>,
) -> Result<()>
where
    <B as ratatui::backend::Backend>::Error: std::error::Error + Send + Sync + 'static,
{
    let mut dirty = true;
    let mut too_small = false;
    let started_at = Instant::now();
    let mut last_logo = started_at;
    let mut last_animation = started_at;
    let mut last_clock = started_at;
    let mut send = tokio::task::JoinSet::<(String, Result<crate::models::ForwardResponse>)>::new();
    while !app.should_quit {
        if update_handle.as_ref().is_some_and(JoinHandle::is_finished)
            && let Some(handle) = update_handle.take()
            && let Ok(Some(new_version)) = handle.await
        {
            updater::persist_check_result(Some(&new_version));
            app.available_update = Some(new_version);
            dirty = true;
        }

        let list_visible = matches!(app.state, AppState::Listening | AppState::Tunneling);
        // Stop animating the welcome screen after the initial reveal.
        if app.logo_visible.get()
            && started_at.elapsed() < Duration::from_secs(2)
            && last_logo.elapsed() >= crate::logo::FRAME_INTERVAL
        {
            app.logo_frame = Some(crate::logo::animation_frame(started_at.elapsed()));
            last_logo = Instant::now();
            dirty = true;
        }
        if last_animation.elapsed() >= Duration::from_millis(100) {
            let feedback = (
                app.status_message.is_some(),
                app.tunnel_status_message.is_some(),
            );
            app.tick();
            dirty |= feedback
                != (
                    app.status_message.is_some(),
                    app.tunnel_status_message.is_some(),
                )
                || matches!(app.state, AppState::ForwardingRequest);
            last_animation = Instant::now();
        }
        if list_visible
            && !app.help_open
            && !too_small
            && last_clock.elapsed() >= Duration::from_secs(1)
        {
            dirty |= app.has_live_clock();
            last_clock = Instant::now();
        }

        if let Some(result) = send.try_join_next() {
            match result {
                Ok((id, response)) => app.finish_forward(&id, response),
                Err(_) => {
                    app.state = AppState::Error {
                        message: "Forward interrupted. Delivery is uncertain.".into(),
                        hint: Some("Check the handler before retrying.".into()),
                    }
                }
            }
            dirty = true;
        }

        // An already queued key belongs to the last painted selection. Otherwise
        // bound both the work and the time before returning to the keyboard.
        let batch = if event::poll(Duration::ZERO)? { 0 } else { 32 };
        let started = Instant::now();
        for _ in 0..batch {
            if started.elapsed() >= Duration::from_millis(4) {
                break;
            }
            let Ok(event) = tunnel_rx.try_recv() else {
                break;
            };
            apply_event(app, event);
            dirty = true;
        }

        if dirty {
            let size = terminal.size()?;
            too_small = ui::too_small(size.width, size.height);
            app.set_viewport(size.width, size.height);
            terminal.draw(|frame| ui::draw(frame, app))?;
            dirty = false;
        }

        // Nothing may change the selected request between painting and dispatch.
        if event::poll(Duration::ZERO)? {
            let key = match event::read()? {
                Event::Resize(_, _) => {
                    dirty = true;
                    continue;
                }
                // No action shortcuts while the selection is hidden.
                Event::Key(key)
                    if too_small
                        && key.kind == KeyEventKind::Press
                        && matches!(key.code, event::KeyCode::Char('c' | 'C'))
                        && key.modifiers == event::KeyModifiers::CONTROL =>
                {
                    key
                }
                _ if too_small => continue,
                Event::Paste(text) => {
                    app.handle_paste(&text);
                    dirty = true;
                    continue;
                }
                Event::Key(key) if key.kind == KeyEventKind::Press => key,
                _ => continue,
            };
            app.handle_key_event(key)?;
            dirty = true;
            if app.take_tunnel_reconnect_request()
                && let Some(tx) = tunnel_reconnect_tx.as_ref()
                && tx.send(()).is_err()
            {
                app.tunnel_error = Some("Failed to request tunnel reconnect".to_string());
            }

            if let Some(replay_request) = app.take_tunnel_replay_request() {
                if let Some(tx) = tunnel_event_tx.as_ref() {
                    app.tunnel_replay_in_progress = true;
                    spawn_tunnel_replay(replay_request, tx.clone());
                } else {
                    app.set_tunnel_feedback(FeedbackKind::Warning, "Replay unavailable");
                }
            }

            if matches!(app.state, AppState::ForwardingRequest)
                && send.is_empty()
                && let (Some(request), Some(url)) = (
                    app.selected_request.clone(),
                    app.attempted_url().map(str::to_owned),
                )
            {
                send.spawn(async move {
                    let result = async {
                        api::ApiClient::for_forwarding()?
                            .forward_request(&request, &url)
                            .await
                    }
                    .await;
                    (request.id, result)
                });
            }
        }
        if !dirty && tunnel_rx.is_empty() {
            tokio::time::sleep(Duration::from_millis(8)).await;
        } else {
            tokio::task::yield_now().await;
        }
    }
    // Dropping the JoinSet cancels local work. The handler may already have run.
    Ok(())
}

pub(crate) fn apply_event(app: &mut App, event: TunnelEvent) {
    match event {
        TunnelEvent::Connecting => {
            // Update UI to show connecting state
        }
        TunnelEvent::Connected => {
            app.listening_connected = true;
            app.listening_error = None;
            app.tunnel_connected = true;
            app.tunnel_connected_at = Some(std::time::Instant::now());
        }
        TunnelEvent::TunnelEstablished {
            subdomain,
            tunnel_id,
            is_static,
            settings,
            ..
        } => {
            app.tunnel_subdomain = Some(subdomain);
            app.tunnel_id = Some(tunnel_id);
            app.tunnel_is_static = is_static;
            app.static_route_settings = is_static.then_some(settings);
            app.tunnel_error = None;
            app.tunnel_connected = true;
            app.tunnel_connected_at = Some(std::time::Instant::now());
        }
        TunnelEvent::ConnectionError(err) => {
            app.listening_connected = false;
            app.listening_error = Some(err.clone());
            app.tunnel_connected = false;
            app.tunnel_error = Some(err);
        }
        TunnelEvent::Disconnected => {
            app.listening_connected = false;
            app.tunnel_connected = false;
        }
        TunnelEvent::WebhookReceived(request) => {
            app.push_listening_request(*request);
        }
        TunnelEvent::RequestReceived {
            request_id,
            method,
            path,
            headers,
            body,
            body_size,
            query_string,
            replay: _,
        } => {
            let tunnel_request = app::TunnelRequest {
                body_size,
                response_body_size: None,
                replay_input: None,
                last_replay: None,
                request_id,
                method,
                path,
                received_at: Instant::now(),
                status: None,
                captured_at: time::UtcDateTime::now(),
                duration_ms: None,
                error: None,
                headers,
                body: app::truncate_body(body),
                query_string,
                response_headers: None,
                response_body: None,
                pinned: false,
            };
            app.push_tunnel_request(tunnel_request);
            app.tunnel_stats.total += 1;
        }
        TunnelEvent::RequestForwarded {
            response_body_size,
            replay_input,
            request_id,
            status,
            duration_ms,
            response_headers,
            response_body,
        } => {
            app.update_tunnel_request(&request_id, |req| {
                if let Some(input) = &replay_input {
                    req.body_size = Some(input.body_size());
                    req.body = app::truncate_body(input.preview());
                }
                req.replay_input = replay_input;
                req.status = Some(status);
                req.duration_ms = Some(duration_ms);
                req.error = None;
                req.response_body_size = Some(response_body_size);
                req.response_headers = Some(response_headers);
                req.response_body = app::truncate_body(response_body);
            });
            app.tunnel_stats.record_response(status, duration_ms);
        }
        TunnelEvent::RequestFailed { request_id, error } => {
            app.update_tunnel_request(&request_id, |req| {
                req.error = Some(error);
                req.status = None;
                req.duration_ms = None;
            });
            app.tunnel_stats.failed += 1;
        }
        TunnelEvent::StreamGap { dropped_events } => {
            app.skipped_events = app.skipped_events.saturating_add(dropped_events);
            app.history_warning = true;
            app.set_tunnel_feedback(
                FeedbackKind::Warning,
                "Incomplete history. Relay delivery is unaffected.",
            );
        }
        TunnelEvent::ReplayCompleted {
            request_id,
            outcome,
        } => {
            let status = outcome.status;
            let duration_ms = outcome.duration_ms;
            app.tunnel_replay_in_progress = false;
            let original = app
                .tunnel_requests
                .iter_mut()
                .find(|r| r.request_id == request_id)
                .and_then(|req| {
                    req.last_replay = Some(outcome);
                    req.status
                });
            let previous = original
                .map(|code| format!("{code} → "))
                .unwrap_or_default();
            app.set_tunnel_feedback(
                if status >= 400 {
                    FeedbackKind::Warning
                } else {
                    FeedbackKind::Success
                },
                format!(
                    "Replay {previous}{status} in {duration_ms}ms · {} · {request_id}",
                    outcome.body_comparison()
                ),
            );
        }
        TunnelEvent::ReplayFailed { request_id, error } => {
            app.tunnel_replay_in_progress = false;
            app.set_tunnel_feedback(
                FeedbackKind::Error,
                format!(
                    "Replay uncertain. Check your handler before retrying. {error} · {request_id}"
                ),
            );
        }
        TunnelEvent::BufferedSummary {
            count,
            oldest_captured_at: _,
        } => {
            if let Some(settings) = &mut app.static_route_settings {
                settings.buffered_count = Some(count);
            }
            if count > 0 {
                app.set_tunnel_feedback(
                    FeedbackKind::Info,
                    format!(
                        "{count} request{} buffered while offline",
                        if count == 1 { "" } else { "s" }
                    ),
                );
            }
        }
        TunnelEvent::BufferedReplayed { capture_id, status } => {
            app.set_tunnel_feedback(
                if status >= 400 {
                    FeedbackKind::Warning
                } else {
                    FeedbackKind::Success
                },
                format!("Sender received 202 · App returned {status} on replay · {capture_id}"),
            );
        }
        TunnelEvent::BufferedReplayFailed { capture_id, reason } => {
            app.set_tunnel_feedback(
                FeedbackKind::Error,
                format!("Buffered replay {capture_id} failed: {reason}"),
            );
        }
        TunnelEvent::ForwardSuccess {
            request_id,
            target_url,
            status,
            duration_ms,
        } => {
            app.record_delivery(
                &request_id,
                app::Delivery {
                    target: target_url,
                    status: Some(status),
                    duration_ms,
                    error: None,
                },
            );
        }
        TunnelEvent::ForwardError {
            request_id,
            target_url,
            error,
            duration_ms,
        } => {
            app.record_delivery(
                &request_id,
                app::Delivery {
                    target: target_url,
                    status: None,
                    duration_ms,
                    error: Some(error),
                },
            );
        }
        TunnelEvent::Reconnecting {
            attempt,
            max_attempts,
            next_retry_in_secs,
        } => {
            let msg = format!(
                "Reconnecting (attempt {}/{})... next retry in {}s",
                attempt, max_attempts, next_retry_in_secs
            );
            app.listening_connected = false;
            app.listening_error = Some(msg.clone());
            app.tunnel_connected = false;
            app.tunnel_error = Some(msg);
        }
        TunnelEvent::ReconnectFailed { reason } => {
            let msg = format!("Connection lost: {}", reason);
            app.listening_connected = false;
            app.listening_error = Some(msg.clone());
            app.tunnel_connected = false;
            app.tunnel_error = Some(msg);
        }
    }
}

pub struct TerminalSession {
    pub terminal: Terminal<CrosstermBackend<io::Stdout>>,
    _cleanup: TerminalInitCleanup,
}

pub fn setup_terminal() -> Result<TerminalSession> {
    enable_raw_mode()?;
    let mut cleanup = TerminalInitCleanup::raw_mode_enabled();
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    cleanup.alternate_screen = true;
    if let Err(error) = execute!(stdout, event::EnableBracketedPaste)
        && error.kind() != io::ErrorKind::Unsupported
    {
        return Err(error.into());
    }
    let backend = CrosstermBackend::new(stdout);
    let terminal = Terminal::new(backend)?;
    Ok(TerminalSession {
        terminal,
        _cleanup: cleanup,
    })
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct TerminalInitCleanup {
    pub raw_mode: bool,
    pub alternate_screen: bool,
}

impl TerminalInitCleanup {
    pub fn raw_mode_enabled() -> Self {
        Self {
            raw_mode: true,
            alternate_screen: false,
        }
    }
    #[cfg(test)]
    pub fn disarm(&mut self) {
        self.raw_mode = false;
        self.alternate_screen = false;
    }
}

impl Drop for TerminalInitCleanup {
    fn drop(&mut self) {
        if self.alternate_screen {
            let _ = execute!(
                io::stdout(),
                event::DisableBracketedPaste,
                LeaveAlternateScreen,
                Show
            );
        }
        if self.raw_mode {
            let _ = disable_raw_mode();
        }
    }
}
