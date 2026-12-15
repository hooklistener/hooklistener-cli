//! Human-readable terminal output: status blocks, fields, tables, and sanitizing.

use anyhow::Result;
use comfy_table::{ColumnConstraint, Table, presets::UTF8_FULL_CONDENSED};
use std::io::{self, Write};
use unicode_width::UnicodeWidthStr;

use crate::output::Stylize;
use crate::{api, output};

#[derive(Debug, thiserror::Error)]
#[error("Could not write command output: {0}")]
pub struct OutputError(#[source] pub io::Error);

// The human renderers compose multiple fields and tables. Record their first
// write failure and return it at the command boundary, without continuing to
// write to a closed pipe. Streaming writers return failures immediately.
static OUTPUT_FAILURE: std::sync::OnceLock<io::Error> = std::sync::OnceLock::new();

pub fn line(args: std::fmt::Arguments<'_>) {
    if OUTPUT_FAILURE.get().is_none()
        && let Err(error) = writeln!(io::stdout().lock(), "{args}")
    {
        let _ = OUTPUT_FAILURE.set(error);
    }
}

pub fn output_result() -> Result<()> {
    match OUTPUT_FAILURE.get() {
        Some(error) => Err(OutputError(io::Error::new(error.kind(), error.to_string())).into()),
        None => Ok(()),
    }
}

fn write_json(out: &mut impl Write, json: &str) -> Result<()> {
    writeln!(out, "{json}")
        .and_then(|_| out.flush())
        .map_err(OutputError)?;
    Ok(())
}

pub(crate) fn print_json<T: serde::Serialize>(value: &T) -> Result<()> {
    let json = serde_json::to_string_pretty(value)?;
    write_json(&mut io::stdout().lock(), &json)
}

pub fn print_json_line<T: serde::Serialize>(value: &T) -> Result<()> {
    let json = serde_json::to_string(value)?;
    write_json(&mut io::stdout().lock(), &json)
}

pub const FIELD_LABEL_WIDTH: usize = 14;

#[derive(Clone, Copy)]
pub(crate) enum OutputStatus {
    Ok,
    Err,
    Warn,
    Info,
}

impl OutputStatus {
    fn token(self) -> &'static str {
        match self {
            Self::Ok => "[OK]",
            Self::Err => "[ERR]",
            Self::Warn => "[WARN]",
            Self::Info => "[INFO]",
        }
    }
}

pub(crate) struct OutputField {
    pub label: &'static str,
    pub value: String,
}

pub(crate) fn output_field(label: &'static str, value: impl std::fmt::Display) -> OutputField {
    OutputField {
        label,
        value: value.to_string(),
    }
}

/// Keep the default invocation short. Clap still owns the full --help reference.
pub(crate) fn start_guide(width: usize) -> String {
    let version = env!("CARGO_PKG_VERSION");
    let compact = width < 60;
    let full = width >= 80;
    let pad = if compact { "" } else { "  " };
    let mut lines = vec![format!(
        "{pad}{}  {}{}",
        "hooklistener".bold(),
        version.dim(),
        if full {
            "      Inspect and forward webhooks".dim().to_string()
        } else {
            String::new()
        }
    )];
    if width < 28 {
        return "hooklistener --help".to_owned();
    }
    let indent = if compact { "" } else { "    " };
    for (heading, commands) in [
        (
            "Expose localhost at a public URL",
            &[
                (
                    "hooklistener anon tunnel 3000",
                    "Guest access for 15 minutes",
                ),
                ("hooklistener login", "Sign in once"),
                ("hooklistener tunnel 3000", "Use your account"),
            ][..],
        ),
        (
            "Forward an existing endpoint",
            &[
                ("hooklistener endpoint list", "Find the endpoint slug"),
                (
                    "hooklistener listen orders",
                    "Example slug · default port 3000",
                ),
            ][..],
        ),
        (
            "Inspect captured requests",
            &[
                (
                    "hooklistener endpoint requests ep_123",
                    "Example endpoint ID",
                ),
                (
                    "hooklistener endpoint wait ep_123",
                    "Wait for the next request",
                ),
            ][..],
        ),
        (
            "Usage: hooklistener [OPTIONS] [COMMAND]",
            &[
                ("hooklistener --help", "All commands and flags"),
                ("hooklistener tunnel --help", "Examples for one command"),
            ][..],
        ),
    ] {
        if compact
            && matches!(
                heading,
                "Forward an existing endpoint" | "Inspect captured requests"
            )
        {
            continue;
        }
        lines.push(String::new());
        if !compact {
            lines.push(format!("{pad}{}", heading.bold()));
        }
        for &(cmd, hint) in commands {
            if compact {
                if cmd.len() > width || cmd == "hooklistener tunnel --help" {
                    continue;
                }
                lines.push(hint.bold().to_string());
                lines.push(cmd.blue().to_string());
            } else if full {
                lines.push(format!("{indent}{cmd:<41}{}", hint.dim()));
            } else {
                lines.push(format!("{indent}{cmd}"));
            }
        }
    }
    if full {
        lines.push(String::new());
        lines.push(format!(
            "{pad}{}",
            "Use --json for scripts. Live streams emit JSON Lines.".dim()
        ));
    }
    lines.join("\n")
}

