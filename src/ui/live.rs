//! Shared, width-aware chrome for both live histories.
use super::*;

pub(super) fn draw(frame: &mut Frame, app: &App, area: Rect) {
    let listen = matches!(app.state, AppState::Listening);
    let filtered = if listen {
        app.visible_listening_indices()
    } else {
        app.visible_tunnel_request_indices()
    };
    let width = usize::from(area.width);
    header(frame, app, area, listen);
    let compact = area.height < 15 || width < 56;
    let mut top = 2;
    if let Some((note, style)) = notice(app, listen) {
        put(frame, row(area, top), 0, &middle(&note, width), style);
        top += 1;
    }
    if app.search_active || !app.search_query.is_empty() {
        draw_search_bar(frame, app, row(area, top));
        top += 1;
    }
    if !compact {
        top = top.max(3);
    }
    let bottom = if compact { 1 } else { 2 };
    let content = Rect::new(
        area.x,
        area.y + top,
        area.width,
        area.height.saturating_sub(top + bottom),
    );
    if filtered.is_empty() {
        empty(frame, app, content, listen);
    } else {
        history::draw(frame, app, content, &filtered);
    }
    if !compact {
        context(frame, app, row(area, area.height - 2), listen, &filtered);
    }
    summary(
        frame,
        app,
        row(area, area.height - 1),
        listen,
        filtered.len(),
    );
}

fn header(frame: &mut Frame, app: &App, area: Rect, listen: bool) {
    let width = usize::from(area.width);
    let title = row(area, 0);
    let connected = if listen {
        app.listening_connected
    } else {
        app.tunnel_connected
    };
    let error = if listen {
        app.listening_error.as_deref()
    } else {
        app.tunnel_error.as_deref()
    };
    let (state, style) = if connected {
        ("● connected", Style::new().fg(colors::SUCCESS))
    } else if error.is_some_and(|s| s.starts_with("Reconnecting")) {
        ("○ reconnecting", ACCENT)
    } else if error.is_some() {
        ("○ disconnected", ALERT)
    } else {
        ("○ connecting", ACCENT)
    };
    let mode = if listen {
        String::new()
    } else if let Some(expiry) = app.guest_expires_at {
        let remaining = (expiry - time::UtcDateTime::now()).whole_seconds().max(0);
        if remaining == 0 {
            "guest expired".to_owned()
        } else {
            format!("guest {:02}:{:02}", remaining / 60, remaining % 60)
        }
    } else if app
        .static_route_settings
        .as_ref()
        .is_some_and(|s| s.assigned)
    {
        "assigned".to_owned()
    } else if app.tunnel_is_static {
        "static".to_owned()
    } else {
        "ephemeral".to_owned()
    };
    let brand = if width >= 56 { "hooklistener  /  " } else { "" };
    let name = if listen { "listen" } else { "tunnel" };
    put(frame, title, 0, brand, BOLD);
    put(frame, title, brand.len(), name, BOLD);
    let x = brand.len() + name.len() + 2;
    if !mode.is_empty() && x + mode.width() + state.width() < width {
        put(
            frame,
            title,
            x,
            &mode,
            if app.guest_expires_at.is_some() {
                ACCENT
            } else {
                DIM
            },
        );
    }
    let mut right = width;
    if !listen
        && connected
        && let Some(since) = app.tunnel_connected_at
    {
        let s = since.elapsed().as_secs();
        let uptime = format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60);
        if x + mode.width() + state.width() + uptime.width() + 4 <= width {
            put_right(frame, title, &uptime, DIM);
            right -= uptime.len() + 2;
        }
    }
    put(frame, title, right - state.width(), state, style);
    let (source, target) = if listen {
        (app.listening_endpoint.clone(), &app.listening_target)
    } else {
        (
            app.tunnel_subdomain
                .as_ref()
                .map_or_else(|| "URL pending".to_string(), |s| format!("https://{s}")),
            &app.tunnel_target_url,
        )
    };
    let room = width - 3;
    let to = display_target(target, room - (room / 2).min(source.width()));
    let from = middle(&source, room.saturating_sub(to.width()));
    let address = row(area, 1);
    put(frame, address, 0, &from, LINK);
    put(frame, address, from.width() + 1, "→", DIM);
    put(frame, address, from.width() + 3, &to, PLAIN);
}

