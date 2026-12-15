use super::*;
use crate::{app::DetailReturnTarget, target_policy::TargetPolicy};
use ratatui::widgets::Clear;

fn popup(frame: &mut Frame, area: Rect, title: &str, lines: Vec<Line<'static>>) {
    let desired = lines
        .iter()
        .map(Line::width)
        .max()
        .unwrap_or_default()
        .max(title.width())
        + 6;
    let width = desired.min(usize::from(area.width)) as u16;
    let height = (lines.len() + 2).min(usize::from(area.height)) as u16;
    let bounds = Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    );
    frame.render_widget(Clear, bounds);
    let block = Block::bordered()
        .title(title.to_string())
        .border_style(Style::default().fg(colors::PRIMARY));
    frame.render_widget(Paragraph::new(lines).block(block), bounds);
}

pub(super) fn draw_tunnel_actions(frame: &mut Frame, app: &App, area: Rect) {
    frame.render_widget(Clear, area);
    let width = usize::from(area.width);
    let columns = if width >= 72 { 2 } else { 1 };
    let short = area.height < 11;
    let selected = app
        .visible_tunnel_request_indices()
        .get(app.tunnel_selected_index)
        .and_then(|&i| app.tunnel_requests.get(i));
    let missing = selected.is_none().then_some("no selection");
    let no_base = app
        .tunnel_subdomain
        .as_deref()
        .is_none_or(|s| s.trim().is_empty())
        .then_some("URL pending");
    let replay = missing.or_else(|| {
        if app.tunnel_replay_in_progress {
            Some("in progress")
        } else if selected.is_none_or(|r| r.replay_input.is_none()) {
            Some("no exact input")
        } else {
            None
        }
    });
    let pinned = selected.is_some_and(|r| r.pinned);
    let y = u16::from(!short);
    if y > 0 {
        put(frame, row(area, 0), 0, &"─".repeat(width), DIM);
    }
    let heading = row(area, y);
    put(frame, heading, 0, "Actions", BOLD);
    if let Some(r) = selected {
        let id = tunnel_request_id_display(r);
        put(frame, heading, 9, &id, ACCENT);
        let (code, style) = history::outcome(r.status, r.error.is_some());
        put_right(frame, heading, &code, style);
        let x = if columns == 1 { 0 } else { 21 };
        let method = middle(&r.method, 10);
        let route = history::path_label(
            &r.path,
            &r.query_string,
            width.saturating_sub(x + method.width() + if columns == 2 { 11 } else { 1 }),
        );
        put(
            frame,
            row(area, y + u16::from(columns == 1)),
            x,
            &format!("{method} {route}"),
            PLAIN,
        );
    } else {
        put(frame, heading, 9, "No request selected", DIM);
    }
    let choices = [
        ("D", "Details", missing),
        ("R", "Replay", replay),
        (
            "P",
            if pinned {
                "Unpin request"
            } else {
                "Pin in recent history"
            },
            missing,
        ),
        (
            "Tab",
            if app.tunnel_pinned_only {
                "View all requests"
            } else {
                "View pinned only"
            },
            None,
        ),
        ("U", "Copy request URL", missing.or(no_base)),
        ("I", "Copy request ID", missing),
        ("C", "Copy base URL", no_base),
        ("Ctrl+R", "Reconnect tunnel", None),
    ];
    let gap = if columns == 2 && !short { 2 } else { 1 };
    let start = y + 2;
    let col_width = width / columns;
    for (i, (key, action, disabled)) in choices.into_iter().enumerate() {
        let x = if columns == 2 && i >= 4 {
            col_width + 1
        } else {
            0
        };
        let line = row(area, start + (i % (8 / columns)) as u16 * gap);
        let text = match disabled {
            Some(reason) if action == "Replay" => format!("Replay Off · {reason}"),
            Some(_) => format!("{action} · off"),
            None => action.to_owned(),
        };
        put(
            frame,
            line,
            x,
            key,
            if disabled.is_some() { DIM } else { BOLD },
        );
        put(
            frame,
            line,
            x + 8,
            &middle(&text, col_width.saturating_sub(9)),
            if disabled.is_some() { DIM } else { PLAIN },
        );
    }
}

