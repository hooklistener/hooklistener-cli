mod controls;
use controls::*;
mod history;
mod inspector;
mod live;
use crate::app::{App, AppState, FeedbackKind, TunnelRequest};
use crate::models::{header_value, tunnel_request_source};
use crate::syntax::JsonHighlighter;
use crate::text::{input, middle};
use crate::theme as colors;
use ratatui::{
    prelude::*,
    widgets::{Block, Borders, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState, Wrap},
};
use unicode_width::UnicodeWidthStr;

const PLAIN: Style = Style::new();
const BOLD: Style = PLAIN.add_modifier(Modifier::BOLD);
const DIM: Style = PLAIN.add_modifier(Modifier::DIM);
const ACCENT: Style = BOLD.fg(colors::ACCENT);
const ALERT: Style = BOLD.fg(colors::ERROR);
const LINK: Style = PLAIN.fg(colors::INFO);

fn row(area: Rect, index: u16) -> Rect {
    Rect::new(
        area.x,
        area.y.saturating_add(index),
        area.width,
        u16::from(index < area.height),
    )
}

fn put(frame: &mut Frame, line: Rect, offset: usize, text: &str, style: Style) {
    let width = usize::from(line.width);
    if line.height > 0 && offset < width {
        frame
            .buffer_mut()
            .set_stringn(line.x + offset as u16, line.y, text, width - offset, style);
    }
}

fn put_right(frame: &mut Frame, line: Rect, text: &str, style: Style) {
    put(
        frame,
        line,
        usize::from(line.width).saturating_sub(text.width()),
        text,
        style,
    );
}

pub fn too_small(width: u16, height: u16) -> bool {
    width < 40 || height < 12
}

pub fn draw(frame: &mut Frame, app: &App) {
    app.logo_visible.set(false);
    let area = frame.area();
    if too_small(area.width, area.height) {
        let context = match app.state {
            AppState::Tunneling => format!("Tunnel ({})", app.tunnel_requests.len()),
            AppState::Listening => format!("Listen ({})", app.listening_requests.len()),
            _ => "hooklistener".into(),
        };
        let text = if area.width < 16 {
            "40×12".to_owned()
        } else {
            format!("Resize to 40×12\nCtrl+C Quit\n{context}")
        };
        frame.render_widget(Paragraph::new(text).alignment(Alignment::Center), area);
        return;
    }
    let footer_height = if app.available_update.is_some() { 2 } else { 1 };
    let live = matches!(app.state, AppState::Tunneling | AppState::Listening);
    let margin = if live && area.width >= 60 { 2 } else { 1 };
    let top = if live && (area.width < 60 || area.height < 16) {
        0
    } else {
        1
    };
    let main = Rect::new(
        margin,
        top,
        area.width - margin * 2,
        area.height - top - footer_height - u16::from(!live),
    );
    let footer = Rect::new(margin, main.bottom(), main.width, footer_height);

    // Draw main content
    match &app.state {
        AppState::ShowRequestDetail => draw_request_detail(frame, app, main),
        AppState::InputForwardUrl => draw_forward_url_input(frame, app, main),
        AppState::ForwardingRequest => draw_forwarding(frame, app, main),
        AppState::ForwardResult => draw_document(frame, app, main),
        AppState::Listening | AppState::Tunneling => {
            if app.tunnel_actions_open {
                let height = if main.height >= 20 && main.width >= 72 {
                    11
                } else {
                    main.height
                };
                let start = main.height - height;
                if start > 0 {
                    live::draw(
                        frame,
                        app,
                        Rect {
                            height: start,
                            ..main
                        },
                    );
                }
                draw_tunnel_actions(
                    frame,
                    app,
                    Rect {
                        y: main.y + start,
                        height,
                        ..main
                    },
                );
            } else {
                live::draw(frame, app, main);
            }
        }
        AppState::ExportMenu => draw_export_menu(frame, app, main),
        AppState::Error { message, hint } => draw_error(frame, app, message, hint.as_deref(), main),
    }

    if app.help_open {
        draw_help(frame, app, main);
    }

    if app.available_update.is_some() {
        draw_update_warning(frame, app, row(footer, 0));
    }
    draw_status_bar(frame, app, row(footer, footer_height - 1));

    if app.monochrome {
        for cell in &mut frame.buffer_mut().content {
            cell.fg = Color::Reset;
            cell.bg = Color::Reset;
            cell.underline_color = Color::Reset;
        }
    }
}

fn feedback_color(kind: FeedbackKind) -> Color {
    match kind {
        FeedbackKind::Success => colors::SUCCESS,
        FeedbackKind::Info => colors::INFO,
        FeedbackKind::Warning => colors::WARNING,
        FeedbackKind::Error => colors::ERROR,
    }
}

fn feedback_label(kind: FeedbackKind) -> &'static str {
    match kind {
        FeedbackKind::Success => "OK",
        FeedbackKind::Info => "INFO",
        FeedbackKind::Warning => "WARN",
        FeedbackKind::Error => "ERR",
    }
}

fn draw_update_warning(frame: &mut Frame, app: &App, area: Rect) {
    let Some(new_version) = app.available_update.as_deref() else {
        return;
    };
    let text = format!(
        "[{}] UPDATE AVAILABLE   {} → {}   Run `hooklistener update`",
        feedback_label(FeedbackKind::Warning),
        env!("CARGO_PKG_VERSION"),
        new_version
    );
    let width = usize::from(area.width);
    let text = if text.width() <= width {
        text
    } else {
        format!(
            "Update {} · hooklistener update",
            middle(new_version, width.saturating_sub(28))
        )
    };
    let warning = Paragraph::new(Line::from(Span::styled(
        text,
        Style::default()
            .fg(feedback_color(FeedbackKind::Warning))
            .add_modifier(Modifier::BOLD),
    )));

    frame.render_widget(warning, area);
}

fn display_target(target: &str, width: usize) -> String {
    if target.width() <= width {
        return target.to_owned();
    }
    let Some((scheme, rest)) = target.split_once("://") else {
        return middle(target, width);
    };
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    let mut host = format!("{scheme}://{authority}");
    if host.width() + 2 > width && scheme == "http" {
        host = authority.to_owned();
    }
    if path.is_empty() || host.width() + 2 > width {
        return middle(&host, width);
    }
    format!("{host}/{}", middle(path, width - host.width() - 1))
}

fn draw_search_bar(frame: &mut Frame, app: &App, area: Rect) {
    let width = usize::from(area.width).saturating_sub(2);
    let text = if app.search_active {
        input(&app.search_query, width)
    } else {
        middle(&app.search_query, width)
    };
    put(frame, area, 0, "/", ACCENT);
    put(frame, area, 2, &text, PLAIN);
}

fn format_body_size(size: Option<u64>) -> String {
    let Some(bytes) = size else {
        return "--".to_string();
    };
    if bytes < 1024 {
        format!("{}b", bytes)
    } else if bytes < 1024 * 1024 {
        format!("{:.1}kb", bytes as f64 / 1024.0)
    } else {
        format!("{:.1}mb", bytes as f64 / (1024.0 * 1024.0))
    }
}

fn request_duration_color(duration: Option<u64>) -> Color {
    match duration {
        Some(0..=99) => colors::MUTED,
        Some(100..=999) => colors::SECONDARY,
        Some(_) => colors::WARNING,
        None => colors::WARNING,
    }
}

fn compact_tunnel_request_id(request_id: &str) -> String {
    let compact = middle(request_id, 8);
    if compact.is_empty() {
        "--".to_string()
    } else {
        compact
    }
}

fn tunnel_request_id_display(request: &TunnelRequest) -> String {
    let request_id = compact_tunnel_request_id(&request.request_id);
    if request.pinned {
        format!("*{}", request_id)
    } else {
        request_id
    }
}

fn compact_content_type(headers: &std::collections::HashMap<String, String>) -> Option<String> {
    header_value(headers, "content-type")
        .and_then(|value| value.split(';').next())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| middle(value, 34))
}

fn format_header_count(count: usize) -> String {
    if count == 1 {
        "1 header".to_string()
    } else {
        format!("{} headers", count)
    }
}

