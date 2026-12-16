//! One measured, scrollable document for each request tab and forward result.
//! Input, find and rendering all use its visual rows, including wrapped values.
use crate::{
    app::{
        App, AppState, DetailReturnTarget, DetailSearchTarget as Target, detail_match_indices,
        sorted_headers,
    },
    models::{http_outcome, tunnel_request_source},
    syntax::JsonHighlighter,
    theme as colors,
};
use ratatui::prelude::*;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

pub fn info_fields(app: &App) -> Vec<(&'static str, String)> {
    let Some(r) = &app.selected_request else {
        return Vec::new();
    };
    let mut fields = vec![("Request ID", r.id.clone()), ("Method", r.method.clone())];
    if let Some(target) = app.last_forward_url() {
        fields.push(("Replay target", target.to_owned()));
    }
    if app.detail_return_state == Some(DetailReturnTarget::Tunneling) {
        fields.push(("Destination", app.tunnel_target_url.clone()));
    } else if let Some(delivery) = app.detail_delivery() {
        let status = delivery
            .status
            .map(|code| format!("{code} {}", http_outcome(code)))
            .unwrap_or_else(|| "Transport failed".to_owned());
        fields.push(("Delivery", format!("{status} · {}ms", delivery.duration_ms)));
        if let Some(error) = &delivery.error {
            fields.push(("Error", error.clone()));
        }
        fields.push(("Destination", delivery.target.clone()));
    } else if !app.listening_target.is_empty() {
        fields.push(("Delivery", "Pending".into()));
        fields.push(("Destination", app.listening_target.clone()));
    }
    fields.push(("Received", r.created_at.clone()));
    if r.remote_addr != "Tunnel" && !r.remote_addr.is_empty() {
        fields.push(("Remote IP", r.remote_addr.clone()));
    } else {
        fields.push(("Reported source", tunnel_request_source(&r.headers)));
    }
    fields.push(("Content length", format!("{} bytes", r.content_length)));
    fields.push(("URL", r.url.clone()));
    if !r.query_params.is_empty() && !r.url.contains('?') {
        for (k, v) in sorted_headers(&r.query_params) {
            fields.push(("Query", format!("{k} = {v}")));
        }
    }
    fields
}

#[derive(Default)]
pub struct Document {
    pub lines: Vec<Line<'static>>,
    pub title: String,
    pub color: Color,
    pub active_row: Option<usize>,
    width: usize,
    tab: usize,
    id: String,
    source: Option<String>,
    query: String,
    pub(crate) active: Option<Target>,
    // Sorted in the same logical order as the search targets.
    matches: Vec<(Target, std::ops::Range<usize>)>,
}

fn tab(app: &App) -> usize {
    if matches!(app.state, AppState::ForwardResult) {
        4
    } else {
        app.current_tab
    }
}

fn source(app: &App) -> Option<&str> {
    match tab(app) {
        2 => app.selected_body_text(),
        3 => app.selected_tunnel_response.as_ref()?.body.as_deref(),
        4 => Some(&app.forward_result.as_ref()?.body),
        _ => None,
    }
}

impl Document {
    pub fn current(&self, app: &App, width: usize) -> bool {
        self.width == width
            && self.tab == tab(app)
            && self.id == app.selected_request.as_ref().map_or("", |r| r.id.as_str())
            && self.query == app.detail_search_text()
            && self.source.as_deref() == source(app)
    }