pub(super) fn draw_export_menu(frame: &mut Frame, app: &App, area: Rect) {
    draw_request_detail(frame, app, area);
    let Some(r) = &app.selected_request else {
        return;
    };
    let body = r.curl_body();
    let target = app.export_url(r);
    let curl = match (body, &target) {
        (Err(reason), _) => format!("Off · {reason}"),
        (_, Err(_)) => "Off · no valid target".to_owned(),
        (Ok(_), Ok(_)) => "Copy cURL command".to_owned(),
    };
    let mut lines = vec![
        Line::from(format!(" 1/c   {curl}")),
        Line::from(format!(" 2/j   JSON · {} body", r.captured_body().label())),
    ];
    if body.is_ok()
        && let Ok(url) = target
    {
        lines.push(Line::from(format!(
            " → {}",
            display_target(
                url.as_str(),
                usize::from(area.width.saturating_sub(6)).min(64)
            )
        )));
    }
    lines.push(Line::from(" Esc   Cancel"));
    popup(frame, area, " Export request ", lines);
}

pub(super) fn draw_forward_url_input(frame: &mut Frame, app: &App, area: Rect) {
    let area = area.inner(Margin::new(1, 0));
    let width = usize::from(area.width);
    put(frame, row(area, 0), 0, "Forward", BOLD);
    if let Some(r) = &app.selected_request {
        put_right(frame, row(area, 0), &middle(&r.id, width - 10), DIM);
        put(
            frame,
            row(area, 1),
            0,
            &middle(&format!("{} {}", r.method, r.url), width),
            PLAIN,
        );
    }
    let raw = &app.forward_url_input;
    let displayed = input(raw, width);
    let validation = TargetPolicy::validate_manual(raw);
    let field_y = if area.height >= 12 { 4 } else { 3 };
    put(frame, row(area, field_y), 0, "Destination URL", BOLD);
    let editor = row(area, field_y + 1);
    put(frame, editor, 0, &displayed, PLAIN);
    let mut invalid = None;
    let (message, style) = if let Some(feedback) = &app.status_message {
        (
            format!("[{}] {}", feedback_label(feedback.kind), feedback.message),
            Style::new().fg(feedback_color(feedback.kind)),
        )
    } else if raw.is_empty() {
        ("Enter a loopback URL and a path.".to_owned(), DIM)
    } else if let Err(error) = validation {
        let message = match error.code() {
            "target_query_forbidden" => {
                invalid = Some('?');
                "Remove the query string."
            }
            "target_fragment_forbidden" => {
                invalid = Some('#');
                "Remove the fragment."
            }
            "target_non_loopback_requires_scope" => "Use a loopback address.",
            _ => error.message(),
        };
        (format!("[ERR] {message}"), ALERT)
    } else {
        (
            "URL format OK. DNS and loopback checked on send.".to_owned(),
            DIM,
        )
    };
    if let Some(mark) = invalid
        && let Some((head, tail)) = displayed.split_once(mark)
    {
        let start = head.width();
        let body = tail.trim_end_matches('▎');
        put(
            frame,
            editor,
            start,
            &format!("{mark}{body}"),
            ALERT.underlined(),
        );
    }
    put(
        frame,
        editor,
        displayed.width().saturating_sub(1),
        "▎",
        ACCENT,
    );
    let y = field_y + if area.height >= 10 { 3 } else { 2 };
    let remaining = area.height.saturating_sub(y);
    let example = (raw.is_empty() || style == ALERT) && remaining >= 3;
    let text_area = Rect::new(
        area.x,
        area.y + y,
        area.width,
        remaining - u16::from(example),
    );
    frame.render_widget(
        Paragraph::new(message)
            .style(style)
            .wrap(Wrap { trim: true }),
        text_area,
    );
    if example {
        let y = (y + 3).min(area.height - 1);
        let sample = "http://localhost:3000/orders";
        if width >= sample.len() + 10 {
            put(frame, row(area, y), 0, "Example", DIM);
            put(frame, row(area, y), 10, sample, LINK);
        } else {
            put(frame, row(area, y), 0, sample, LINK);
        }
    }
}

