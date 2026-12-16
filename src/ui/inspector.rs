//! The side pane borrows the visible request. Only D builds a searchable
//! document with a snapshot that can outlive the history.
use super::*;
use crate::timestamps;
use std::collections::HashMap;

pub(super) fn tabs(frame: &mut Frame, line: Rect, active: usize, tunnel: bool) {
    let labels = ["Info", "Headers", "Body", "Response"];
    let mut x = 0;
    for (i, label) in labels[..if tunnel { 4 } else { 3 }].iter().enumerate() {
        let selected = i == active;
        if selected {
            put(frame, line, x, "▸", ACCENT);
        }
        put(
            frame,
            line,
            x + 1,
            label,
            if selected { ACCENT.underlined() } else { DIM },
        );
        x += label.len() + if line.width < 40 { 2 } else { 4 };
    }
}

pub(super) fn status(status: Option<u16>, failed: bool) -> (String, Style) {
    let (mut text, style) = history::outcome(status, failed);
    if !failed
        && let Some(reason) = status
            .and_then(|n| reqwest::StatusCode::from_u16(n).ok())
            .and_then(|s| s.canonical_reason())
    {
        text.push(' ');
        text.push_str(reason);
    }
    (text, style.bold())
}

pub(super) fn draw(
    frame: &mut Frame,
    app: &App,
    pane: Rect,
    filtered: &[usize],
    r: &TunnelRequest,
) {
    let width = usize::from(pane.width);
    for y in pane.top()..pane.bottom() {
        frame.buffer_mut().set_string(pane.x - 3, y, "│", DIM);
    }
    tabs(frame, row(pane, 0), app.tunnel_preview_tab, true);
    let status_row = row(pane, 2);
    let (status, style) = status(r.status, r.error.is_some());
    let time = r.duration_ms.map(|n| format!("{n} ms")).unwrap_or_default();
    put(
        frame,
        status_row,
        0,
        &middle(&status, width.saturating_sub(time.width() + 2)),
        style,
    );
    put_right(frame, status_row, &time, PLAIN);
    let method = middle(&r.method, 10);
    let path = history::path_label(&r.path, &r.query_string, width - method.width() - 1);
    put(frame, row(pane, 3), 0, &format!("{method} {path}"), BOLD);
    let stamp = format!("{} UTC", timestamps::clock(r.captured_at));
    put(
        frame,
        row(pane, 4),
        0,
        &middle(&r.request_id, width - stamp.len() - 2),
        DIM,
    );
    put_right(frame, row(pane, 4), &stamp, DIM);
    let mut content = Preview::new(width, usize::from(pane.height - 8));
    match app.tunnel_preview_tab {
        0 => {
            content.field("Reported IP", &tunnel_request_source(&r.headers));
            content.field("Request size", &format_body_size(r.body_size));
            if let Some(base) = &app.tunnel_subdomain {
                content.field("Public URL", &format!("https://{base}"));
            }
            content.field("Target", &app.tunnel_target_url);
            content.field("Path", &r.path);
            if !r.query_string.is_empty() {
                content.field("Query", &r.query_string);
            }
        }
        1 => content.headers(&r.headers, "Request headers", content.capacity),
        2 => content.body(r.body.as_deref(), "Request body", r.body_size),
        _ => {
            if let Some(error) = &r.error {
                content.field("Error", error);
            } else if r.status.is_none() {
                content.push(Line::from("Waiting for the local response").dim());
            }
            if let Some(headers) = r.response_headers.as_ref().filter(|h| !h.is_empty()) {
                // Reserve a title and at least one response line, even when
                // the list has a filter, a warning and an update banner.
                let reserve = if r.response_body.is_some() { 2 } else { 0 };
                let limit = content.capacity.saturating_sub(reserve);
                if content.lines.len() + 2 <= limit {
                    content.headers(
                        headers,
                        "Response headers",
                        (content.capacity / 3).clamp(1, 5),
                    );
                    if content.lines.len() > limit {
                        content.lines.truncate(limit);
                        content.more = true;
                    }
                } else {
                    content.more = true;
                }
            }
            if r.response_body.is_some() || r.status.is_some() {
                if !content.lines.is_empty()
                    && content.capacity > 7
                    && content.lines.len() + 3 <= content.capacity
                {
                    content.push(Line::default());
                }
                content.body(
                    r.response_body.as_deref(),
                    "Response body",
                    r.response_body_size,
                );
            }
        }
    }
    for (i, line) in content.lines.into_iter().enumerate() {
        frame.render_widget(line, row(pane, 6 + i as u16));
    }
    if content.more {
        put(
            frame,
            row(pane, pane.height - 2),
            0,
            "… D Full details",
            DIM,
        );
    }
    route_history(frame, row(pane, pane.height - 1), app, filtered, r);
}