    pub fn build(app: &App, width: usize) -> Self {
        let mut doc = Self {
            width,
            tab: tab(app),
            id: app
                .selected_request
                .as_ref()
                .map_or_else(String::new, |r| r.id.clone()),
            source: source(app).map(str::to_owned),
            query: app.detail_search_text().to_owned(),
            color: colors::PRIMARY,
            ..Self::default()
        };
        match doc.tab {
            0 => {
                doc.title = "Request Info".into();
                for (i, (key, value)) in info_fields(app).into_iter().enumerate() {
                    doc.field(app, Target::Info(i), key, &value, 18);
                }
            }
            1 => {
                if let Some(request) = &app.selected_request {
                    doc.title = format!("Headers ({})", request.headers.len());
                    doc.headers(app, &request.headers, Target::RequestHeader);
                }
            }
            2 => {
                if let Some(request) = &app.selected_request {
                    let body = source(app).unwrap_or_default();
                    let json = if body.trim_start().starts_with(['{', '[']) {
                        " JSON"
                    } else {
                        ""
                    };
                    let label = if app.detail_return_state == Some(DetailReturnTarget::Tunneling) {
                        if body.is_empty()
                            && app
                                .detail_tunnel_request()
                                .is_none_or(|r| r.body_size != Some(0))
                        {
                            "Unavailable"
                        } else {
                            "Preview"
                        }
                    } else {
                        request.captured_body().label()
                    };
                    doc.title = format!("Body{json} ({label})");
                    doc.color = if label == "Full" {
                        colors::SUCCESS
                    } else {
                        colors::WARNING
                    };
                    if label == "Unavailable" {
                        doc.note("No body saved. Exact replay requires a complete capture.");
                    } else {
                        doc.body(app, body, Some(Target::RequestBody));
                    }
                }
            }
            3 => {
                if let Some(response) = &app.selected_tunnel_response {
                    let status = response.status_text();
                    let time = response
                        .duration_ms
                        .map(|n| format!("{n}ms"))
                        .unwrap_or_else(|| "--".into());
                    doc.title = format!("Response · {status} · {time}");
                    doc.color = response.status.map(colors::for_http_status).unwrap_or(
                        if response.error.is_some() {
                            colors::ERROR
                        } else {
                            colors::WARNING
                        },
                    );
                    // The pinned heading already shows the outcome. Include these
                    // fields in a find session so matches can be highlighted.
                    if width < 56 || !app.detail_search_text().is_empty() {
                        doc.field(app, Target::ResponseStatus(0), "Status", &status, 12);
                        doc.field(app, Target::ResponseStatus(1), "Duration", &time, 12);
                    }
                    if let Some(error) = &response.error {
                        doc.field(app, Target::ResponseStatus(2), "Error", error, 12);
                    }
                    if !response.headers.is_empty() {
                        doc.note(&format!("Response Headers ({})", response.headers.len()));
                        doc.headers(app, &response.headers, Target::ResponseHeader);
                    }
                    if !response.headers.is_empty() {
                        doc.lines.push(Line::default());
                    }
                    if let Some(body) = response.body.as_deref() {
                        doc.note("Response body · Preview");
                        doc.body(app, body, Some(Target::ResponseBody));
                    } else if response.status.is_some() {
                        doc.note("No response body saved.");
                    } else if response.error.is_none() {
                        doc.note("Waiting for the local response");
                    }
                }
            }
            4 => {
                if let Some(result) = &app.forward_result {
                    doc.title = match result.status_code {
                        Some(code) => {
                            format!("{code} {} · {}ms", http_outcome(code), result.duration_ms)
                        }
                        None => format!("Transport failed · {}ms", result.duration_ms),
                    };
                    doc.color = if result.success {
                        colors::SUCCESS
                    } else if matches!(result.status_code, Some(300..=399)) {
                        colors::WARNING
                    } else {
                        colors::ERROR
                    };
                    doc.note(&result.target_url);
                    if let Some(error) = &result.error_message {
                        doc.note(error);
                        doc.note("Check the handler before retrying. Delivery may have occurred.");
                    }
                    if result.status_code.is_some() {
                        doc.note(&format!("Response Headers ({})", result.headers.len()));
                        doc.headers(app, &result.headers, Target::ResponseHeader);
                        doc.note("Response body · Preview");
                        doc.body(app, &result.body, None);
                    }
                }
            }
            _ => {}
        }
        doc
    }

    fn index_match(&mut self, target: Target, start: usize) {
        if self.query.is_empty() {
            return;
        }
        if let Some(first) = self.lines[start..].iter().position(|line| {
            line.spans
                .iter()
                .any(|span| span.style.add_modifier.contains(Modifier::REVERSED))
        }) {
            self.matches.push((target, start + first..self.lines.len()));
        }
    }

    /// Moving between hits only changes the underline in two logical records.
    /// Keep the formatted and wrapped document intact.
    pub(crate) fn activate(&mut self, active: Option<Target>) {
        self.active_row = None;
        for (target, underline) in [(self.active, false), (active, true)] {
            let Some(target) = target else {
                continue;
            };
            let Ok(i) = self.matches.binary_search_by_key(&target, |(t, _)| *t) else {
                continue;
            };
            let rows = self.matches[i].1.clone();
            if underline {
                self.active_row = Some(rows.start);
            }
            for line in &mut self.lines[rows] {
                for span in &mut line.spans {
                    if span.style.add_modifier.contains(Modifier::REVERSED) {
                        span.style.add_modifier.set(Modifier::UNDERLINED, underline);
                    }
                }
            }
        }
        self.active = active;
    }