pub(super) fn draw_forwarding(frame: &mut Frame, app: &App, area: Rect) {
    let spinner = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧"][app.loading_frame % 8];
    let mut lines = vec![Line::from(format!(" {spinner} Forwarding request…")).bold()];
    if let Some(url) = app.attempted_url() {
        lines.push(Line::from(display_target(
            url,
            usize::from(area.width.saturating_sub(2)),
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from("Leaving cannot undo a delivery."));
    popup(frame, area, " Sending ", lines);
}

fn auth_label(app: &App) -> &'static str {
    if app.guest_route_id.is_some() {
        "Guest"
    } else if crate::credentials::env_access_token().is_some() {
        "Token set"
    } else if app.config.access_token.is_some() && app.config.is_token_valid() {
        "Signed in"
    } else {
        "Signed out"
    }
}

pub(super) fn draw_help(frame: &mut Frame, app: &App, area: Rect) {
    let mut lines = vec![
        "↑↓ j/k   Select or scroll",
        "PgUp/Dn  Page through rows",
        "Home/End First or last row",
        "/        Filter list or find in tab",
        "Enter    Apply   Esc Cancel/clear",
        "n / N    Next / previous match",
        "Tab ← →  Switch detail tabs",
        "B / Esc  Back from details",
    ];
    if matches!(app.state, AppState::Tunneling)
        || app.detail_return_state == Some(DetailReturnTarget::Tunneling)
    {
        lines.extend([
            "Home     Follow latest",
            "Enter    Expand / collapse",
            "         Split at 120×20 or larger",
            "← →      Switch split tabs",
            "[ ]      Newer / older same route",
            "         Match method and path",
            "Esc      Close preview",
            "D / A    Details / actions",
            "P / Tab  Pin / show pins",
            "Pins expire at 500 rows or 128 MiB.",
            "R        Replay saved exact input",
            "Ctrl+R   Reconnect tunnel",
            "I        Copy request ID",
            "U / C    Copy request / base URL",
            "!        Acknowledge history gap",
            "Filter   id: status: method: path:",
            "         body: header: from: error:",
            "         pinned:true or false",
        ]);
        if app.guest_route_id.is_some() {
            lines.push("G        Copy claim command");
        }
    } else {
        lines.extend([
            "Enter    Open request",
            "End      Resume following",
            "F        Forward to loopback",
            "R        Replay to last target",
            "E        Export cURL or JSON",
            "1/C      cURL   2/J JSON",
            "Filter   id: method: path: body:",
            "         header: from: status: error:",
        ]);
    }
    lines.extend(["? / Esc  Close help", "Q        Quit   Ctrl+C Quit anytime"]);
    let width = usize::from(area.width.saturating_sub(2));
    let lines = lines
        .into_iter()
        .flat_map(|line| crate::detail::wrap(Line::from(line), width, 0))
        .collect::<Vec<_>>();
    frame.render_widget(Clear, area);
    app.help_scroll.set(
        app.help_scroll.get().min(
            lines
                .len()
                .saturating_sub(usize::from(area.height.saturating_sub(2))),
        ),
    );
    render_scrollable_lines(
        frame,
        &lines,
        app.help_scroll.get(),
        "Keyboard help",
        None,
        colors::PRIMARY,
        area,
    );
}

fn choose<'a>(width: usize, choices: &[&'a str]) -> &'a str {
    choices
        .iter()
        .copied()
        .find(|s| s.width() <= width)
        .unwrap_or_else(|| choices.last().copied().unwrap_or(""))
}