fn route_history(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    filtered: &[usize],
    selected: &TunnelRequest,
) {
    let matches = filtered
        .iter()
        .map(|&i| &app.tunnel_requests[i])
        .filter(|r| r.same_route(selected))
        .collect::<Vec<_>>();
    put(frame, area, 0, "Same route", DIM);
    if matches.len() <= 1 {
        put(frame, area, 13, "No other requests", DIM);
        return;
    }
    let Some(active) = matches
        .iter()
        .position(|r| r.request_id == selected.request_id)
    else {
        return;
    };
    let capacity = (usize::from(area.width) - 15) / 6;
    let start = active
        .saturating_sub(capacity / 2)
        .min(matches.len().saturating_sub(capacity));
    if start > 0 {
        put(frame, area, 11, "…", DIM);
    }
    for (i, r) in matches.iter().skip(start).take(capacity).enumerate() {
        let x = 13 + 6 * i;
        let (code, style) = history::outcome(r.status, r.error.is_some());
        let code = match code.as_str() {
            "Failed" => "Err",
            "Pending" => "…",
            s => s,
        };
        let on = start + i == active;
        if on {
            put(frame, area, x, "▸", ACCENT);
        }
        put(
            frame,
            area,
            x + 1,
            code,
            if on { style.bold().underlined() } else { style },
        );
    }
    if start + capacity < matches.len() {
        put_right(frame, area, "…", DIM);
    }
}

struct Preview {
    lines: Vec<Line<'static>>,
    width: usize,
    capacity: usize,
    more: bool,
}

impl Preview {
    fn new(width: usize, capacity: usize) -> Self {
        Self {
            width,
            capacity,
            lines: Vec::with_capacity(capacity),
            more: false,
        }
    }

    fn push(&mut self, line: Line<'static>) {
        if self.lines.len() < self.capacity {
            self.lines.push(line);
        } else {
            self.more = true;
        }
    }

    fn field(&mut self, label: &str, value: &str) {
        let key = middle(label, self.width / 3);
        let shortened = middle(value, self.width.saturating_sub(key.width() + 2));
        self.more |= label != key || shortened != value;
        let value = shortened;
        for line in crate::detail::field_lines(
            Line::from(Span::styled(key, DIM)),
            Line::from(value),
            self.width,
            17,
        ) {
            self.push(line);
        }
    }

    fn headers(&mut self, headers: &HashMap<String, String>, title: &str, limit: usize) {
        self.push(Line::from(format!("{title} ({})", headers.len())).bold());
        self.more |= headers.len() > limit.min(64);
        // Bound sorting and avoid copying large header values on each move.
        let mut fields = headers.iter().take(64).collect::<Vec<_>>();
        fields.sort_unstable_by_key(|(name, _)| *name);
        for (k, v) in fields.into_iter().take(limit) {
            self.field(k, v);
        }
    }

    fn body(&mut self, body: Option<&str>, title: &str, size: Option<u64>) {
        let Some(body) = body.filter(|s| !s.is_empty()) else {
            let state = if size == Some(0) {
                "empty"
            } else {
                "unavailable"
            };
            self.push(Line::from(format!("{title} · {state}")).dim());
            return;
        };
        let budget = self.width.saturating_mul(self.capacity).clamp(256, 4096);
        let truncated = body.len() > budget;
        self.more |= truncated;
        let mode = if truncated { "Raw preview" } else { "Preview" };
        self.push(Line::from(format!("{title} · {mode}")).bold());
        let prefix = &body[..body.floor_char_boundary(budget)];
        let lines = if truncated {
            prefix.lines().map(|s| Line::from(s.to_owned())).collect()
        } else {
            let (lines, more) = preview_body_lines(prefix, self.capacity - self.lines.len());
            self.more |= more;
            lines
        };
        for line in lines {
            if self.lines.len() == self.capacity {
                self.more = true;
                break;
            }
            for visual in crate::detail::wrap(line, self.width, 2) {
                self.push(visual);
            }
        }
    }
}

