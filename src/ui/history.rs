use super::*;
use crate::text::middle;
use std::collections::HashMap;

pub(super) fn path_label(path: &str, query: &str, width: usize) -> String {
    // When the query would hide the route, keep the distinguishing final segment.
    if width == 0 {
        return String::new();
    }
    if path.width() > width {
        if let Some((_, tail)) = path.rsplit_once('/')
            && !tail.is_empty()
            && tail.width() + 2 <= width
            && tail.width() + 1 > (width - 1) / 2
        {
            return format!("…/{tail}");
        }
        return middle(path, width);
    }
    let space = width - path.width();
    if query.is_empty() || space < 2 {
        return path.to_owned();
    }
    format!("{path}?{}", middle(query, space - 1))
}

// Start with both ends. On collision try more of the prefix or suffix
// before adding a local row number to otherwise indistinguishable labels.
fn labels<'a>(ids: impl Iterator<Item = (&'a str, bool)>) -> Vec<String> {
    let ids: Vec<_> = ids.collect();
    let mut labels: Vec<_> = ids
        .iter()
        .map(|(id, _)| compact_tunnel_request_id(id))
        .collect();
    for pass in 0..3 {
        let mut counts = HashMap::<&str, usize>::new();
        for label in &labels {
            *counts.entry(label).or_default() += 1;
        }
        if counts.len() == labels.len() {
            break;
        }
        let collisions: Vec<_> = labels
            .iter()
            .enumerate()
            .filter_map(|(i, label)| (counts[label.as_str()] > 1).then_some(i))
            .collect();
        for i in collisions {
            let id = ids[i].0;
            labels[i] = match pass {
                0 => format!("{}…", crate::text::prefix(id, 7)),
                1 => format!("…{}", crate::text::suffix(id, 7)),
                _ => {
                    let tail = format!("#{}", i + 1);
                    format!("{}{tail}", middle(id, 8 - tail.len()))
                }
            };
        }
    }
    for (label, (_, pinned)) in labels.iter_mut().zip(ids) {
        if pinned {
            label.insert(0, '*');
        }
    }
    labels
}