fn tunnel_metadata_summary(
    headers: Option<&std::collections::HashMap<String, String>>,
    body: Option<u64>,
) -> String {
    let header_count = headers.map_or(0, std::collections::HashMap::len);
    let content_type = headers
        .and_then(compact_content_type)
        .unwrap_or_else(|| "--".to_string());

    let media = match content_type.as_str() {
        "application/json" => "JSON",
        "text/plain" => "text",
        "text/html" => "HTML",
        other => other,
    };
    format!(
        "{} · {media} · {}",
        format_header_count(header_count),
        format_body_size(body)
    )
}

fn tunnel_response_metadata_summary(request: &TunnelRequest) -> String {
    if let Some(error) = &request.error {
        return format!("error {}", middle(error, 120));
    }

    if request.status.is_none()
        && request.response_headers.is_none()
        && request.response_body.as_deref().is_none_or(str::is_empty)
    {
        return "pending".to_string();
    }

    let summary = tunnel_metadata_summary(
        request.response_headers.as_ref(),
        request.response_body_size,
    );
    match request.last_replay {
        Some(outcome) => format!(
            "Replay {} in {}ms · {} | {summary}",
            outcome.status,
            outcome.duration_ms,
            outcome.body_comparison()
        ),
        None => summary,
    }
}

/// Format a bounded prefix. The inline and split previews can each be as
/// short as one line, where a bare opening brace would hide the actual data.
fn preview_body_lines(prefix: &str, rows: usize) -> (Vec<Line<'static>>, bool) {
    if rows == 0 || prefix.is_empty() {
        return (Vec::new(), !prefix.is_empty());
    }
    let mut lines = JsonHighlighter::highlight_json(prefix);
    let compact = rows <= 2 && lines.len() > rows && prefix.trim_start().starts_with(['{', '[']);
    if compact {
        lines.retain(|line| {
            line.spans
                .iter()
                .any(|span| !matches!(span.content.trim(), "" | "{" | "}" | "[" | "]" | ","))
        });
        if lines.is_empty() {
            return (
                vec![Line::from(prefix.split_whitespace().collect::<String>())],
                false,
            );
        }
    }
    let more = lines.len() > rows;
    lines.truncate(rows);
    if compact {
        for line in &mut lines {
            if line
                .spans
                .first()
                .is_some_and(|s| s.content.trim().is_empty())
            {
                line.spans.remove(0);
            }
        }
        if let Some(last) = lines.last_mut() {
            if last.spans.last().is_some_and(|s| s.content == ",") {
                last.spans.pop();
            }
            if more {
                last.spans.push(Span::styled(" …", DIM));
            }
        }
    }
    (lines, more)
}

fn tunnel_test_curl(subdomain: Option<&str>) -> Option<String> {
    subdomain
        .filter(|subdomain| !subdomain.is_empty())
        .map(|subdomain| format!("curl -i https://{}/test", subdomain.trim_end_matches('/')))
}

fn logo_frame_lines(app: &App, content_area: Rect, following_lines: usize) -> Vec<Line<'static>> {
    let first_frame;
    let frame = if let Some(frame) = app.logo_frame.as_deref() {
        frame
    } else {
        if usize::from(content_area.width) < crate::logo::TUI_COLS
            || usize::from(content_area.height) <= crate::logo::TUI_ROWS + following_lines
        {
            return Vec::new();
        }
        first_frame = crate::logo::animation_frame(std::time::Duration::ZERO);
        &first_frame
    };

    let frame_lines = frame.lines().collect::<Vec<_>>();
    let max_width = frame_lines
        .iter()
        .map(|line| line.chars().count())
        .max()
        .unwrap_or(0);
    let content_width = content_area.width as usize;
    let content_height = content_area.height as usize;
    let required_height = frame_lines.len() + following_lines + 1;

    if frame_lines.is_empty() || max_width > content_width || required_height > content_height {
        return Vec::new();
    }

    app.logo_visible
        .set(!app.help_open && !app.tunnel_actions_open);
    let top_padding = content_height.saturating_sub(required_height) / 2;
    let mut lines = std::iter::repeat_with(|| Line::from(""))
        .take(top_padding)
        .chain(frame_lines.into_iter().map(|line| {
            Line::from(Span::styled(
                line.to_string(),
                Style::default().fg(colors::ACCENT),
            ))
        }))
        .collect::<Vec<_>>();
    lines.push(Line::from(""));
    lines
}

fn draw_request_detail(frame: &mut Frame, app: &App, area: Rect) {
    inspector::detail(frame, app, area);
}

fn draw_document(frame: &mut Frame, app: &App, area: Rect) {
    let doc = app.document(usize::from(area.width.saturating_sub(2)));
    let warning = app
        .history_warning
        .then(|| format!("{} events skipped · ! in list", app.skipped_events));
    render_scrollable_lines(
        frame,
        &doc.lines,
        app.detail_scroll,
        &doc.title,
        warning,
        doc.color,
        area,
    );
}

#[cfg(test)]
fn format_header_lines(headers: &[(&String, &String)], width: usize) -> Vec<Line<'static>> {
    headers
        .iter()
        .flat_map(|(k, v)| {
            crate::detail::field_lines(
                Line::from((*k).clone()),
                Line::from((*v).clone()),
                width,
                28,
            )
        })
        .collect()
}