pub(super) fn detail(frame: &mut Frame, app: &App, area: Rect) {
    let area = area.inner(Margin::new(1, 0));
    let width = usize::from(area.width);
    let tabs_at = app.tab_height(frame.area().height);
    let tunnel = app.selected_tunnel_response.is_some();
    let doc = app.document(width);
    let capacity = usize::from(area.height.saturating_sub(tabs_at + 2));
    let total = doc.lines.len();
    let start = app.detail_scroll.min(total.saturating_sub(capacity));
    let end = (start + capacity).min(total);
    let range = if total > capacity {
        format!("{}-{end}/{total}", start + 1)
    } else {
        String::new()
    };
    if let Some(r) = &app.selected_request {
        let response = app.selected_tunnel_response.as_ref();
        let delivery = app.detail_delivery();
        let outcome = response
            .map(|r| (r.status, r.error.is_some(), r.duration_ms))
            .or_else(|| delivery.map(|d| (d.status, d.error.is_some(), Some(d.duration_ms))));
        let mut room = width;
        let mut duration = String::new();
        if let Some((code, error, ms)) = outcome {
            let (label, style) = if width < 68 {
                history::outcome(code, error)
            } else {
                status(code, error)
            };
            if let Some(n) = ms {
                duration = format!("{n} ms");
            }
            // Short terminals have no metadata row. Keep timing beside the
            // outcome whenever the response document omits these fields.
            let label = if tabs_at == 1 && width >= 56 && !duration.is_empty() {
                let status = middle(&label, width.saturating_sub(22 + duration.len()));
                format!("{status}  {duration}")
            } else {
                middle(&label, width.saturating_sub(20))
            };
            put_right(frame, row(area, 0), &label, style);
            room = width.saturating_sub(label.width() + 2);
        }
        let method = middle(&r.method, 10);
        let path = history::path_label(
            r.path.as_deref().unwrap_or(&r.url),
            "",
            room.saturating_sub(method.width() + 1),
        );
        put(frame, row(area, 0), 0, &format!("{method} {path}"), BOLD);
        if tabs_at >= 3 {
            let id = middle(&r.id, width.saturating_sub(duration.len() + 2));
            put(frame, row(area, 1), 0, &id, DIM);
            if let Some(date) = timestamps::parse(&r.created_at)
                && id.width() + 16 + duration.len() <= width
            {
                put(
                    frame,
                    row(area, 1),
                    id.width() + 2,
                    &format!("{} UTC", timestamps::clock(date)),
                    DIM,
                );
            }
            put_right(frame, row(area, 1), &duration, PLAIN);
        }
    }
    tabs(frame, row(area, tabs_at), app.current_tab, tunnel);
    let expired = match app.detail_return_state {
        Some(crate::app::DetailReturnTarget::Tunneling) => app.detail_tunnel_request().is_none(),
        Some(crate::app::DetailReturnTarget::Listening) => app
            .selected_request
            .as_ref()
            .is_some_and(|r| !app.listening_activity.contains_key(&r.id)),
        None => false,
    };
    let (meta, style) = if expired {
        ("Expired snapshot".into(), ACCENT)
    } else if app.history_warning {
        (
            format!("{} events skipped · ! in list", app.skipped_events),
            ACCENT,
        )
    } else if let Some(url) = app.last_forward_url() {
        (
            format!(
                "R Replay → {}",
                display_target(url, width.saturating_sub(14))
            ),
            DIM,
        )
    } else if app.current_tab == 2 || app.current_tab == 1 {
        (doc.title.clone(), DIM)
    } else if tunnel
        && app
            .detail_tunnel_request()
            .is_none_or(|r| r.replay_input.is_none())
    {
        ("Replay off".into(), DIM)
    } else {
        (String::new(), DIM)
    };
    let info = row(area, tabs_at + 1);
    if !meta.is_empty() {
        if width >= 42 + meta.width() {
            put_right(frame, row(area, tabs_at), &meta, style);
        } else {
            put(
                frame,
                info,
                0,
                &middle(&meta, width.saturating_sub(range.len() + 1)),
                style,
            );
        }
    }
    if !range.is_empty() {
        put_right(frame, info, &range, DIM);
    }
    for (offset, line) in doc.lines[start..end].iter().enumerate() {
        frame.render_widget(line, row(area, tabs_at + 2 + offset as u16));
    }
}