fn live_keys(frame: &mut Frame, app: &App, area: Rect) {
    let width = usize::from(area.width);
    let listen = matches!(app.state, AppState::Listening);
    let split = app.split_open();
    let filter = if app.search_query.is_empty() {
        ("/", "Filter")
    } else {
        ("Esc", "Clear")
    };
    let mut keys = vec![];
    if width >= 70 {
        keys.push(("↑↓", "Move"));
    }
    if listen {
        keys.push(("Enter", "Inspect"));
        keys.push(filter);
        if width >= 56 {
            keys.push(("End", "Live"));
        }
    } else if split {
        keys.extend([
            ("←→", "Tabs"),
            ("[ ]", "Same route"),
            ("D", "Full details"),
            ("Esc", "List"),
            ("A", "Menu"),
            ("/", "Filter"),
        ]);
    } else if width >= 56 {
        let enter = if app.tunnel_expanded_request_id.is_some() {
            "Collapse"
        } else if app.split_available {
            "Split"
        } else {
            "Expand"
        };
        keys.extend([("Enter", enter), ("D", "details"), ("A", "Menu")]);
        if app.tunnel_expanded_request_id.is_none() {
            keys.push(filter);
        }
        if width >= 105 {
            keys.push(("[ ]", "Same route"));
        }
    } else {
        keys.push(("D", "details"));
        keys.push(("A", "Menu"));
        if app.search_query.is_empty() {
            keys.push(("/", "Find"));
        }
    }
    let gap = if width >= 110 { 4 } else { 2 };
    let mut x = 0;
    for (key, value) in keys {
        let n = key.width() + 1 + value.width();
        if x + n + gap + 12 > width {
            continue;
        }
        put(frame, area, x, key, BOLD);
        put(frame, area, x + key.width() + 1, value, DIM);
        x += n + gap;
    }
    for (key, value) in [("?", "Help"), ("Q", "Quit")] {
        if width.saturating_sub(x) < 12 + gap && key == "?" {
            if width.saturating_sub(x) >= 9 {
                put(frame, area, x, "?", BOLD);
                x += 3;
            }
            continue;
        }
        put(frame, area, x, key, BOLD);
        put(frame, area, x + 2, value, DIM);
        x += 6 + gap;
    }
    if listen {
        let retained = app.listening_requests.len();
        let total = app.listening_stats.total_requests;
        if total > retained as u64 {
            let label = format!("Listen ({retained}/{total})");
            if x + label.len() <= width {
                put_right(frame, area, &label, DIM);
            }
        }
    }
}