fn render_scrollable_lines(
    frame: &mut Frame,
    lines: &[Line<'static>],
    scroll_offset: usize,
    title: &str,
    bottom: Option<String>,
    border_color: Color,
    area: Rect,
) {
    let total_lines = lines.len();
    let visible_capacity = area.height.saturating_sub(2) as usize;
    let viewport_lines = visible_capacity.max(1);
    let max_scroll = total_lines.saturating_sub(viewport_lines);
    let start_line = scroll_offset.min(max_scroll);
    let end_line = (start_line + visible_capacity).min(total_lines);
    let visible_lines = if visible_capacity == 0 {
        Vec::new()
    } else {
        lines[start_line..end_line].to_vec()
    };

    let width = usize::from(area.width.saturating_sub(4));
    let block_title = if total_lines > viewport_lines {
        let numbers = format!("{}-{}/{}", start_line + 1, end_line, total_lines);
        let full = format!("{title} (lines {numbers})");
        if full.width() <= width {
            full
        } else {
            let short = middle(title, width.saturating_sub(numbers.width() + 1));
            format!("{short} {numbers}")
        }
    } else {
        middle(title, width)
    };

    let mut block = Block::bordered()
        .title(format!(" {block_title} "))
        .border_style(Style::default().fg(border_color));
    if let Some(bottom) = bottom {
        block = block.title_bottom(format!(" {} ", middle(&bottom, width)));
    }
    let body = Paragraph::new(visible_lines).block(block);
    frame.render_widget(body, area);

    if total_lines > viewport_lines && area.height > 2 {
        let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .begin_symbol(None)
            .end_symbol(None)
            .track_style(Style::default().fg(colors::MUTED))
            .thumb_style(Style::default().fg(border_color));
        let mut scrollbar_state = ScrollbarState::new(max_scroll + 1)
            .viewport_content_length(viewport_lines)
            .position(start_line);
        frame.render_stateful_widget(scrollbar, area, &mut scrollbar_state);
    }
}

fn draw_error(frame: &mut Frame, app: &App, error_msg: &str, hint: Option<&str>, area: Rect) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(0), Constraint::Length(3)])
        .split(area);

    let mut lines = vec![Line::from(Span::styled(
        error_msg,
        Style::default()
            .fg(colors::ERROR)
            .add_modifier(Modifier::BOLD),
    ))];

    if let Some(hint_text) = hint {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            format!("HINT    {}", hint_text),
            Style::default().fg(colors::WARNING),
        )));
    }

    if let Some(target) = app.attempted_url() {
        lines.push(Line::from(format!("Target  {target}")));
    }
    let error = Paragraph::new(lines)
        .alignment(Alignment::Center)
        .wrap(Wrap { trim: true })
        .block(
            Block::default()
                .title(" Error ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(colors::ERROR)),
        );

    frame.render_widget(error, chunks[0]);

    let can_retry = app.attempted_url().is_some();
    let mut help_spans = Vec::new();
    if can_retry {
        help_spans.extend([
            Span::styled(
                "r",
                Style::default()
                    .fg(colors::SECONDARY)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(": Retry | ", Style::default().fg(colors::TEXT)),
        ]);
    }
    help_spans.extend([
        Span::styled(
            "b/Esc",
            Style::default()
                .fg(colors::WARNING)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(": Back | ", Style::default().fg(colors::TEXT)),
        Span::styled(
            "q",
            Style::default()
                .fg(colors::ERROR)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(": Quit", Style::default().fg(colors::TEXT)),
    ]);
    let help_text = vec![Line::from(help_spans)];

    let help = Paragraph::new(help_text)
        .alignment(Alignment::Center)
        .block(Block::default().borders(Borders::TOP));

    frame.render_widget(help, chunks[1]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::{Terminal, backend::TestBackend, buffer::Buffer};
    use std::collections::HashMap;
    use std::time::{Duration, Instant};
    use time::UtcDateTime;

    fn render_app_to_buffer(app: &App, width: u16, height: u16) -> Buffer {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).expect("test terminal should be created");

        terminal
            .draw(|frame| draw(frame, app))
            .expect("app should render into test terminal");

        terminal.backend().buffer().clone()
    }

    fn render_app_to_text(app: &App, width: u16, height: u16) -> String {
        let buffer = render_app_to_buffer(app, width, height);
        let area = *buffer.area();
        let mut lines = Vec::with_capacity(area.height as usize);

        for y in area.y..area.y + area.height {
            let mut line = String::new();
            for x in area.x..area.x + area.width {
                line.push_str(buffer.cell((x, y)).expect("cell is inside buffer").symbol());
            }
            lines.push(line.trim_end().to_string());
        }

        lines.join("\n")
    }

    fn apply_detail_search(app: &mut App, query: &str, keep_editor_open: bool) {
        app.handle_key_event(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE))
            .expect("find should open");
        for ch in query.chars() {
            app.handle_key_event(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE))
                .expect("find query should accept text");
        }
        if !keep_editor_open {
            app.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
                .expect("find query should apply");
        }
    }

    fn press(app: &mut App, key: KeyCode) {
        app.handle_key_event(KeyEvent::new(key, KeyModifiers::NONE))
            .unwrap();
    }

    #[test]
    fn nul_bytes_disable_shell_export_without_disabling_http_or_json() {
        let mut app = App::with_config(valid_test_config());
        app.state = AppState::ExportMenu;
        app.listening_target = "http://localhost:3000".into();
        let mut request = make_detail_request();
        request.body = Some("a\0b".into());
        request.content_length = 3;
        assert_eq!(request.replay_body().unwrap(), "a\0b");
        assert!(app.listener_curl(&request).is_err());
        let json: serde_json::Value =
            serde_json::from_str(&App::generate_json_export(&request).unwrap()).unwrap();
        assert_eq!(json["body"], "a\0b");
        app.selected_request = Some(request);
        for (width, height) in [(40, 12), (80, 24)] {
            let frame = render_app_to_text(&app, width, height);
            assert!(
                frame.contains("Off · NUL byte in body") && frame.contains("2 JSON"),
                "{frame}"
            );
            assert!(!frame.contains("1 cURL"), "{frame}");
        }
    }

    #[test]
    fn narrow_empty_views_never_advertise_partial_commands() {
        let mut app = base_tunnel_app();
        app.tunnel_subdomain = Some("orders.example.test".into());
        let short = render_app_to_text(&app, 40, 12);
        assert!(
            short.contains("curl https://orders.example.test/test"),
            "{short}"
        );
        app.tunnel_subdomain = Some("northwind-onboarding-previews.example.test".into());
        let long = render_app_to_text(&app, 40, 12);
        assert!(
            long.contains("C Copy base URL") && !long.contains("curl "),
            "{long}"
        );
    }

    #[test]
    fn narrow_history_keeps_method_route_and_full_id_available() {
        let mut app = base_tunnel_app();
        let id = "9f8e7d6c-5b4a-4c3d-8e2f-1a0b9c8d7e6f";
        for (request_id, tail) in [
            ("9f8e7d6c-5b4a-4c3d-8e2f-1a0b9c8d7e70", "deleted"),
            (id, "created"),
        ] {
            let path = format!("/workspaces/team/orders/{tail}");
            let mut r = tunnel_request_fixture(
                request_id,
                "OPTIONS",
                &path,
                Some(503),
                Some(12_345),
                "::1",
            );
            r.query_string = "region=east&include=items".repeat(12);
            app.push_tunnel_request(r);
        }
        let list = render_app_to_text(&app, 40, 12);
        for text in [
            "OPTIONS",
            "/created",
            "/deleted",
            "503",
            "D details",
            "Q Quit",
        ] {
            assert!(list.contains(text), "{list}");
        }
        press(&mut app, KeyCode::Char('d'));
        app.set_viewport(40, 12);
        let info = render_app_to_text(&app, 40, 12);
        assert!(info.contains(id), "{info}");
        apply_detail_search(&mut app, "Request ID", false);
        assert!(render_app_to_text(&app, 40, 12).contains(id));
    }

    #[test]
    fn end_stays_at_the_last_wrapped_row_on_resize_or_update() {
        let mut app = base_tunnel_app();
        let mut r = tunnel_request_fixture("req", "POST", "/test", Some(503), Some(12345), "::1");
        r.query_string = format!("include={}INFO-END", "a".repeat(3500));
        r.headers
            .insert("z-last".into(), format!("{}HEADER-END", "界".repeat(1700)));
        r.body = Some(format!("{}\nBODY-END", "payload\n".repeat(100)));
        r.response_body = Some(format!("{}\nRESPONSE-END", "denied\n".repeat(100)));
        app.push_tunnel_request(r);
        press(&mut app, KeyCode::Char('d'));
        for target in ["INFO-END", "HEADER-END", "BODY-END", "RESPONSE-END"] {
            app.available_update = None;
            app.set_viewport(80, 24);
            press(&mut app, KeyCode::End);
            for (w, h, banner) in [
                (80, 24, false),
                (40, 12, false),
                (40, 12, true),
                (60, 18, false),
                (120, 36, true),
            ] {
                app.available_update = banner.then(|| "1.99.0".into());
                app.set_viewport(w, h);
                let text = render_app_to_text(&app, w, h);
                let total = app.document(usize::from(w - 4)).lines.len();
                assert!(
                    text.contains(&format!("-{total}/{total}")),
                    "{target} at {w}×{h}: {text}"
                );
                assert!(
                    text.replace(['│', '║', '█', ' ', '\n'], "")
                        .contains(target),
                    "{target} at {w}×{h}: {text}"
                );
            }
            press(&mut app, KeyCode::Tab);
        }
    }

    #[test]
    fn resize_hint_and_animation_only_appear_when_relevant() {
        let app = base_tunnel_app();
        for (w, h) in [(1, 1), (3, 2), (39, 24), (120, 11), (40, 12), (80, 24)] {
            let text = render_app_to_text(&app, w, h);
            assert!(!app.logo_visible.get());
            if (16..40).contains(&w) || (w >= 40 && h < 12) {
                assert!(text.contains("Resize to 40×12"));
            }
        }
        render_app_to_text(&app, 120, 60);
        assert!(app.logo_visible.get());
        let app = app_with_tunnel_rows();
        render_app_to_text(&app, 120, 60);
        assert!(!app.logo_visible.get());
    }

    fn render_tunnel_80x24_to_buffer() -> Buffer {
        render_app_to_buffer(&app_with_tunnel_rows(), 80, 24)
    }

    fn render_tunnel_80x24_to_text() -> String {
        render_app_to_text(&app_with_tunnel_rows(), 80, 24)
    }

    fn valid_test_config() -> Config {
        Config {
            access_token: Some("test-token".to_string()),
            token_expires_at: Some(UtcDateTime::now() + time::Duration::hours(1)),
            ..Config::default()
        }
    }

    fn make_tunnel_request(
        status: Option<u16>,
        error: Option<&str>,
        duration_ms: Option<u64>,
    ) -> TunnelRequest {
        let received_at = Instant::now();

        TunnelRequest {
            body_size: None,
            response_body_size: None,
            replay_input: None,
            last_replay: None,
            request_id: "abcdef123456".to_string(),
            method: "GET".to_string(),
            path: "/test".to_string(),
            received_at,
            status,
            captured_at: UtcDateTime::from_unix_timestamp(1735689600).unwrap(),
            duration_ms,
            error: error.map(str::to_string),
            headers: HashMap::new(),
            body: None,
            query_string: String::new(),
            response_headers: None,
            response_body: None,
            pinned: false,
        }
    }

    fn make_detail_request() -> crate::models::WebhookRequest {
        crate::models::WebhookRequest {
            id: "req-visual-0001abcdef".to_string(),
            timestamp: 0,
            remote_addr: "Tunnel".to_string(),
            headers: HashMap::from([
                (
                    "content-type".to_string(),
                    "application/json; charset=utf-8".to_string(),
                ),
                ("user-agent".to_string(), "GitHub-Hookshot/8d49094".to_string()),
                (
                    "x-forwarded-for".to_string(),
                    "172.71.190.83, 10.0.0.42".to_string(),
                ),
                (
                    "x-hub-signature-256".to_string(),
                    format!("sha256={}", "a1b2c3d4e5f6".repeat(8)),
                ),
            ]),
            content_length: 78,
            method: "POST".to_string(),
            url: "/webhooks/github/push?installation_id=1001947732&delivery=1c07ce58-51df-11f1-902c-ae6ef7f4b5d5".to_string(),
            path: Some("/webhooks/github/push".to_string()),
            query_params: HashMap::new(),
            created_at: "2026-05-28T13:40:26.091627790Z".to_string(),
            body_preview: None,
            body: Some(
                r#"{"ref":"refs/heads/main","repository":{"id":1001947732,"name":"hooklistener"}}"#
                    .to_string(),
            ),
        }
    }

    #[test]
    fn listening_history_renders_utc_and_handles_invalid_timestamps() {
        let mut app = App::with_config(valid_test_config());
        app.state = AppState::Listening;
        let mut request = make_detail_request();
        request.created_at = "2026-01-01T01:04:05.987654321+02:30".into();
        app.listening_requests.push_back(request);
        assert!(render_app_to_text(&app, 120, 24).contains("22:34:05"));
        app.listening_requests[0].created_at = "invalid".into();
        assert!(render_app_to_text(&app, 120, 24).contains("--:--:--"));
    }

    fn listening_request_fixture(
        id: &str,
        method: &str,
        path: &str,
        remote_addr: &str,
        content_length: i64,
        headers: &[(&str, &str)],
    ) -> crate::models::WebhookRequest {
        crate::models::WebhookRequest {
            id: id.to_string(),
            timestamp: 0,
            remote_addr: remote_addr.to_string(),
            headers: headers
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect(),
            content_length,
            method: method.to_string(),
            url: path.to_string(),
            path: Some(path.to_string()),
            query_params: HashMap::new(),
            created_at: "2026-05-28T13:40:26Z".to_string(),
            body_preview: None,
            body: None,
        }
    }

    fn base_tunnel_app() -> App {
        let mut app = App::with_config(valid_test_config());
        app.state = AppState::Tunneling;
        app.tunnel_subdomain = Some("plant-07.hook.events".to_string());
        app.tunnel_connected = true;
        app.tunnel_connected_at = Some(Instant::now() - Duration::from_secs(125));
        app.tunnel_target_url = "http://localhost:8080".into();
        app.tunnel_is_static = true;
        app
    }

    fn tunnel_request_fixture(
        request_id: &str,
        method: &str,
        path: &str,
        status: Option<u16>,
        duration_ms: Option<u64>,
        source_ip: &str,
    ) -> TunnelRequest {
        let mut request = make_tunnel_request(status, None, duration_ms);
        request.request_id = request_id.to_string();
        request.method = method.to_string();
        request.path = path.to_string();
        request.headers = HashMap::from([
            ("content-type".to_string(), "application/json".to_string()),
            ("x-forwarded-for".to_string(), source_ip.to_string()),
        ]);
        request.body = Some(
            r#"{"event":"deployment.finished","environment":"production","ok":true}"#.to_string(),
        );
        if let Some(status) = status {
            request.response_headers = Some(HashMap::from([(
                "content-type".to_string(),
                "application/json".to_string(),
            )]));
            request.response_body = Some(format!(r#"{{"status":{},"accepted":true}}"#, status));
        }
        request.body_size = request.body.as_ref().map(|body| body.len() as u64);
        request.response_body_size = request.response_body.as_ref().map(|body| body.len() as u64);
        request
    }

    fn app_with_tunnel_rows() -> App {
        let mut app = base_tunnel_app();
        let fixtures = [
            (
                "req-200-orders",
                "POST",
                "/webhooks/orders",
                Some(200),
                Some(42),
                "198.51.100.10",
            ),
            (
                "req-202-build",
                "PUT",
                "/deployments/prod",
                Some(202),
                Some(318),
                "198.51.100.11",
            ),
            (
                "req-404-user",
                "GET",
                "/webhooks/users/missing",
                Some(404),
                Some(88),
                "203.0.113.24",
            ),
            (
                "req-502-billing",
                "POST",
                "/webhooks/billing/invoice",
                Some(502),
                Some(1_420),
                "203.0.113.91",
            ),
            (
                "req-pending-replay",
                "PATCH",
                "/replay/pending",
                Some(200),
                None,
                "192.0.2.77",
            ),
        ];

        for (request_id, method, path, status, duration_ms, source_ip) in fixtures {
            let request =
                tunnel_request_fixture(request_id, method, path, status, duration_ms, source_ip);
            if let (Some(status), Some(duration_ms)) = (status, duration_ms) {
                app.tunnel_stats.record_response(status, duration_ms);
            }
            app.push_tunnel_request(request);
            app.tunnel_stats.total += 1;
        }

        app.tunnel_selected_index = 3;
        app
    }

    fn invoice_history() -> App {
        let mut a = base_tunnel_app();
        a.set_viewport(120, 32);
        for (i, (method, path, status, ms)) in [
            ("POST", "/webhooks/stripe/invoice.paid", 200, 62),
            ("GET", "/health", 200, 4),
            ("POST", "/webhooks/stripe/invoice.paid", 503, 1202),
            ("POST", "/webhooks/stripe/charge.succeeded", 202, 37),
            ("POST", "/webhooks/stripe/invoice.paid", 503, 1240),
        ]
        .into_iter()
        .enumerate()
        {
            let id = format!("req-{:04}", i + 1);
            let mut r =
                tunnel_request_fixture(&id, method, path, Some(status), Some(ms), "192.0.2.15");
            r.captured_at = UtcDateTime::from_unix_timestamp(1735689600 + i as i64 * 4).unwrap();
            if status == 503 {
                r.response_headers = Some(HashMap::from([
                    ("content-type".into(), "application/json".into()),
                    ("retry-after".into(), "60".into()),
                    ("x-request-id".into(), id.clone()),
                ]));
                r.response_body = Some(format!(
                    r#"{{"error":"billing_queue_unavailable","message":"Invoice queue is full","request_id":"{id}","retry_after":60}}"#
                ));
                r.response_body_size = r.response_body.as_ref().map(|body| body.len() as u64);
            }
            a.tunnel_stats.total += 1;
            a.tunnel_stats.record_response(status, ms);
            a.push_tunnel_request(r);
        }
        press(&mut a, KeyCode::Enter);
        a
    }

    #[test]
    fn tunnel_split_inspector_120x32_snapshot() {
        let a = invoice_history();
        let snapshot = render_app_to_text(&a, 120, 32);
        insta::assert_snapshot!(snapshot);
    }

    #[test]
    fn split_renders_only_the_selected_response_as_traffic_advances() {
        let mut a = invoice_history();
        press(&mut a, KeyCode::Char(']'));
        let text = render_app_to_text(&a, 120, 32);
        assert!(
            text.contains("1202 ms") && text.contains(r#""request_id": "req-0003""#),
            "{text}"
        );
        press(&mut a, KeyCode::Char(']'));
        let text = render_app_to_text(&a, 120, 32);
        assert!(
            text.contains("200 OK") && text.contains("62 ms") && !text.contains("Invoice queue"),
            "{text}"
        );
        let mut next = make_tunnel_request(None, None, None);
        next.request_id = "waiting".into();
        a.push_tunnel_request(next);
        assert!(render_app_to_text(&a, 120, 32).contains("62 ms"));
        press(&mut a, KeyCode::Home);
        press(&mut a, KeyCode::Enter);
        assert!(render_app_to_text(&a, 120, 32).contains("Waiting for the local response"));
        a.update_tunnel_request("waiting", |r| {
            r.status = Some(422);
            r.duration_ms = Some(19);
            r.response_body = Some("Missing customer".into());
        });
        let text = render_app_to_text(&a, 120, 32);
        assert!(
            text.contains("422") && text.contains("Missing customer") && text.contains("19 ms"),
            "{text}"
        );
        a.update_tunnel_request("req-0005", |r| r.response_body = Some("stale".into()));
        assert!(!render_app_to_text(&a, 120, 32).contains("stale"));
    }

    #[test]
    fn short_full_details_keep_status_and_duration_after_resize() {
        let mut a = invoice_history();
        press(&mut a, KeyCode::Char('d'));
        for (w, h) in [(120, 32), (60, 12), (80, 17), (120, 18)] {
            a.set_viewport(w, h);
            let text = render_app_to_text(&a, w, h);
            assert!(text.contains("503") && text.contains("1240 ms"), "{text}");
        }
    }

    #[test]
    fn split_resize_and_overflow_never_hide_the_action_target() {
        let mut a = invoice_history();
        a.monochrome = true;
        a.available_update = Some("1.99.0".into());
        a.history_warning = true;
        a.skipped_events = 4;
        a.update_tunnel_request("req-0005", |r| {
            r.response_body = Some(format!("{}TAIL", "東京🌍\\n".repeat(9000)));
            r.response_headers = Some(
                (0..400)
                    .map(|i| (format!("x-name-{i}"), "🚅".repeat(100)))
                    .collect(),
            );
        });
        for (w, h) in [(120, 20), (119, 32), (40, 12), (144, 36), (120, 32)] {
            a.set_viewport(w, h);
            let buffer = render_app_to_buffer(&a, w, h);
            assert!(
                buffer
                    .content()
                    .iter()
                    .all(|cell| cell.fg == Color::Reset && cell.bg == Color::Reset)
            );
            let text = render_app_to_text(&a, w, h);
            assert!(text.contains("▸") && text.contains("4 skipped"), "{text}");
            assert_eq!(text.contains("│  Same route"), a.split_open(), "{text}");
            assert!(!text.contains("TAIL"));
            if w >= 120 && h >= 32 {
                assert!(
                    text.contains("Raw preview") && text.contains("D Full details"),
                    "{text}"
                );
            }
        }
        press(&mut a, KeyCode::Char('d'));
        press(&mut a, KeyCode::End);
        let full = render_app_to_text(&a, 120, 32);
        assert!(full.contains("TAIL"), "{full}");
    }

    #[test]
    fn live_grid_keeps_sixteen_rows_at_eighty_columns_and_stable_cells_per_tick() {
        let mut a = base_tunnel_app();
        a.set_viewport(80, 24);
        for i in 0..50 {
            a.push_tunnel_request(tunnel_request_fixture(
                &format!("r-{i}"),
                "POST",
                "/check",
                Some(202),
                Some(25),
                "127.0.0.1",
            ));
        }
        let text = render_app_to_text(&a, 80, 24);
        assert_eq!(text.matches("/check").count(), 16, "{text}");
        let before = render_app_to_buffer(&a, 80, 24);
        for r in &mut a.tunnel_requests {
            r.received_at -= Duration::from_secs(30);
        }
        a.tunnel_connected_at = a.tunnel_connected_at.map(|t| t - Duration::from_secs(1));
        let after = render_app_to_buffer(&a, 80, 24);
        let changed = before
            .content()
            .iter()
            .zip(after.content())
            .filter(|(a, b)| a != b)
            .count();
        assert_eq!(changed, 1);
    }

    #[test]
    fn tunnel_actions_menu_snapshot() {
        let mut app = App::with_config(valid_test_config());
        app.state = AppState::Tunneling;
        app.tunnel_subdomain = Some("snap.hook.events".to_string());
        app.tunnel_connected = true;
        app.tunnel_stats.total = 1;
        app.tunnel_stats.record_response(200, 42);

        let mut request = make_tunnel_request(Some(200), None, Some(42));
        request.request_id = "req-snapshot-001".to_string();
        request.method = "POST".to_string();
        request.path = "/webhooks/orders".to_string();
        request.query_string = "source=insta".to_string();
        request
            .headers
            .insert("content-type".to_string(), "application/json".to_string());
        request.body = Some(r#"{"order_id":"ord_123","paid":true}"#.to_string());
        request.response_body = Some(r#"{"ok":true}"#.to_string());
        request.body_size = Some(34);
        request.response_body_size = Some(11);
        app.push_tunnel_request(request);

        app.tunnel_actions_open = true;
        let snapshot = render_app_to_text(&app, 120, 28);

        insta::assert_snapshot!(snapshot);
    }

    #[test]
    fn tunneling_live_requests_80x24_snapshot() {
        let snapshot = render_tunnel_80x24_to_text();

        insta::assert_snapshot!(snapshot);
    }

    #[test]
    fn tunneling_update_warning_80x24_snapshot() {
        let mut app = app_with_tunnel_rows();
        app.available_update = Some("9.9.9".to_string());

        let snapshot = render_app_to_text(&app, 80, 24);

        insta::assert_snapshot!(snapshot);
    }

    #[test]
    fn tunneling_inherits_terminal_background() {
        let buffer = render_tunnel_80x24_to_buffer();

        assert!(buffer.content().iter().all(|cell| cell.bg == Color::Reset));
    }

    #[test]
    fn monochrome_mode_strips_all_rendered_colors() {
        let mut app = app_with_tunnel_rows();
        app.monochrome = true;
        let buffer = render_app_to_buffer(&app, 80, 24);

        assert!(buffer.content().iter().all(|cell| {
            cell.fg == Color::Reset
                && cell.bg == Color::Reset
                && cell.underline_color == Color::Reset
        }));
    }

    #[test]
    fn tunneling_selection_uses_weight_instead_of_background() {
        let buffer = render_tunnel_80x24_to_buffer();
        let selection = buffer
            .content()
            .iter()
            .find(|cell| cell.symbol() == "▸")
            .expect("selected tunnel row should render a caret");

        assert!(selection.modifier.contains(Modifier::BOLD));
    }

    #[test]
    fn tunneling_metrics_remain_complete_at_80_columns() {
        let rendered = render_tunnel_80x24_to_text();

        assert!(rendered.contains("Follow Paused"));
    }

    #[test]
    fn tunneling_source_remains_complete_at_80_columns() {
        let rendered = render_tunnel_80x24_to_text();

        assert!(rendered.contains("198.51.100.11"));
    }

    #[test]
    fn tunneling_shortcuts_remain_complete_at_80_columns() {
        let rendered = render_tunnel_80x24_to_text();

        for action in ["A Menu", "/ Filter", "? Help", "Q Quit"] {
            assert!(rendered.contains(action), "{rendered}");
        }
    }

    #[test]
    fn tunnel_actions_remain_identifiable_at_80_columns() {
        let mut app = app_with_tunnel_rows();
        app.tunnel_actions_open = true;

        let rendered = render_app_to_text(&app, 80, 24);

        assert!(rendered.contains("Copy request URL"));
        assert!(rendered.contains("Replay"));
        assert!(rendered.contains("Esc  Close"));
    }

    #[test]
    fn tunneling_search_active_snapshot() {
        let mut app = app_with_tunnel_rows();
        app.search_active = true;
        app.search_query = "billing".to_string();

        let snapshot = render_app_to_text(&app, 100, 24);

        insta::assert_snapshot!(snapshot);
    }

    #[test]
    fn request_detail_info_tab_snapshot() {
        let mut app = App::with_config(valid_test_config());
        app.state = AppState::ShowRequestDetail;
        app.current_tab = 0;
        app.selected_request = Some(make_detail_request());

        let snapshot = render_app_to_text(&app, 110, 24);

        insta::assert_snapshot!(snapshot);
    }

    #[test]
    fn request_detail_keeps_recovery_controls_at_80_columns() {
        let mut app = App::with_config(valid_test_config());
        app.state = AppState::ShowRequestDetail;
        app.selected_request = Some(make_detail_request());

        let rendered = render_app_to_text(&app, 80, 24);

        assert!(rendered.contains("F Forward"));
        assert!(rendered.contains("B Back"));
        assert!(rendered.contains("Q Quit"));
    }

    #[test]
    fn request_detail_headers_tab_snapshot() {
        let mut app = App::with_config(valid_test_config());
        app.state = AppState::ShowRequestDetail;
        app.current_tab = 1;
        app.selected_request = Some(make_detail_request());

        let snapshot = render_app_to_text(&app, 110, 24);

        insta::assert_snapshot!(snapshot);
    }

    #[test]
    fn request_detail_fuzzy_find_preserves_header_context() {
        let mut app = App::with_config(valid_test_config());
        app.state = AppState::ShowRequestDetail;
        app.current_tab = 1;
        app.selected_request = Some(make_detail_request());
        apply_detail_search(&mut app, "cntyp", false);

        let rendered = render_app_to_text(&app, 110, 24);

        assert!(rendered.contains("Headers (4)"));
        assert!(rendered.contains("content-type"));
        assert!(rendered.contains("user-agent"));
        assert!(rendered.contains("Match 1 of 1"));
        assert!(rendered.contains("fuzzy"));
    }

    #[test]
    fn request_detail_find_visually_distinguishes_matches_and_active_match() {
        let mut app = App::with_config(valid_test_config());
        app.state = AppState::ShowRequestDetail;
        app.current_tab = 1;
        app.selected_request = Some(make_detail_request());
        apply_detail_search(&mut app, "a", false);

        let buffer = render_app_to_buffer(&app, 110, 24);
        let highlighted_cells: Vec<_> = buffer
            .content()
            .iter()
            .filter(|cell| cell.modifier.contains(Modifier::REVERSED))
            .collect();

        assert!(!highlighted_cells.is_empty());
        assert!(
            highlighted_cells
                .iter()
                .any(|cell| cell.modifier.contains(Modifier::UNDERLINED))
        );
        assert!(
            highlighted_cells
                .iter()
                .any(|cell| !cell.modifier.contains(Modifier::UNDERLINED))
        );
    }

    #[test]
    fn moving_between_hits_reuses_wrapped_lines_and_moves_the_underline() {
        let mut app = App::with_config(valid_test_config());
        app.state = AppState::ShowRequestDetail;
        app.current_tab = 2;
        app.set_viewport(40, 12);
        let mut request = make_detail_request();
        request.body = Some(format!("hit one\n{}hit two", "text\n".repeat(60)));
        app.selected_request = Some(request);
        apply_detail_search(&mut app, "hit", false);
        let storage = app.document(36).lines.as_ptr();
        for (key, index, visible) in [('n', 61, "hit two"), ('N', 0, "hit one")] {
            press(&mut app, KeyCode::Char(key));
            assert!(render_app_to_text(&app, 40, 12).contains(visible));
            let doc = app.document(36);
            assert_eq!(storage, doc.lines.as_ptr());
            assert_eq!(doc.active_row, Some(index));
            let underlined = doc
                .lines
                .iter()
                .enumerate()
                .filter(|(_, l)| {
                    l.spans
                        .iter()
                        .any(|s| s.style.add_modifier.contains(Modifier::UNDERLINED))
                })
                .map(|(i, _)| i)
                .collect::<Vec<_>>();
            assert_eq!(underlined, [index]);
        }
    }

    #[test]
    fn request_detail_find_scrolls_to_a_wrapped_header_at_80_columns() {
        let mut app = App::with_config(valid_test_config());
        app.state = AppState::ShowRequestDetail;
        app.current_tab = 1;
        let mut request = make_detail_request();
        request.headers = (0..10)
            .map(|index| (format!("a-header-{index:02}"), "x".repeat(200)))
            .chain([("z-needle".to_string(), "target".to_string())])
            .collect();
        app.selected_request = Some(request);
        app.set_viewport(80, 24);
        apply_detail_search(&mut app, "needle", false);

        let rendered = render_app_to_text(&app, 80, 24);

        assert!(rendered.contains("z-needle"));
    }

    #[test]
    fn request_detail_find_preserves_formatted_body_structure() {
        let mut app = App::with_config(valid_test_config());
        app.state = AppState::ShowRequestDetail;
        app.current_tab = 2;
        app.selected_request = Some(make_detail_request());
        apply_detail_search(&mut app, "rpstry", false);

        let rendered = render_app_to_text(&app, 110, 24);

        assert!(rendered.contains("\"repository\": {"));
        assert!(rendered.contains("\"ref\": \"refs/heads/main\""));
        assert!(rendered.contains("Match 1 of 1"));
    }

    #[test]
    fn request_detail_active_find_uses_status_bar_without_reducing_content() {
        let mut app = App::with_config(valid_test_config());
        app.state = AppState::ShowRequestDetail;
        app.current_tab = 2;
        app.selected_request = Some(make_detail_request());
        apply_detail_search(&mut app, "repo", true);

        let rendered = render_app_to_text(&app, 110, 24);

        assert!(rendered.contains("Find /repo▎"));
        assert!(rendered.contains("Match 1 of 1 (exact) | Enter Done | Esc Cancel"));
        assert!(rendered.contains("\"ref\": \"refs/heads/main\""));
    }

    #[test]
    fn request_detail_find_keeps_navigation_and_clear_controls_at_80_columns() {
        let mut app = App::with_config(valid_test_config());
        app.state = AppState::ShowRequestDetail;
        app.current_tab = 2;
        app.selected_request = Some(make_detail_request());
        apply_detail_search(&mut app, "repo", false);

        let rendered = render_app_to_text(&app, 80, 24);

        assert!(rendered.contains("Match 1 of 1"));
        assert!(rendered.contains("n/N"));
        assert!(rendered.contains("/ Edit"));
        assert!(rendered.contains("Esc Clear"));
    }

    #[test]
    fn request_detail_response_tab_snapshot() {
        let mut app = App::with_config(valid_test_config());
        app.state = AppState::ShowRequestDetail;
        app.current_tab = 3;
        app.selected_request = Some(make_detail_request());
        app.selected_tunnel_response = Some(crate::app::TunnelResponseData {
            status: Some(202),
            headers: HashMap::from([
                ("content-type".to_string(), "application/json".to_string()),
                (
                    "x-request-id".to_string(),
                    "fwd_01hy8gm9vk4r8mwrq27z".to_string(),
                ),
                ("server".to_string(), "local-test-rig".to_string()),
            ]),
            body: Some(
                r#"{"accepted":true,"queue":"webhook-forwarder","attempt":1,"duration_ms":64}"#
                    .to_string(),
            ),
            duration_ms: Some(64),
            error: None,
        });

        let snapshot = render_app_to_text(&app, 110, 28);

        insta::assert_snapshot!(snapshot);
    }

    #[test]
    fn request_detail_find_searches_response_as_one_sequence() {
        let mut app = App::with_config(valid_test_config());
        app.state = AppState::ShowRequestDetail;
        app.current_tab = 3;
        app.selected_request = Some(make_detail_request());
        app.selected_tunnel_response = Some(crate::app::TunnelResponseData {
            status: Some(202),
            headers: HashMap::from([("content-type".to_string(), "application/json".to_string())]),
            body: Some(r#"{"accepted":true,"queue":"webhook-forwarder"}"#.to_string()),
            duration_ms: Some(64),
            error: None,
        });
        apply_detail_search(&mut app, "que", false);

        let rendered = render_app_to_text(&app, 110, 28);

        assert!(rendered.contains("Response Headers (1)"));
        assert!(rendered.contains("\"queue\": \"webhook-forwarder\""));
        assert!(rendered.contains("\"accepted\": true"));
        assert!(rendered.contains("Match 1 of 1"));
    }

    #[test]
    fn listening_empty_state_logo_snapshot() {
        let mut app = App::with_config(valid_test_config());
        app.state = AppState::Listening;
        app.listening_connected = true;
        app.listening_endpoint = "github-webhooks-v7zd".to_string();
        app.listening_target = "http://localhost:3000".to_string();
        app.logo_frame = Some(
            [
                "          **%%%%%%%%%%%%*",
                "       *%%%%%%%%%%%%%%%%%%%%*",
                "    *%%%%%%%%%%%%**      *%%%%",
                "%%%%%%%%%%%%%%%         ***   ",
                "%%%%%%%%%%%%*        %@@@@@%  ",
                "  **************     %@@@@@%  ",
            ]
            .join("\n"),
        );

        let snapshot = render_app_to_text(&app, 120, 18);

        insta::assert_snapshot!(snapshot);
    }

    #[test]
    fn listening_live_requests_80x24_snapshot() {
        let mut app = App::with_config(valid_test_config());
        app.state = AppState::Listening;
        app.listening_connected = true;
        app.listening_endpoint = "orders-prod-v7zd".to_string();
        app.listening_target = "http://localhost:8080/webhook".to_string();
        app.listening_stats.total_requests = 3;
        app.listening_stats.successful_forwards = 2;
        app.listening_stats.failed_forwards = 1;
        app.selected_request_index = 1;
        app.listening_requests = vec![
            listening_request_fixture(
                "req-listen-001",
                "POST",
                "/webhooks/orders",
                "198.51.100.20",
                128,
                &[("content-type", "application/json")],
            ),
            listening_request_fixture(
                "req-listen-002",
                "PATCH",
                "/webhooks/billing/invoice",
                "203.0.113.42",
                512,
                &[
                    ("content-type", "application/json"),
                    ("x-provider", "stripe"),
                ],
            ),
            listening_request_fixture(
                "req-listen-003",
                "GET",
                "/health",
                "192.0.2.9",
                96,
                &[("user-agent", "GitHub-Hookshot")],
            ),
        ]
        .into();

        let snapshot = render_app_to_text(&app, 80, 24);

        insta::assert_snapshot!(snapshot);
    }

    #[test]
    fn listening_update_warning_80x24_snapshot() {
        let mut app = App::with_config(valid_test_config());
        app.state = AppState::Listening;
        app.listening_connected = true;
        app.listening_endpoint = "orders-prod-v7zd".to_string();
        app.listening_target = "http://localhost:8080/webhook".to_string();
        app.available_update = Some("9.9.9".to_string());

        let snapshot = render_app_to_text(&app, 80, 24);

        insta::assert_snapshot!(snapshot);
    }

    #[test]
    fn monochrome_update_warning_keeps_warning_text() {
        let mut app = base_tunnel_app();
        app.available_update = Some("9.9.9".to_string());
        app.monochrome = true;

        let rendered = render_app_to_text(&app, 80, 24);

        assert!(rendered.contains(&format!(
            "[WARN] UPDATE AVAILABLE   {} → 9.9.9   Run `hooklistener update`",
            env!("CARGO_PKG_VERSION")
        )));
    }

    #[test]
    fn update_warning_preserves_status_bar_when_only_one_footer_row_fits() {
        let mut app = base_tunnel_app();
        app.available_update = Some("9.9.9".to_string());

        let rendered = render_app_to_text(&app, 80, 3);

        assert!(rendered.contains("Tunnel (0)"));
    }

    #[test]
    fn listening_view_reports_retained_and_lifetime_counts_after_eviction() {
        let mut app = App::with_config(valid_test_config());
        app.state = AppState::Listening;
        app.listening_connected = true;
        app.listening_stats.total_requests = 2;
        app.listening_requests.push_back(listening_request_fixture(
            "req-listen-002",
            "POST",
            "/webhooks/orders",
            "198.51.100.20",
            128,
            &[],
        ));

        let rendered = render_app_to_text(&app, 80, 24);

        assert!(rendered.contains("Live Requests (1 retained of 2)"));
        assert!(rendered.contains("Listen (1/2)"));
    }

    #[test]
    fn forward_url_input_snapshot() {
        let mut app = App::with_config(valid_test_config());
        app.state = AppState::InputForwardUrl;
        app.selected_request = Some(make_detail_request());
        app.forward_url_input = "http://localhost:8080/github".to_string();

        let snapshot = render_app_to_text(&app, 90, 20);

        insta::assert_snapshot!(snapshot);
    }

    #[test]
    fn invalid_forward_url_has_text_error_at_80_columns() {
        let mut app = App::with_config(valid_test_config());
        app.state = AppState::InputForwardUrl;
        app.selected_request = Some(make_detail_request());
        app.forward_url_input = "ftp://example.com/webhook".to_string();

        let rendered = render_app_to_text(&app, 80, 20);

        assert!(rendered.contains("[ERR] Target scheme must be http or https"));
    }

    #[test]
    fn forwarding_progress_snapshot() {
        let mut app = App::with_config(valid_test_config());
        app.state = AppState::ForwardingRequest;
        app.loading_frame = 3;

        let snapshot = render_app_to_text(&app, 90, 16);

        insta::assert_snapshot!(snapshot);
    }

    #[test]
    fn error_state_snapshot() {
        let mut app = App::with_config(valid_test_config());
        app.state = AppState::Error {
            message: "Tunnel connection failed: upstream returned 503".to_string(),
            hint: Some("Check the local service, then press r to retry".to_string()),
        };
        app.selected_request = Some(make_detail_request());
        app.seed_forward_attempt("http://localhost:3000/webhook");

        let snapshot = render_app_to_text(&app, 90, 18);

        insta::assert_snapshot!(snapshot);
    }

    #[test]
    fn error_recovery_controls_fit_at_80_columns() {
        let mut app = App::with_config(valid_test_config());
        app.state = AppState::Error {
            message: "Forwarding failed".to_string(),
            hint: Some("Check the local service, then retry".to_string()),
        };
        app.selected_request = Some(make_detail_request());
        app.seed_forward_attempt("http://localhost:3000/webhook");

        let rendered = render_app_to_text(&app, 80, 18);

        assert!(rendered.contains("R Retry | B/Esc Back | Q Quit"));
    }

    #[test]
    fn format_body_size_handles_empty_and_large_bodies() {
        assert_eq!(format_body_size(None), "--");
        assert_eq!(format_body_size(Some(0)), "0b");
        assert_eq!(format_body_size(Some(3)), "3b");
        assert_eq!(format_body_size(Some(1536)), "1.5kb");
    }

    #[test]
    fn compact_content_type_trims_parameters() {
        let mut headers = HashMap::new();
        headers.insert(
            "Content-Type".to_string(),
            "application/json; charset=utf-8".to_string(),
        );

        assert_eq!(
            compact_content_type(&headers).as_deref(),
            Some("application/json")
        );
    }

    #[test]
    fn tunnel_metadata_summary_includes_header_type_and_body_size() {
        let mut headers = HashMap::new();
        headers.insert("content-type".to_string(), "text/plain".to_string());

        assert_eq!(
            tunnel_metadata_summary(Some(&headers), Some(5)),
            "1 header · text · 5b"
        );
    }

    #[test]
    fn inline_preview_shows_real_fields_even_on_the_shortest_screen() {
        let mut a = invoice_history();
        for (width, height) in [(40, 12), (60, 18), (80, 24), (119, 32)] {
            a.set_viewport(width, height);
            let text = render_app_to_text(&a, width, height);
            assert!(text.contains("Request · 2 headers · JSON · 68b"), "{text}");
            assert!(text.contains("Response · 3 headers · JSON"), "{text}");
            assert!(
                text.contains("billing_queue_unavailable") && text.contains("production"),
                "{text}"
            );
        }
        a.available_update = Some("1.99.0".into());
        a.set_viewport(40, 12);
        let text = render_app_to_text(&a, 40, 12);
        assert!(text.contains("billing_queue_unavailable"), "{text}");
        a.history_warning = true;
        a.search_query = "status:503".into();
        a.set_viewport(120, 20);
        let text = render_app_to_text(&a, 120, 20);
        assert!(
            a.split_open() && text.contains("billing_queue_unavailable"),
            "{text}"
        );
    }

    #[test]
    fn header_detail_lines_wrap_long_values_to_width() {
        let key = "x-hub-signature-256".to_string();
        let value = format!("sha256={}", "a".repeat(96));
        let headers = vec![(&key, &value)];

        let lines = format_header_lines(&headers, 32);

        assert!(lines.len() > 1);
        assert!(lines.iter().all(|line| line.width() <= 32));
    }

    #[test]
    fn header_detail_lines_use_table_style_columns() {
        let key = "content-type".to_string();
        let value = "application/json".to_string();
        let headers = vec![(&key, &value)];

        let rendered = format_header_lines(&headers, 60)
            .into_iter()
            .map(|line| {
                line.spans
                    .into_iter()
                    .map(|span| span.content.into_owned())
                    .collect::<String>()
            })
            .collect::<Vec<_>>();

        assert!(rendered[0].starts_with("content-type"));
        assert!(rendered[0].contains("application/json"));
        assert!(!rendered[0].contains("content-type:"));
    }

    #[test]
    fn request_detail_info_renders_as_table() {
        let mut app = App::with_config(valid_test_config());
        app.state = AppState::ShowRequestDetail;
        app.current_tab = 0;
        app.selected_request = Some(crate::models::WebhookRequest {
            id: "req-info-table".to_string(),
            timestamp: 0,
            remote_addr: "Tunnel".to_string(),
            headers: HashMap::new(),
            content_length: 42,
            method: "POST".to_string(),
            url: "/webhook".to_string(),
            path: Some("/webhook".to_string()),
            query_params: HashMap::new(),
            created_at: "2026-05-28T13:40:26Z".to_string(),
            body_preview: None,
            body: None,
        });

        let rendered = render_app_to_text(&app, 90, 20);

        assert!(rendered.contains("Method"));
        assert!(rendered.contains("POST"));
        assert!(!rendered.contains("Method:"));
    }

    #[test]
    fn request_detail_body_renders_pretty_json() {
        let mut app = App::with_config(valid_test_config());
        app.state = AppState::ShowRequestDetail;
        app.current_tab = 2;
        app.selected_request = Some(crate::models::WebhookRequest {
            id: "req-pretty-json".to_string(),
            timestamp: 0,
            remote_addr: "Tunnel".to_string(),
            headers: HashMap::new(),
            content_length: 96,
            method: "POST".to_string(),
            url: "/webhook".to_string(),
            path: Some("/webhook".to_string()),
            query_params: HashMap::new(),
            created_at: "2026-05-28T13:40:26Z".to_string(),
            body_preview: None,
            body: Some(
                r#"{"ref":"refs/heads/main","repository":{"id":1001947732,"name":"hooklistener"}}"#
                    .to_string(),
            ),
        });

        let rendered = render_app_to_text(&app, 90, 20);

        assert!(rendered.contains("\"repository\": {"));
        assert!(!rendered.contains(r#"{"ref""#));
    }

    #[test]
    fn preview_body_lines_mark_hidden_fields_without_losing_the_first_value() {
        let body = r#"[{"name":"Ada","ok":true}]"#;
        let (lines, more) = preview_body_lines(body, 1);
        assert!(more);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].to_string(), r#""name": "Ada" …"#);
        let (lines, more) = preview_body_lines(body, 2);
        assert!(!more);
        assert_eq!(lines[1].to_string(), r#""ok": true"#);
        for text in ["{}", "[]", "first\nsecond"] {
            assert_eq!(
                preview_body_lines(text, 1).0[0].to_string(),
                text.lines().next().unwrap()
            );
        }
    }

    #[test]
    fn tunnel_response_metadata_summary_marks_pending_response() {
        assert_eq!(
            tunnel_response_metadata_summary(&make_tunnel_request(None, None, None)),
            "pending"
        );
    }

    #[test]
    fn compact_tunnel_request_id_keeps_distinct_ends() {
        assert_eq!(compact_tunnel_request_id("abcdef123456"), "abcd…456");
        assert_eq!(compact_tunnel_request_id("abc"), "abc");
        assert_eq!(compact_tunnel_request_id(""), "--");
    }

    #[test]
    fn tunnel_request_id_display_marks_pinned_requests() {
        let mut request = make_tunnel_request(Some(200), None, Some(10));

        assert_eq!(tunnel_request_id_display(&request), "abcd…456");

        request.pinned = true;
        assert_eq!(tunnel_request_id_display(&request), "*abcd…456");
    }

    #[test]
    fn status_emphasizes_failures_and_leaves_success_neutral() {
        for (code, failed, label, style) in [
            (Some(204), false, "204", PLAIN),
            (Some(302), false, "302", LINK),
            (Some(404), false, "404", ACCENT),
            (Some(502), false, "502", ALERT),
            (None, true, "Failed", ALERT),
            (None, false, "Pending", LINK),
        ] {
            assert_eq!(history::outcome(code, failed), (label.to_owned(), style));
        }
    }

    #[test]
    fn request_duration_color_marks_slow_requests() {
        assert_eq!(request_duration_color(Some(40)), colors::MUTED);
        assert_eq!(request_duration_color(Some(400)), colors::SECONDARY);
        assert_eq!(request_duration_color(Some(1_400)), colors::WARNING);
        assert_eq!(request_duration_color(None), colors::WARNING);
    }

    #[test]
    fn tunnel_request_source_prefers_direct_client_headers() {
        let mut headers = HashMap::new();
        headers.insert(
            "x-forwarded-for".to_string(),
            "198.51.100.2, 10.0.0.1".to_string(),
        );
        headers.insert("cf-connecting-ip".to_string(), "203.0.113.10".to_string());

        assert_eq!(tunnel_request_source(&headers), "203.0.113.10");
    }

    #[test]
    fn tunnel_request_source_reads_forwarded_for() {
        let mut headers = HashMap::new();
        headers.insert(
            "forwarded".to_string(),
            "for=192.0.2.60;proto=https;by=203.0.113.43".to_string(),
        );

        assert_eq!(tunnel_request_source(&headers), "192.0.2.60");
    }

    #[test]
    fn tunnel_request_path_includes_query_string() {
        let request = TunnelRequest {
            body_size: None,
            response_body_size: None,
            replay_input: None,
            last_replay: None,
            request_id: "req-1".to_string(),
            method: "GET".to_string(),
            path: "/search".to_string(),
            received_at: std::time::Instant::now(),
            status: None,
            captured_at: UtcDateTime::now(),
            duration_ms: None,
            error: None,
            headers: HashMap::new(),
            body: None,
            query_string: "q=test".to_string(),
            response_headers: None,
            response_body: None,
            pinned: false,
        };

        assert_eq!(
            history::path_label(&request.path, &request.query_string, 40),
            "/search?q=test"
        );
    }

    #[test]
    fn tunnel_test_curl_uses_public_tunnel_url() {
        assert_eq!(
            tunnel_test_curl(Some("abc123.hook.events")).as_deref(),
            Some("curl -i https://abc123.hook.events/test")
        );
    }

    #[test]
    fn tunnel_test_curl_is_missing_without_subdomain() {
        assert_eq!(tunnel_test_curl(None), None);
        assert_eq!(tunnel_test_curl(Some("")), None);
    }

    #[test]
    fn logo_frame_lines_render_when_panel_has_room() {
        let mut app = App::with_config(valid_test_config());
        app.logo_frame = Some("AB\nCD".to_string());

        let lines = logo_frame_lines(&app, Rect::new(0, 0, 10, 5), 1);

        assert_eq!(lines.len(), 3);
    }

    #[test]
    fn logo_frame_lines_hide_when_panel_is_too_small() {
        let mut app = App::with_config(valid_test_config());
        app.logo_frame = Some("AB\nCD".to_string());

        assert!(logo_frame_lines(&app, Rect::new(0, 0, 1, 5), 1).is_empty());
        assert!(logo_frame_lines(&app, Rect::new(0, 0, 10, 2), 1).is_empty());
    }
}

#[cfg(test)]
mod audit_findings {
    //! Regression tests for the 2026-09 security audit findings.
    //! Run with: cargo test audit_findings
    use super::*;
    use crate::models::ForwardResponse;
    use ratatui::{Terminal, backend::TestBackend};
    use std::collections::HashMap;

    /// Regression test for finding 2: `draw_forward_result` used to slice the
    /// response body with `&result.body[..500]`, a byte index, so a local
    /// response whose UTF-8 text had a multi-byte character straddling byte
    /// 500 panicked the TUI. Truncation now counts characters.
    #[test]
    fn forward_result_renders_multibyte_bodies_without_panicking() {
        let mut app = App::with_config(Default::default());
        app.state = AppState::ForwardResult;
        app.forward_result = Some(ForwardResponse {
            success: true,
            status_code: Some(200),
            headers: HashMap::new(),
            body: format!("x{}", "é".repeat(300)), // 601 bytes; byte 500 splits an "é"
            error_message: None,
            target_url: "http://localhost:3000".to_string(),
            duration_ms: 12,
        });

        let backend = TestBackend::new(100, 40);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| draw(frame, &app))
            .expect("rendering a forward result must not panic");

        // The entire retained preview should remain scrollable, even beyond 500 characters.
        app.forward_result.as_mut().expect("forward result").body = "é".repeat(600);
        terminal
            .draw(|frame| draw(frame, &app))
            .expect("rendering a truncated multi-byte body must not panic");
        let rendered = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(rendered.contains("Preview"));
        assert_eq!(rendered.matches('é').count(), 600);
    }
}