fn notice(app: &App, listen: bool) -> Option<(String, Style)> {
    if app.history_warning {
        return Some((
            format!("! {} skipped · ! Acknowledge", app.skipped_events),
            ACCENT,
        ));
    }
    if listen {
        return app
            .listening_error
            .as_ref()
            .map(|message| (message.clone(), ALERT));
    }
    if app.tunnel_selection_lost {
        return Some(("Selection expired · ↑↓ reselect".into(), ACCENT));
    }
    if let Some(feedback) = &app.tunnel_status_message {
        return Some((
            format!("[{}] {}", feedback_label(feedback.kind), feedback.message),
            Style::new().fg(feedback_color(feedback.kind)).bold(),
        ));
    }
    if let Some(error) = &app.tunnel_error {
        return Some((error.clone(), ALERT));
    }
    if app.guest_claim_command().is_some() {
        let claim = if app.guest_named {
            "Paid name"
        } else {
            "Free assignment if eligible"
        };
        return Some((
            format!("G Copy claim command · {claim} · Discards guest history"),
            DIM,
        ));
    }
    app.static_route_settings.as_ref().map(|settings| {
        let msg = if settings.assigned {
            "Persistent URL · Reject offline · Use --ephemeral for a temporary URL".to_owned()
        } else {
            let mode = match settings.offline_behavior {
                Some("buffer") => "Offline 202 after storage",
                Some("reject") => "Reject offline",
                _ => "Offline policy unknown",
            };
            let count = settings
                .buffered_count
                .map_or_else(|| "?".into(), |n| n.to_string());
            let drain = if settings.replay_buffered {
                "replay on connect"
            } else {
                "leave queued"
            };
            format!("{mode} · {count} queued at connect · {drain}")
        };
        (msg, DIM)
    })
}

fn empty(frame: &mut Frame, app: &App, area: Rect, listen: bool) {
    let no_history = if listen {
        app.listening_requests.is_empty()
    } else {
        app.tunnel_requests.is_empty()
    };
    let mut lines = Vec::new();
    if no_history {
        lines = logo_frame_lines(app, area, 4);
        lines.push(
            Line::from(if listen {
                "Waiting for webhooks"
            } else {
                "Waiting for requests"
            })
            .bold(),
        );
        if area.height >= 4 {
            lines.push(Line::default());
        }
        if listen {
            lines.push(Line::from("Send a webhook to this endpoint.").dim());
        } else if let Some(mut cmd) = tunnel_test_curl(app.tunnel_subdomain.as_deref()) {
            let width = usize::from(area.width);
            if cmd.width() > width {
                cmd = cmd.replacen("curl -i ", "curl ", 1);
            }
            if cmd.width() <= width {
                if area.height >= 5 {
                    lines.push(Line::from("Try from another terminal").dim());
                }
                lines.push(Line::from(cmd).fg(colors::INFO));
            } else {
                lines.push(Line::from("C Copy base URL · append /test"));
            }
        } else {
            lines.push(Line::from("Waiting for the tunnel URL").dim());
        }
    } else if !listen && app.tunnel_pinned_only && app.tunnel_pinned_count() == 0 {
        lines.push(Line::from("No pinned requests").bold());
        lines.push(Line::from("Tab Show all · P Pin a request").dim());
    } else {
        lines.push(Line::from("No matching requests").bold());
        lines.push(
            Line::from(if app.search_active {
                "Edit the filter or press Esc to cancel"
            } else {
                "Esc Clear filter"
            })
            .dim(),
        );
    }
    frame.render_widget(Paragraph::new(lines), area);
}