    fn note(&mut self, text: &str) {
        self.lines.extend(wrap(
            Line::from(Span::styled(text.to_owned(), Style::default().bold())),
            self.width,
            0,
        ));
    }

    fn field(&mut self, app: &App, target: Target, key: &str, value: &str, preferred: usize) {
        let key = Line::from(Span::styled(key.to_owned(), Style::default().dim()));
        let value = Line::from(Span::styled(
            value.to_owned(),
            Style::default().fg(colors::TEXT),
        ));
        let key = highlight(app, target, key);
        let value = highlight(app, target, value);
        let start = self.lines.len();
        self.lines
            .extend(field_lines(key, value, self.width, preferred));
        self.index_match(target, start);
    }

    fn headers(
        &mut self,
        app: &App,
        headers: &std::collections::HashMap<String, String>,
        target: fn(usize) -> Target,
    ) {
        if headers.is_empty() {
            self.note("(no headers)");
        }
        for (i, (key, value)) in sorted_headers(headers).into_iter().enumerate() {
            self.field(app, target(i), key, value, 28);
        }
    }

    fn body(&mut self, app: &App, text: &str, target: Option<fn(usize) -> Target>) {
        if text.is_empty() {
            self.note("(empty body)");
            return;
        }
        for (index, line) in JsonHighlighter::highlight_json(text)
            .into_iter()
            .enumerate()
        {
            let line = match target {
                Some(target) => highlight(app, target(index), line),
                None => line,
            };
            let start = self.lines.len();
            self.lines.extend(wrap(line, self.width, 2));
            if let Some(target) = target {
                self.index_match(target(index), start);
            }
        }
    }
}

pub(crate) fn field_lines(
    key: Line<'static>,
    value: Line<'static>,
    width: usize,
    preferred: usize,
) -> Vec<Line<'static>> {
    let key_width = preferred.min(width / 3);
    if width < 24 || (value.width() <= width && value.width() + key_width + 2 > width) {
        let mut lines = wrap(key, width, 0);
        lines.extend(wrap(value, width, 0));
        return lines;
    }
    let value_width = width - key_width - 2;
    let mut left = wrap(key, key_width, 0);
    let right = wrap(value, value_width, 0);
    left.resize_with(left.len().max(right.len()), Line::default);
    for (line, value) in left.iter_mut().zip(right) {
        line.spans.push(Span::raw(
            " ".repeat((key_width + 2).saturating_sub(line.width())),
        ));
        line.spans.extend(value.spans);
    }
    left
}

fn highlight(app: &App, target: Target, line: Line<'static>) -> Line<'static> {
    if matches!(app.state, AppState::ForwardResult)
        || app.detail_search_matches().binary_search(&target).is_err()
    {
        return line;
    }
    let text = line
        .spans
        .iter()
        .map(|s| s.content.as_ref())
        .collect::<String>();
    let indices = detail_match_indices(
        &text,
        app.detail_search_text(),
        app.detail_search_is_fuzzy(),
    );
    let mut spans = Vec::new();
    let mut pos = 0;
    let mut matched = indices.into_iter().peekable();
    for span in line.spans {
        for g in span.content.graphemes(true) {
            let mut style = span.style;
            pos += g.chars().count();
            if matched.peek().is_some_and(|&index| index < pos) {
                style = style.reversed();
                while matched.peek().is_some_and(|&index| index < pos) {
                    matched.next();
                }
            }
            append(&mut spans, g, style);
        }
    }
    Line::from(spans)
}

fn append(spans: &mut Vec<Span<'static>>, cluster: &str, style: Style) {
    if let Some(last) = spans.last_mut()
        && last.style == style
    {
        last.content.to_mut().push_str(cluster);
    } else {
        spans.push(Span::styled(cluster.to_owned(), style));
    }
}

pub(crate) fn wrap(line: Line<'static>, width: usize, indent: usize) -> Vec<Line<'static>> {
    let width = width.max(1);
    if line.width() <= width {
        return vec![line];
    }
    let mut lines = Vec::new();
    let mut spans = Vec::new();
    let mut cells = 0;
    for span in line.spans {
        for cluster in span.content.graphemes(true) {
            let size = cluster.width();
            if cells > 0 && cells + size > width {
                lines.push(Line::from(std::mem::take(&mut spans)));
                cells = indent.min(width.saturating_sub(size));
                if cells > 0 {
                    spans.push(Span::raw(" ".repeat(cells)));
                }
            }
            append(&mut spans, cluster, span.style);
            cells += size;
        }
    }
    lines.push(Line::from(spans));
    lines
}