pub(super) fn draw_status_bar(frame: &mut Frame, app: &App, area: Rect) {
    let width = usize::from(area.width);
    if width == 0 {
        return;
    }
    let mut status = String::new();
    let mut color = colors::SECONDARY;
    let hints = if app.help_open {
        choose(
            width,
            &["↑↓ Scroll | ?/Esc Close | Q Quit", "Esc Close | Q Quit"],
        )
        .to_owned()
    } else if app.tunnel_actions_open {
        "Esc  Close    ? Help    Q Quit".into()
    } else if app.search_active {
        choose(
            width,
            &[
                "Enter Apply | Esc Cancel | Ctrl+C Quit",
                "Enter Apply | Esc Cancel",
                "↵ Apply Esc",
            ],
        )
        .to_owned()
    } else if app.detail_search_active {
        let progress = match app.detail_search_progress() {
            Some((current, total)) if total > 0 => format!(
                "Match {current} of {total} ({})",
                if app.detail_search_is_fuzzy() {
                    "fuzzy"
                } else {
                    "exact"
                }
            ),
            Some(_) => "No matches".into(),
            None => "Type to find".into(),
        };
        let suffix = format!("{progress} | Enter Done | Esc Cancel");
        let actions = choose(
            width.saturating_sub(13),
            &[&suffix, "Enter Done | Esc Cancel", "↵ Done Esc"],
        );
        let query = input(
            app.detail_search_text(),
            width.saturating_sub(8 + actions.width()),
        );
        format!("Find /{query}  {actions}")
    } else {
        match &app.state {
            AppState::Tunneling | AppState::Listening => return live_keys(frame, app, area),
            AppState::ShowRequestDetail => {
                if let Some((current, total)) = app.detail_search_progress() {
                    let progress = if total == 0 {
                        "No matches".into()
                    } else {
                        format!("Match {current} of {total}")
                    };
                    let kind = if app.detail_search_is_fuzzy() {
                        "fuzzy"
                    } else {
                        "exact"
                    };
                    let full = format!(
                        "{progress} ({kind}) | n/N | / Edit | Esc Clear | B Back | ? Help | Q Quit"
                    );
                    let short = format!("{progress} | n/N | Esc Clear | B Back | Q Quit");
                    let compact = format!("{current}/{total} n/N | Esc Clear | B Back | Q Quit");
                    choose(
                        width,
                        &[&full, &short, &compact, "n/N | Esc Clear | B Back | Q Quit"],
                    )
                    .to_owned()
                } else {
                    let tunnel = app.detail_return_state == Some(DetailReturnTarget::Tunneling);
                    let actions = if tunnel {
                        if app.tunnel_replay_in_progress {
                            "Replay in progress"
                        } else if app
                            .detail_tunnel_request()
                            .is_some_and(|r| r.replay_input.is_some())
                        {
                            "R Replay locally"
                        } else {
                            "Replay off"
                        }
                    } else if app
                        .selected_request
                        .as_ref()
                        .is_some_and(|r| r.replay_body().is_err())
                    {
                        "E JSON · Send off"
                    } else if app.last_forward_url().is_some() {
                        "F Forward | R Replay | E Export"
                    } else {
                        "F Forward | E Export"
                    };
                    let route = if tunnel && width >= 96 {
                        "[ ] Same route | "
                    } else {
                        ""
                    };
                    let full = format!(
                        "←→ Tabs | ↑↓ Scroll | {route}/ Find | {actions} | B Back | ? Help | Q Quit"
                    );
                    let short = format!("Tab | / Find | {actions} | B Back | ? | Q Quit");
                    choose(
                        width,
                        &[&full, &short, "Tab | / Find | B Back | ? | Q Quit"],
                    )
                    .to_owned()
                }
            }
            AppState::ForwardingRequest => "Q Quit · Delivery may complete".into(),
            AppState::ForwardResult => choose(
                width,
                &[
                    "↑↓ Scroll | Home/End | B Back | ? Help | Q Quit",
                    "↑↓ Scroll | B Back | Q Quit",
                ],
            )
            .to_owned(),
            AppState::InputForwardUrl => {
                if TargetPolicy::validate_manual(&app.forward_url_input).is_ok() {
                    "Enter Send | Esc Cancel | Ctrl+C Quit"
                } else {
                    "Edit URL | Esc Cancel | Ctrl+C Quit"
                }
                .into()
            }
            AppState::ExportMenu => if app
                .selected_request
                .as_ref()
                .is_some_and(|r| r.curl_body().is_ok() && app.export_url(r).is_ok())
            {
                "1 cURL | 2 JSON | Esc Cancel"
            } else {
                "2 JSON | Esc Cancel"
            }
            .into(),
            AppState::Error { .. } => if app.attempted_url().is_some() {
                "R Retry | B/Esc Back | Q Quit"
            } else {
                "B/Esc Back | Q Quit"
            }
            .into(),
        }
    };
    let mut hints = hints;
    if let Some(feedback) = &app.status_message
        && !app.help_open
        && !app.detail_search_active
        && matches!(app.state, AppState::ShowRequestDetail)
    {
        status = format!("{} {}", feedback_label(feedback.kind), feedback.message);
        color = feedback_color(feedback.kind);
        hints = if width >= 55 {
            "B Back | ? | Q Quit"
        } else {
            "Q Quit"
        }
        .into();
        status = middle(&status, width.saturating_sub(hints.width() + 2));
    }
    let mut spans = Vec::new();
    let mut used = hints.width();
    if !status.is_empty() && used + status.width() + 2 <= width {
        used += status.width() + 2;
        spans.push(Span::styled(
            format!("{status}  "),
            Style::default().fg(color).bold(),
        ));
    }
    spans.push(Span::raw(hints));
    let auth = auth_label(app);
    if used + auth.width() + 3 <= width {
        spans.push(Span::raw(" ".repeat(width - used - auth.width())));
        spans.push(Span::styled(auth, Style::default().fg(colors::MUTED)));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}