fn context(frame: &mut Frame, app: &App, area: Rect, listen: bool, filtered: &[usize]) {
    let width = usize::from(area.width);
    if listen {
        let mut available = width;
        if let Some(&i) = filtered.get(app.selected_request_index)
            && let Some(activity) = app.listening_activity.get(&app.listening_requests[i].id)
            && activity.delivery.is_none()
        {
            let pending = format!("Pending {}s", activity.received_at.elapsed().as_secs());
            available = width.saturating_sub(pending.len() + 2);
            put_right(frame, area, &pending, DIM);
        }
        let count = app.listening_requests.len();
        let total = app.listening_stats.total_requests;
        if total > count as u64 {
            put(
                frame,
                area,
                0,
                &middle(
                    &format!("Live Requests ({count} retained of {total})"),
                    available,
                ),
                DIM,
            );
        }
        return;
    }
    let Some(&i) = filtered.get(app.tunnel_selected_index) else {
        return;
    };
    let r = &app.tunnel_requests[i];
    let pins = app.tunnel_pinned_count();
    let mut left = 0;
    if app.tunnel_pinned_only || pins > 0 {
        let label = if app.tunnel_pinned_only {
            "Pinned only"
        } else {
            "Pinned"
        };
        let label = format!("{label} {pins}");
        put(frame, area, 0, &label, ACCENT);
        left += label.width() + 3;
    }
    if !app.split_open() && width < 106 {
        let source = tunnel_request_source(&r.headers);
        let source = middle(&source, width.saturating_sub(left + 9));
        let label = format!("Source  {source}");
        put(frame, area, left, &label, DIM);
        left += label.width() + 3;
    }
    if r.status.is_none() && r.error.is_none() {
        let pending = format!("Pending {}s", r.received_at.elapsed().as_secs());
        if left + pending.len() <= width {
            put_right(frame, area, &pending, DIM);
        }
    } else if let Some(avg) = app
        .tunnel_stats
        .total_duration_ms
        .checked_div(app.tunnel_stats.responses)
    {
        let avg = format!("Avg {avg} ms");
        if left + avg.len() <= width {
            put_right(frame, area, &avg, DIM);
        }
    }
}

fn summary(frame: &mut Frame, app: &App, area: Rect, listen: bool, len: usize) {
    let width = usize::from(area.width);
    let selected = if listen {
        app.selected_request_index
    } else {
        app.tunnel_selected_index
    };
    let follow = if listen {
        app.listening_follow
    } else {
        !app.is_tunnel_follow_pinned()
    };
    let mode = if !listen && app.tunnel_pinned_only {
        "Pinned"
    } else if !follow {
        "Follow Paused"
    } else if listen {
        "Live ↓"
    } else {
        "Live ↑"
    };
    let position = format!("{} / {}   {mode}", (selected + 1).min(len), len);
    put_right(frame, area, &position, if follow { DIM } else { ACCENT });
    let max = width.saturating_sub(position.width() + 2);
    let (stats, short, total) = if listen {
        let t = &app.listening_stats;
        (
            format!(
                "Total {}   2xx {}   Redirects {}   Failed {}",
                t.total_requests, t.successful_forwards, t.redirects, t.failed_forwards
            ),
            format!("Total {}   Failed {}", t.total_requests, t.failed_forwards),
            t.total_requests,
        )
    } else {
        let t = &app.tunnel_stats;
        (
            format!(
                "Total {}  2xx {}  3xx {}  4xx {}  5xx {}  Net errors {}",
                t.total, t.status_2xx, t.status_3xx, t.status_4xx, t.status_5xx, t.failed
            ),
            format!(
                "Total {}  4xx {}  5xx {}  Net errors {}",
                t.total, t.status_4xx, t.status_5xx, t.failed
            ),
            t.total,
        )
    };
    let total = format!("Total {total}");
    if let Some(label) = [stats, short, total].into_iter().find(|s| s.width() <= max) {
        put(frame, area, 0, &label, DIM);
    }
}