pub fn output_label(label: &str) -> String {
    let normalized = label.trim().trim_end_matches(':').to_ascii_uppercase();
    format!("{normalized:<width$}", width = FIELD_LABEL_WIDTH)
}

pub fn output_title(title: &str) -> String {
    title.trim().trim_end_matches(':').to_ascii_uppercase()
}

pub(crate) fn format_status_line(status: OutputStatus, title: &str) -> String {
    format!("{} {}", status.token(), output_title(title))
}

pub(crate) fn format_field_line(label: &str, value: impl std::fmt::Display) -> String {
    format!("{} {}", output_label(label), value)
}

pub fn wrap_plain_text(value: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();

    for paragraph in value.lines() {
        let mut current = String::new();
        for word in paragraph.split_whitespace() {
            if current.is_empty() {
                current.push_str(word);
            } else if current.chars().count() + 1 + word.chars().count() <= width {
                current.push(' ');
                current.push_str(word);
            } else {
                lines.push(current);
                current = word.to_string();
            }
        }
        lines.push(current);
    }

    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

pub fn format_wrapped_field_lines(label: &str, value: &str, width: u16) -> String {
    let label = output_label(label);
    let prefix_width = label.chars().count() + 1;
    let value_width = usize::from(width).saturating_sub(prefix_width).max(1);
    let continuation = " ".repeat(prefix_width);

    wrap_plain_text(value, value_width)
        .into_iter()
        .enumerate()
        .map(|(index, line)| {
            if index == 0 {
                format!("{label} {line}")
            } else {
                format!("{continuation}{line}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn styled_status_line(status: OutputStatus, title: &str) -> String {
    let line = format_status_line(status, title);
    match status {
        OutputStatus::Ok => line.green().bold().to_string(),
        OutputStatus::Err => line.red().bold().to_string(),
        OutputStatus::Warn => line.yellow().bold().to_string(),
        OutputStatus::Info => line.blue().bold().to_string(),
    }
}

pub fn format_pagination_line(p: &api::Pagination) -> String {
    format!(
        "PAGE {}/{}  PAGE SIZE {}  TOTAL {}",
        p.page, p.total_pages, p.page_size, p.total_count
    )
}

pub fn value_or_dash(value: Option<&str>) -> &str {
    value
        .filter(|value| !value.trim().is_empty())
        .unwrap_or("-")
}

pub fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

#[cfg(test)]
pub(crate) fn render_status_block(
    status: OutputStatus,
    title: &str,
    fields: &[OutputField],
) -> String {
    let mut output = format_status_line(status, title);
    if !fields.is_empty() {
        output.push('\n');
        output.push('\n');
    }
    for (index, field) in fields.iter().enumerate() {
        if index > 0 {
            output.push('\n');
        }
        output.push_str(&format_field_line(field.label, &field.value));
    }
    output.push('\n');
    output
}

pub fn print_status(status: OutputStatus, title: &str) {
    outln!("{}", styled_status_line(status, title));
}

pub fn print_status_block(status: OutputStatus, title: &str, fields: &[OutputField]) {
    print_status(status, title);
    if !fields.is_empty() {
        outln!();
    }
    for field in fields {
        print_field(field.label, &field.value);
    }
}

pub fn print_empty_state(title: &str, action: &str) {
    print_status(OutputStatus::Info, title);
    outln!();
    outln!(
        "{}",
        format_wrapped_field_lines("ACTION", action, output::terminal_width())
    );
}

pub fn eprint_field(label: &str, value: impl std::fmt::Display) {
    eprintln!("{} {}", output_label(label).bold(), value);
}

pub fn eprint_status(status: OutputStatus, title: &str) {
    eprintln!("{}", styled_status_line(status, title));
}

pub fn print_field(label: &str, value: impl std::fmt::Display) {
    outln!("{} {}", output_label(label).bold(), value);
}

pub fn print_section(label: &str) {
    outln!("{}", output_title(label).bold());
}

/// Print a dim context line like "ORGANIZATION abc123".
pub fn print_context(label: &str, value: &str) {
    outln!(
        "{} {}",
        output_label(label).dim(),
        sanitize_terminal(value, TerminalTextLayout::Inline).dim()
    );
}

/// Print a pagination footer.
pub fn print_pagination(p: &api::Pagination) {
    outln!("{}", format_pagination_line(p).dim());
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TerminalTextLayout {
    Inline,
    Block,
}

/// Escape terminal control characters while retaining readable, inert text.
///
/// Inline values escape every control character so untrusted input cannot move
/// the cursor or forge additional output. Block values additionally retain LF
/// and tab for payload readability; all other C0, DEL, and C1 controls remain
/// escaped, including ESC, BEL, CR, and the 8-bit OSC/CSI introducers.
pub fn sanitize_terminal(value: &str, layout: TerminalTextLayout) -> std::borrow::Cow<'_, str> {
    let should_escape = |character: char| {
        character.is_control()
            && !(layout == TerminalTextLayout::Block && matches!(character, '\n' | '\t'))
    };

    if !value.chars().any(should_escape) {
        return std::borrow::Cow::Borrowed(value);
    }

    let mut sanitized = String::with_capacity(value.len());
    for character in value.chars() {
        if should_escape(character) {
            sanitized.extend(character.escape_default());
        } else {
            sanitized.push(character);
        }
    }
    std::borrow::Cow::Owned(sanitized)
}

pub fn sanitize_terminal_display(value: impl std::fmt::Display) -> String {
    let value = value.to_string();
    sanitize_terminal(&value, TerminalTextLayout::Inline).into_owned()
}

pub fn truncate_terminal_inline(value: &str, width: usize) -> String {
    crate::text::middle(&sanitize_terminal(value, TerminalTextLayout::Inline), width)
}

pub fn format_terminal_body(body: &str) -> String {
    sanitize_terminal(body, TerminalTextLayout::Block)
        .split('\n')
        .map(|line| format!("│ {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Print a key-value map (headers, query params) with a bold section label.
pub fn print_key_value_map(
    label: &str,
    map: &std::collections::HashMap<String, serde_json::Value>,
    separator: &str,
) {
    if map.is_empty() {
        print_field(label, "(none)".dim());
    } else {
        print_section(label);
        for (key, value) in map {
            let value = value.to_string();
            outln!(
                "  {}{}{}",
                sanitize_terminal(key, TerminalTextLayout::Inline).dim(),
                separator,
                sanitize_terminal(&value, TerminalTextLayout::Inline)
            );
        }
    }
}

/// Print a body section, showing "(empty)" when the body is absent or blank.
pub fn print_body_section(label: &str, body: Option<&str>) {
    match body {
        Some(body) if !body.is_empty() => {
            print_section(label);
            outln!("{}", format_terminal_body(body));
        }
        _ => print_field(label, "(empty)".dim()),
    }
}

pub fn print_ids<'a>(ids: impl Iterator<Item = &'a str>) -> Result<()> {
    let mut out = io::stdout().lock();
    for id in ids {
        writeln!(out, "{}", sanitize_terminal(id, TerminalTextLayout::Inline))
            .map_err(OutputError)?;
    }
    out.flush().map_err(OutputError)?;
    Ok(())
}

#[derive(Clone, Copy)]
pub(crate) enum RecordLayout {
    Endpoints,
    Monitors,
}

impl RecordLayout {
    pub fn table(self) -> CommandTable {
        let columns: &[&str] = match self {
            Self::Endpoints => &["ID", "Slug", "Status", "Webhook URL", "Name"],
            Self::Monitors => &["ID", "Status", "Method", "Every", "URL", "Name"],
        };
        CommandTable {
            records: Some(self),
            ..new_table(columns)
        }
    }

    fn grouped(self, table: &CommandTable, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use crate::text::middle;
        let width = table.width;
        let noun = match self {
            Self::Endpoints => "endpoint",
            Self::Monitors => "monitor",
        };
        let n = table.rows.len();
        let title = format!("{n} {noun}{}", if n == 1 { "" } else { "s" });
        write!(f, "{}", title.as_str().bold())?;
        if width >= 76 {
            let states = match self {
                Self::Endpoints => ["active", "inactive", "disabled", "pending"],
                Self::Monitors => ["up", "down", "disabled", "pending"],
            };
            let column = match self {
                Self::Endpoints => 2,
                Self::Monitors => 1,
            };
            let mut used = title.width();
            for state in states {
                let count = table
                    .rows
                    .iter()
                    .filter(|row| row[column].split_whitespace().next() == Some(state))
                    .count();
                let text = format!("   {count} {state}");
                if count > 0 && used + text.width() <= width {
                    used += text.width();
                    write!(f, "{}", text.dim())?;
                }
            }
        }
        for row in &table.rows {
            let (id, name, status, detail, url) = match (self, row.as_slice()) {
                (Self::Endpoints, [id, slug, state, url, name]) => {
                    (id, name, state.as_str(), slug.clone(), url)
                }
                (Self::Monitors, [id, status, method, interval, url, name]) => {
                    let (state, last) = match status.strip_prefix("disabled · ") {
                        Some(last) => ("disabled", format!(" · {last}")),
                        None => (status.as_str(), String::new()),
                    };
                    (
                        id,
                        name,
                        state,
                        format!("{method} every {interval}{last}"),
                        url,
                    )
                }
                _ => return Err(std::fmt::Error),
            };
            let inline = width >= 76 && id.width() + 29 <= width;
            let name_x = if inline { 13 } else { 10 };
            let status = middle(status, name_x - 2);
            let name = middle(
                name,
                width.saturating_sub(name_x + if inline { id.width() + 2 } else { 0 }),
            );
            let state = match status.as_str() {
                "up" | "active" => status.as_str().green().to_string(),
                "down" => status.as_str().red().to_string(),
                _ => status.as_str().dim().to_string(),
            };
            write!(
                f,
                "\n\n{state}{}{}",
                " ".repeat(name_x - status.width()),
                name.as_str().bold()
            )?;
            if inline {
                let pad = width - name_x - name.width() - id.width();
                write!(f, "{}{}", " ".repeat(pad), id.dim())?;
            } else {
                let pad = width.saturating_sub(id.width()).min(2);
                write!(f, "\n{}{}", " ".repeat(pad), id.dim())?;
            }
            let pad = if inline { 13 } else { 2 };
            let indent = " ".repeat(pad);
            let space = width.saturating_sub(pad);
            let detail = middle(&detail, space);
            write!(f, "\n{indent}{detail}")?;
            if matches!(self, Self::Monitors) && detail.width() + 24 <= space {
                write!(f, "  {}", middle(url, space - detail.width() - 2).blue())?;
            } else {
                write!(f, "\n{indent}{}", middle(url, space).blue())?;
            }
        }
        Ok(())
    }
}

pub struct CommandTable {
    records: Option<RecordLayout>,
    headers: Vec<String>,
    rows: Vec<Vec<String>>,
    width: usize,
}

pub fn new_table(headers: &[&str]) -> CommandTable {
    CommandTable {
        records: None,
        headers: headers.iter().map(|header| output_title(header)).collect(),
        rows: Vec::new(),
        width: usize::from(output::terminal_width()),
    }
}

fn is_identifier(label: &str) -> bool {
    label == "ID" || label.ends_with(" ID") || matches!(label, "REQUEST" | "CASE" | "TOKEN")
}

impl CommandTable {
    pub fn add_row(&mut self, values: impl IntoIterator<Item = impl Into<String>>) {
        let row: Vec<_> = values
            .into_iter()
            .zip(&self.headers)
            .map(|(value, label)| {
                let value = value.into();
                if !label.is_empty() && value.trim().is_empty() {
                    "-".to_owned()
                } else {
                    value
                }
            })
            .collect();
        debug_assert_eq!(row.len(), self.headers.len());
        self.rows.push(row);
    }

    /// Keep identifiers whole. Reserve readable minimums, then share remaining
    /// cells among columns that still need them. Each border and gap costs cells.
    fn widths(&self) -> Option<Vec<usize>> {
        let mut natural: Vec<_> = self.headers.iter().map(|l| l.width()).collect();
        for row in &self.rows {
            for (size, value) in natural.iter_mut().zip(row) {
                *size = (*size).max(value.width());
            }
        }
        let mut widths: Vec<_> = self
            .headers
            .iter()
            .zip(&natural)
            .map(|(label, &size)| {
                let min = match label.as_str() {
                    x if is_identifier(x) => size,
                    "STATUS" if self.records.is_some() => size.min(24),
                    "URL" | "WEBHOOK URL" | "TARGET" | "ADDRESS" => 22,
                    "NAME" | "SUBJECT" | "SLUG" | "PATH" | "REASON" | "ERROR" => 14,
                    _ => 8,
                };
                size.min(min.max(label.width()))
            })
            .collect();
        let mut remaining = self
            .width
            .checked_sub(1 + widths.len() * 3 + widths.iter().sum::<usize>())?;
        while remaining > 0 {
            let before = remaining;
            for (width, limit) in widths.iter_mut().zip(&natural) {
                if remaining > 0 && *width < *limit {
                    *width += 1;
                    remaining -= 1;
                }
            }
            if remaining == before {
                break;
            }
        }
        Some(widths)
    }

    fn stacked(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (i, row) in self.rows.iter().enumerate() {
            if i > 0 {
                writeln!(f, "\n{}", "─".repeat(self.width))?;
            }
            let mut first = true;
            for (label, value) in self.headers.iter().zip(row) {
                if label.is_empty() && value.is_empty() {
                    continue;
                }
                if !first {
                    writeln!(f)?;
                }
                first = false;
                if label.is_empty() {
                    write!(f, "{}", crate::text::middle("* SELECTED", self.width))?;
                } else if is_identifier(label) {
                    if label != "ID" {
                        writeln!(f, "{}", crate::text::middle(label, self.width))?;
                    }
                    write!(f, "{value}")?;
                } else if label.width() + 2 + value.width() <= self.width {
                    write!(f, "{label}  {value}")?;
                } else {
                    write!(
                        f,
                        "{}\n{}",
                        crate::text::middle(label, self.width),
                        truncate_terminal_inline(value, self.width)
                    )?;
                }
            }
        }
        Ok(())
    }
}

impl std::fmt::Display for CommandTable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Some(widths) = self.widths() else {
            if self.width >= 32
                && let Some(layout) = self.records
            {
                return layout.grouped(self, f);
            }
            return self.stacked(f);
        };
        let mut table = Table::new();
        table
            .load_preset(UTF8_FULL_CONDENSED)
            .set_header(&self.headers);
        for row in &self.rows {
            table.add_row(
                row.iter()
                    .zip(&widths)
                    .map(|(value, &width)| crate::text::middle(value, width))
                    .collect::<Vec<_>>(),
            );
        }
        for column in table.column_iter_mut() {
            column.set_constraint(ColumnConstraint::ContentWidth);
        }
        write!(f, "{table}")
    }
}

pub fn status_code_label(code: u16) -> String {
    code.to_string()
}

pub fn style_status_code(code: u16) -> String {
    let s = status_code_label(code);
    match code {
        200..=299 => s.green().to_string(),
        300..=399 => s.yellow().to_string(),
        400..=599 => s.red().to_string(),
        _ => s,
    }
}

#[cfg(test)]
mod table_tests {
    use super::*;

    #[test]
    fn getting_started_examples_fit_and_parse_as_real_commands() {
        use clap::Parser;
        for width in [28, 40, 59, 60, 79, 80, 120] {
            let text = start_guide(width);
            assert!(text.lines().all(|l| l.width() <= width), "{width}: {text}");
            assert!(text.contains("hooklistener --help"));
            for line in text
                .lines()
                .skip(1)
                .map(str::trim_start)
                .filter(|s| s.starts_with("hooklistener "))
            {
                let cmd = line.split("  ").next().unwrap();
                if let Err(e) = crate::cli::Cli::try_parse_from(cmd.split_ascii_whitespace()) {
                    assert_eq!(e.kind(), clap::error::ErrorKind::DisplayHelp, "{cmd}: {e}");
                }
            }
        }
        let text = start_guide(80);
        assert!(
            text.lines()
                .nth(3)
                .unwrap()
                .trim_start()
                .starts_with("hooklistener anon tunnel 3000")
        );
        assert!(text.contains("Example slug") && text.contains("Example endpoint ID"));
    }

    #[test]
    fn grouped_records_keep_ids_and_the_distinguishing_url_suffix() {
        let id = "9f8e7d6c-5b4a-4c3d-8e2f-1a0b9c8d7e6f";
        let url = format!("https://example.test/{}/east", "long/".repeat(25));
        let name = "🔍東京e\u{301}response".repeat(12);
        let slug = "subscription-payments-very-long-identifier";
        let mut monitors = RecordLayout::Monitors.table();
        monitors.add_row([id, "disabled · pending", "POST", "10m", &url, &name]);
        let mut endpoints = RecordLayout::Endpoints.table();
        endpoints.add_row([id, slug, "active", &url, &name]);
        for width in [40, 60, 76, 80, 120, 240] {
            for table in [&mut monitors, &mut endpoints] {
                table.width = width;
                let output = table.to_string();
                assert!(
                    output.lines().all(|line| line.width() <= width),
                    "{width}: {output}"
                );
                assert!(
                    output.contains(id) && output.contains("east"),
                    "{width}: {output}"
                );
                if width <= 80 {
                    assert!(!output.contains('┌'));
                    if matches!(table.records, Some(RecordLayout::Monitors)) {
                        assert!(
                            output.contains("disabled")
                                && output.contains("POST every 10m · pending"),
                            "{output}"
                        );
                    } else {
                        assert!(output.contains("identifier"), "{output}");
                    }
                } else {
                    assert!(output.contains('┌'));
                }
            }
        }
    }

    #[test]
    fn tables_keep_copyable_ids_and_cluster_boundaries_across_widths() {
        let id = "9f8e7d6c-5b4a-4c3d-8e2f-1a0b9c8d7e6f";
        let address = format!("{}@example.test", "👩🏽‍💻界".repeat(12));
        for width in [40, 60, 80, 92, 120, 240] {
            let mut table = new_table(&["ID", "Address", "Emails", "Name"]);
            table.width = width;
            table.add_row([id, &address, "12", "  "]);
            let rendered = table.to_string();
            assert!(rendered.contains(id), "{rendered}");
            assert!(rendered.contains("ADDRESS") && rendered.contains("EMAILS"));
            assert!(
                rendered.lines().all(|l| l.width() <= width),
                "{width}: {rendered}"
            );
            assert!(!rendered.replace("👩🏽‍💻", "").contains(['👩', '🏽', '💻']));
            if width == 240 {
                assert!(rendered.contains(&address));
            }
        }
    }

    #[test]
    fn wide_tables_preserve_monitor_paths_and_narrow_ones_show_distinct_tails() {
        let mut table = new_table(&["URL", "Every"]);
        let root = format!("https://example.test/{}", "service/".repeat(8));
        table.add_row([format!("{root}north"), "1h".into()]);
        table.add_row([format!("{root}south"), "1h".into()]);
        for width in [40, 80, 240] {
            table.width = width;
            let output = table.to_string();
            assert!(
                output.contains("north") && output.contains("south"),
                "{output}"
            );
            assert!(output.contains("EVERY"));
            assert_eq!(output.contains(&root), width == 240);
        }
    }
}