fn preview(frame: &mut Frame, area: Rect, request: &TunnelRequest) {
    if area.height == 0 {
        return;
    }
    let width = usize::from(area.width);
    let mut lines = vec![];
    let cap = usize::from(area.height.saturating_sub(1));
    let body_rows = cap.saturating_sub(2);
    for (name, meta, body, rows) in [
        (
            "Request",
            tunnel_metadata_summary(Some(&request.headers), request.body_size),
            request.body.as_deref(),
            body_rows / 2,
        ),
        (
            "Response",
            tunnel_response_metadata_summary(request),
            request.response_body.as_deref(),
            body_rows.div_ceil(2),
        ),
    ] {
        if cap < 2 && name == "Request" {
            continue;
        }
        lines.push(Line::from(Span::styled(
            middle(&format!("{name} · {meta}"), width),
            Style::default().fg(colors::SECONDARY).bold(),
        )));
        let Some(body) = body else { continue };
        let prefix = &body[..body.floor_char_boundary(2048)];
        let (preview, _) = preview_body_lines(prefix, rows);
        for line in preview {
            if line.width() > width {
                lines.push(Line::from(middle(&line.to_string(), width)));
            } else {
                lines.push(line);
            }
        }
    }
    let id = middle(&request.request_id, width.saturating_sub(24));
    let block = Block::default()
        .borders(Borders::TOP)
        .title(format!(" D Details · Preview · {id} "));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

struct Columns {
    code: usize,
    method: usize,
    path: usize,
    path_width: usize,
    millis: Option<usize>,
    source: Option<usize>,
    id: Option<usize>,
}

impl Columns {
    fn new(width: usize, split: bool) -> Self {
        let code = if width >= 72 || split { 12 } else { 2 };
        let method = code + 8;
        let path = method + 8;
        let id = (!split || width >= 77).then_some(width.saturating_sub(9));
        let source = (width >= 106 && !split).then_some(width.saturating_sub(32));
        let end = source.or(id).map_or(width, |col| col - 2);
        let millis = (width >= 56).then_some(end);
        let path_width = end.saturating_sub(path);
        Self {
            code,
            method,
            path,
            path_width,
            millis,
            source,
            id,
        }
    }

    fn header(&self, frame: &mut Frame, line: Rect) {
        if self.code > 2 {
            put(frame, line, 2, "UTC", DIM);
        }
        put(frame, line, self.code, "Status", DIM);
        put(frame, line, self.method, "Method", DIM);
        put(frame, line, self.path, "Path", DIM);
        if let Some(end) = self.millis {
            put(frame, line, end - 2, "ms", DIM);
        }
        if let Some(x) = self.source {
            put(frame, line, x, "Source", DIM);
        }
        if let Some(x) = self.id {
            put(frame, line, x, "ID", DIM);
        }
    }

    fn request(
        &self,
        frame: &mut Frame,
        line: Rect,
        app: &App,
        index: usize,
        id: Option<&str>,
        focus: bool,
    ) {
        let (time, status, style, method, path, query, ms, source, pinned) =
            if matches!(app.state, AppState::Listening) {
                let r = &app.listening_requests[index];
                let delivery = app
                    .listening_activity
                    .get(&r.id)
                    .and_then(|a| a.delivery.as_ref());
                let code = delivery.and_then(|d| d.status);
                let (status, style) = outcome(code, delivery.is_some() && code.is_none());
                let time = (self.code > 2).then(|| {
                    chrono::DateTime::parse_from_rfc3339(&r.created_at)
                        .map(|t| t.to_utc().format("%H:%M:%S").to_string())
                        .unwrap_or_else(|_| "--:--:--".into())
                });
                let source = self.source.map(|_| {
                    if r.remote_addr == "Tunnel" {
                        tunnel_request_source(&r.headers)
                    } else {
                        r.remote_addr.clone()
                    }
                });
                (
                    time,
                    status,
                    style,
                    &r.method,
                    r.path.as_deref().unwrap_or(&r.url),
                    "",
                    delivery.map(|d| d.duration_ms),
                    source,
                    false,
                )
            } else {
                let r = &app.tunnel_requests[index];
                let time = (self.code > 2).then(|| r.captured_at.format("%H:%M:%S").to_string());
                let (status, style) = outcome(r.status, r.error.is_some());
                (
                    time,
                    status,
                    style,
                    &r.method,
                    r.path.as_str(),
                    r.query_string.as_str(),
                    r.duration_ms,
                    self.source.map(|_| tunnel_request_source(&r.headers)),
                    r.pinned,
                )
            };
        let ink = if focus { BOLD } else { PLAIN };
        let metadata = if focus { PLAIN } else { DIM };
        if focus {
            put(frame, line, 0, "▸", ACCENT);
        }
        if pinned && self.id.is_none() {
            put(frame, line, 1, "*", ACCENT);
        }
        if let Some(stamp) = time {
            put(frame, line, 2, &stamp, metadata);
        }
        put(
            frame,
            line,
            self.code,
            &status,
            if focus { style.bold() } else { style },
        );
        put(frame, line, self.method, &middle(method, 7), ink);
        let duration = self
            .millis
            .map(|_| ms.map_or_else(|| "·".to_owned(), |v| middle(&v.to_string(), 9)));
        let room = self
            .path_width
            .saturating_sub(duration.as_ref().map_or(0, |t| t.width().max(4) + 1));
        let route = path_label(path, query, room);
        put(frame, line, self.path, &route, ink);
        if let (Some(end), Some(label)) = (self.millis, duration) {
            let ink = if focus && ms.is_some_and(|t| t >= 1000) {
                ink.fg(request_duration_color(ms))
            } else {
                ink
            };
            put(frame, line, end - label.width(), &label, ink);
        }
        if let (Some(x), Some(value)) = (self.source, source) {
            put(frame, line, x, &middle(&value, 21), DIM);
        }
        if let (Some(x), Some(value)) = (self.id, id) {
            put(
                frame,
                line,
                x,
                value,
                if pinned { ACCENT } else { metadata },
            );
        }
    }
}

pub(super) fn outcome(code: Option<u16>, failed: bool) -> (String, Style) {
    if failed {
        return ("Failed".into(), ALERT);
    }
    match code {
        Some(n) => (
            n.to_string(),
            match n {
                200..=299 => PLAIN,
                400..=499 => ACCENT,
                500.. => ALERT,
                _ => LINK,
            },
        ),
        None => ("Pending".into(), LINK),
    }
}

pub(super) fn draw(frame: &mut Frame, app: &App, area: Rect, filtered: &[usize]) {
    if area.is_empty() || filtered.is_empty() {
        return;
    }
    let listen = matches!(app.state, AppState::Listening);
    let selected = if listen {
        app.selected_request_index
    } else {
        app.tunnel_selected_index
    }
    .min(filtered.len() - 1);
    let expanded = (!listen)
        .then(|| &app.tunnel_requests[filtered[selected]])
        .filter(|r| app.tunnel_expanded_request_id.as_deref() == Some(r.request_id.as_str()));
    let mut table = area;
    if let Some(request) = expanded {
        if app.split_open() && area.width >= 116 && area.height >= 10 {
            let pane_width = (area.width / 2 - 14).min(88);
            table.width -= pane_width + 6;
            let pane = Rect::new(area.right() - pane_width, area.y, pane_width, area.height);
            inspector::draw(frame, app, pane, filtered, request);
        } else {
            let height = area.height.saturating_sub(3).min(7);
            table.height -= height;
            preview(
                frame,
                Rect::new(area.x, table.bottom(), area.width, height),
                request,
            );
        }
    }
    let columns = Columns::new(usize::from(table.width), table.width != area.width);
    let header = u16::from(table.height >= 2);
    if header > 0 {
        columns.header(frame, row(table, 0));
    }
    let capacity = usize::from(table.height - header);
    let start = selected.saturating_sub(capacity - 1);
    let visible = &filtered[start..(start + capacity).min(filtered.len())];
    let ids = if columns.id.is_some() {
        labels(visible.iter().map(|&i| {
            if listen {
                (app.listening_requests[i].id.as_str(), false)
            } else {
                let r = &app.tunnel_requests[i];
                (r.request_id.as_str(), r.pinned)
            }
        }))
    } else {
        Vec::new()
    };
    for (j, &i) in visible.iter().enumerate() {
        let focus = selected == start + j && (listen || !app.tunnel_selection_lost);
        columns.request(
            frame,
            row(table, header + j as u16),
            app,
            i,
            ids.get(j).map(String::as_str),
            focus,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ambiguous_short_ids_have_distinct_visible_labels() {
        let labels = labels(
            [
                ("req-abc-001", false),
                ("req-xyz-001", false),
                ("req-bcd-001", true),
            ]
            .into_iter(),
        );
        assert_eq!(labels[0], "req-abc…");
        assert_eq!(labels[1], "req-xyz…");
        assert!(labels[2].starts_with('*'));
        assert!(labels.iter().all(|l| Line::from(l.as_str()).width() <= 9));
    }
}
