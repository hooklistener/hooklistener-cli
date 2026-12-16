use crate::config::Config;
use crate::detail::Document;
use crate::history::Matches;
use crate::models::{ForwardResponse, WebhookRequest};
use crate::syntax::JsonHighlighter;
use crate::target_policy::TargetPolicy;
use crate::tunnel::TunnelReplayRequest;
use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use time::UtcDateTime;
use unicode_segmentation::UnicodeSegmentation;

#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;

pub const MAX_LISTENING_REQUESTS: usize = 500;
pub const MAX_TUNNEL_REQUESTS: usize = 500;
pub const MAX_BODY_SIZE: usize = 256 * 1024;
pub const TRUNCATED_BODY_MARKER: &str = "\n...(truncated)";

fn format_path_with_query(path: &str, query_string: &str) -> String {
    let path = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{}", path)
    };

    if query_string.is_empty() {
        path
    } else {
        format!("{}?{}", path, query_string)
    }
}

#[cfg(test)]
use crate::cli::powershell_quote;
use crate::cli::shell_quote;

#[cfg(not(windows))]
const SHELL_LINE_CONTINUATION: &str = " \\\n";

#[cfg(windows)]
const SHELL_LINE_CONTINUATION: &str = " `\r\n";

#[derive(Debug)]
pub enum AppState {
    ShowRequestDetail,
    InputForwardUrl,
    ForwardingRequest,
    ForwardResult,
    Listening,  // State for the listen command (debug endpoints)
    Tunneling,  // State for HTTP tunnel command
    ExportMenu, // Export request menu (cURL/JSON)
    Error {
        message: String,
        hint: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FeedbackKind {
    Success,
    Info,
    Warning,
    Error,
}

#[derive(Debug)]
pub struct FeedbackMessage {
    pub kind: FeedbackKind,
    pub message: String,
    pub created_at: std::time::Instant,
}

impl FeedbackMessage {
    fn new(kind: FeedbackKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            created_at: std::time::Instant::now(),
        }
    }
}

#[derive(Debug)]
pub struct ListeningActivity {
    pub received_at: std::time::Instant,
    pub delivery: Option<Delivery>,
}

#[derive(Debug)]
pub struct Delivery {
    pub target: String,
    pub status: Option<u16>,
    pub error: Option<String>,
    pub duration_ms: u64,
}

#[derive(Default)]
pub struct ListeningStats {
    pub total_requests: u64,
    pub successful_forwards: u64,
    pub redirects: u64,
    pub failed_forwards: u64,
}

#[derive(Default, Debug)]
pub struct TunnelStats {
    pub total: u64,
    pub responses: u64,
    pub failed: u64,
    pub status_2xx: u64,
    pub status_3xx: u64,
    pub status_4xx: u64,
    pub status_5xx: u64,
    pub total_duration_ms: u64,
}

impl TunnelStats {
    pub fn record_response(&mut self, status: u16, duration_ms: u64) {
        self.responses += 1;
        self.total_duration_ms += duration_ms;

        match status {
            200..=299 => self.status_2xx += 1,
            300..=399 => self.status_3xx += 1,
            400..=499 => self.status_4xx += 1,
            500..=599 => self.status_5xx += 1,
            _ => {}
        }
    }
}

#[derive(Debug, Clone)]
pub struct TunnelRequest {
    pub body_size: Option<u64>,
    pub response_body_size: Option<u64>,
    pub replay_input: Option<Arc<TunnelReplayRequest>>,
    pub last_replay: Option<crate::tunnel::TunnelReplayOutcome>,
    pub request_id: String,
    pub method: String,
    pub path: String,
    pub received_at: std::time::Instant,
    pub status: Option<u16>,
    pub captured_at: UtcDateTime,
    pub duration_ms: Option<u64>,
    pub error: Option<String>,
    pub headers: HashMap<String, String>,
    pub body: Option<String>,
    pub query_string: String,
    pub response_headers: Option<HashMap<String, String>>,
    pub response_body: Option<String>,
    pub pinned: bool,
}

impl TunnelRequest {
    /// Query values vary per delivery. Route navigation stays on the same HTTP method and path.
    pub fn same_route(&self, other: &Self) -> bool {
        self.method == other.method && self.path == other.path
    }
}

#[derive(Debug, Clone)]
pub struct TunnelResponseData {
    pub status: Option<u16>,
    pub headers: HashMap<String, String>,
    pub body: Option<String>,
    pub duration_ms: Option<u64>,
    pub error: Option<String>,
}

impl TunnelResponseData {
    pub fn status_text(&self) -> String {
        match (self.status, &self.error) {
            (Some(code), _) => code.to_string(),
            (None, Some(_)) => "Failed".into(),
            (None, None) => "Pending".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum DetailReturnTarget {
    Listening,
    Tunneling,
}

fn backspace(text: &mut String) {
    if let Some((index, _)) = text.grapheme_indices(true).next_back() {
        text.truncate(index);
    }
}

pub fn truncate_body(body: Option<String>) -> Option<String> {
    body.map(|b| {
        if b.len() > MAX_BODY_SIZE {
            // Clamp to a valid UTF-8 boundary so truncation never panics.
            let mut cutoff = MAX_BODY_SIZE.min(b.len());
            while !b.is_char_boundary(cutoff) {
                cutoff = cutoff.saturating_sub(1);
            }

            let mut truncated = b[..cutoff].to_string();
            truncated.push_str(TRUNCATED_BODY_MARKER);
            truncated
        } else {
            b
        }
    })
}

fn chars_equal_ignore_case(left: char, right: char) -> bool {
    left == right || left.to_lowercase().eq(right.to_lowercase())
}

fn fuzzy_match_indices(text: &str, query: &str) -> Option<Vec<usize>> {
    let mut chars = text.chars().enumerate();
    query
        .chars()
        .map(|q| {
            chars
                .find(|(_, c)| chars_equal_ignore_case(*c, q))
                .map(|(i, _)| i)
        })
        .collect()
}

fn fuzzy_matches(text: &str, query: &str) -> bool {
    let mut chars = text.chars();
    query
        .chars()
        .all(|q| chars.any(|c| chars_equal_ignore_case(c, q)))
}

// KMP keeps pasted patterns linear, including overlapping matches in long,
// repetitive lines. Indices refer to the original text, even for Unicode.
struct ExactPattern {
    chars: Vec<char>,
    prefix: Vec<usize>,
}

impl ExactPattern {
    fn new(query: &str) -> Self {
        let chars: Vec<_> = query.chars().collect();
        let mut pattern = Self {
            prefix: vec![0; chars.len()],
            chars,
        };
        for i in 1..pattern.chars.len() {
            pattern.prefix[i] = pattern.advance(pattern.prefix[i - 1], pattern.chars[i]);
        }
        pattern
    }

    fn advance(&self, mut n: usize, c: char) -> usize {
        while n > 0 && !chars_equal_ignore_case(self.chars[n], c) {
            n = self.prefix[n - 1];
        }
        n + usize::from(chars_equal_ignore_case(self.chars[n], c))
    }

    fn ends<'a>(&'a self, text: &'a str) -> impl Iterator<Item = usize> + 'a {
        let mut n = 0;
        text.chars().enumerate().filter_map(move |(i, c)| {
            if self.chars.is_empty() {
                return None;
            }
            n = self.advance(n, c);
            if n == self.chars.len() {
                n = self.prefix[n - 1];
                Some(i + 1)
            } else {
                None
            }
        })
    }

    fn indices(&self, text: &str) -> Vec<usize> {
        let mut indices = Vec::new();
        let mut previous = 0;
        for end in self.ends(text) {
            indices.extend(previous.max(end - self.chars.len())..end);
            previous = end;
        }
        indices
    }
}

pub(crate) fn detail_match_indices(text: &str, query: &str, fuzzy: bool) -> Vec<usize> {
    if fuzzy {
        fuzzy_match_indices(text, query).unwrap_or_default()
    } else {
        ExactPattern::new(query).indices(text)
    }
}

pub(crate) fn sorted_headers(headers: &HashMap<String, String>) -> Vec<(&String, &String)> {
    let mut headers: Vec<_> = headers.iter().collect();
    headers.sort_by(|(k1, _), (k2, _)| {
        k1.to_ascii_lowercase()
            .cmp(&k2.to_ascii_lowercase())
            .then_with(|| k1.cmp(k2))
    });
    headers
}

fn parse_query_string(query_string: &str) -> HashMap<String, String> {
    if query_string.is_empty() {
        return HashMap::new();
    }

    let parse_target = format!("http://localhost/?{}", query_string);
    if let Ok(url) = reqwest::Url::parse(&parse_target) {
        url.query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect()
    } else {
        // Fallback to raw parsing if the query string is malformed.
        query_string
            .split('&')
            .filter_map(|pair| {
                let mut parts = pair.splitn(2, '=');
                let key = parts.next()?.to_string();
                let value = parts.next().unwrap_or_default().to_string();
                Some((key, value))
            })
            .collect()
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum DetailSearchTarget {
    Info(usize),
    RequestHeader(usize),
    RequestBody(usize),
    ResponseStatus(usize),
    ResponseHeader(usize),
    ResponseBody(usize),
}

pub struct App {
    pub state: AppState,
    pub config: Config,
    pub selected_request_index: usize,
    pub selected_request: Option<WebhookRequest>,
    pub forward_url_input: String,
    attempted_forward: Option<(String, String)>,
    last_forward: Option<(String, String)>,
    pub help_open: bool,
    pub help_scroll: std::cell::Cell<usize>,
    pub forward_result: Option<ForwardResponse>,
    pub current_tab: usize,
    pub detail_scroll: usize,
    detail_at_end: bool,
    document: RefCell<Document>,
    viewport_height: usize,
    pub should_quit: bool,
    pub loading_frame: usize,
    pub logo_frame: Option<String>,
    pub logo_visible: std::cell::Cell<bool>,

    // Listening mode state (debug endpoints)
    pub listening_requests: VecDeque<WebhookRequest>,
    pub listening_activity: HashMap<String, ListeningActivity>,
    // Only the open detail can outlive the history entry that supplied it.
    expired_delivery: Option<Delivery>,
    pub listening_follow: bool,
    listener_matches: RefCell<Matches>,
    tunnel_matches: RefCell<Matches>,
    saved_filter: String,
    saved_filter_selection: Option<String>,
    pub skipped_events: usize,
    pub history_warning: bool,
    pub tunnel_selection_lost: bool,
    pub listening_stats: ListeningStats,
    pub listening_connected: bool,
    pub listening_error: Option<String>,
    pub listening_endpoint: String,
    pub listening_target: String,

    // Tunneling mode state (HTTP tunnel)
    pub tunnel_subdomain: Option<String>,
    pub tunnel_id: Option<String>,
    pub tunnel_connected: bool,
    pub tunnel_connected_at: Option<std::time::Instant>,
    pub tunnel_requests: VecDeque<TunnelRequest>,
    pub tunnel_stats: TunnelStats,
    pub tunnel_selected_index: usize,
    pub tunnel_expanded_request_id: Option<String>,
    pub tunnel_preview_tab: usize,
    pub split_available: bool,
    pub detail_return_state: Option<DetailReturnTarget>,
    pub selected_tunnel_response: Option<TunnelResponseData>,
    pub guest_route_id: Option<uuid::Uuid>,
    pub guest_named: bool,
    pub static_route_settings: Option<crate::tunnel::SessionSettings>,
    pub guest_expires_at: Option<UtcDateTime>,
    pub tunnel_target_url: String,
    pub tunnel_org_id: Option<String>,
    pub tunnel_error: Option<String>,
    pub tunnel_requested_slug: Option<String>,
    pub tunnel_is_static: bool,
    pub tunnel_reconnect_requested: bool,
    pub tunnel_capture_replay: bool,
    pub tunnel_replay_in_progress: bool,
    pub tunnel_replay_requested: Option<Arc<TunnelReplayRequest>>,
    pub tunnel_actions_open: bool,
    pub tunnel_pinned_only: bool,

    // Status messages (auto-expire)
    pub tunnel_status_message: Option<FeedbackMessage>,
    pub status_message: Option<FeedbackMessage>,

    // Persistent update notice
    pub available_update: Option<String>,

    // Accessible display mode strips all foreground and background colors after rendering.
    pub monochrome: bool,

    // Search/filter
    pub search_active: bool,
    pub search_query: String,

    // Find within request/response details
    pub detail_search_active: bool,
    pub detail_search_query: String,
    detail_search_input: String,
    detail_search_matches: Vec<DetailSearchTarget>,
    detail_search_match_index: usize,
    detail_search_saved_match_index: usize,
    detail_search_is_fuzzy: bool,
    detail_content_width: usize,
}

impl App {
    pub fn new() -> Result<Self> {
        let config = Config::load()?;
        Ok(Self::with_config(config))
    }

    pub fn with_config(config: Config) -> Self {
        Self {
            state: AppState::Listening,
            config,
            selected_request_index: 0,
            selected_request: None,
            forward_url_input: String::new(),
            attempted_forward: None,
            last_forward: None,
            help_open: false,
            help_scroll: std::cell::Cell::new(0),
            forward_result: None,
            current_tab: 0,
            detail_scroll: 0,
            detail_at_end: false,
            document: RefCell::default(),
            viewport_height: 16,
            should_quit: false,
            loading_frame: 0,
            logo_frame: None,
            logo_visible: std::cell::Cell::new(false),
            listening_requests: VecDeque::new(),
            listening_activity: HashMap::new(),
            expired_delivery: None,
            listening_follow: true,
            listener_matches: RefCell::default(),
            tunnel_matches: RefCell::default(),
            saved_filter: String::new(),
            saved_filter_selection: None,
            skipped_events: 0,
            history_warning: false,
            tunnel_selection_lost: false,
            listening_stats: ListeningStats::default(),
            listening_connected: false,
            listening_error: None,
            listening_endpoint: String::new(),
            listening_target: String::new(),
            tunnel_subdomain: None,
            tunnel_id: None,
            tunnel_connected: false,
            tunnel_connected_at: None,
            tunnel_requests: VecDeque::new(),
            tunnel_stats: TunnelStats::default(),
            tunnel_selected_index: 0,
            tunnel_expanded_request_id: None,
            tunnel_preview_tab: 3,
            split_available: false,
            detail_return_state: None,
            selected_tunnel_response: None,
            guest_route_id: None,
            guest_named: false,
            static_route_settings: None,
            guest_expires_at: None,
            tunnel_target_url: "http://localhost:3000".into(),
            tunnel_org_id: None,
            tunnel_error: None,
            tunnel_requested_slug: None,
            tunnel_is_static: false,
            tunnel_reconnect_requested: false,
            tunnel_capture_replay: false,
            tunnel_replay_in_progress: false,
            tunnel_replay_requested: None,
            tunnel_actions_open: false,
            tunnel_pinned_only: false,
            tunnel_status_message: None,
            status_message: None,
            available_update: None,
            monochrome: false,
            search_active: false,
            search_query: String::new(),
            detail_search_active: false,
            detail_search_query: String::new(),
            detail_search_input: String::new(),
            detail_search_matches: Vec::new(),
            detail_search_match_index: 0,
            detail_search_saved_match_index: 0,
            detail_search_is_fuzzy: false,
            detail_content_width: 76,
        }
    }

    /// Number of tabs available in the request detail view.
    /// Returns 4 when tunnel response data is present (Info, Headers, Body, Response),
    /// otherwise 3 (Info, Headers, Body).
    fn num_detail_tabs(&self) -> usize {
        if self.selected_tunnel_response.is_some() {
            4
        } else {
            3
        }
    }

    /// Return the body text of the currently selected request (full body or preview).
    pub(crate) fn selected_body_text(&self) -> Option<&str> {
        self.selected_request
            .as_ref()
            .and_then(|r| r.body.as_deref().or(r.body_preview.as_deref()))
    }

    pub fn document(&self, width: usize) -> std::cell::Ref<'_, Document> {
        let width = width.max(1);
        if !self.document.borrow().current(self, width) {
            self.document.replace(Document::build(self, width));
        }
        let active = self.active_detail_search_match();
        if self.document.borrow().active != active {
            self.document.borrow_mut().activate(active);
        }
        self.document.borrow()
    }

    fn max_scroll(&self) -> usize {
        self.document(self.detail_content_width)
            .lines
            .len()
            .saturating_sub(self.viewport_height)
    }

    fn reset_detail_scroll(&mut self) {
        self.detail_scroll = 0;
        self.detail_at_end = false;
    }

    fn scroll(&mut self, key: KeyCode) {
        let step = self.viewport_height.saturating_sub(1).max(1);
        self.detail_scroll = match key {
            KeyCode::Up | KeyCode::Char('k') => self.detail_scroll.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.detail_scroll + 1,
            KeyCode::PageUp => self.detail_scroll.saturating_sub(step),
            KeyCode::PageDown => self.detail_scroll + step,
            KeyCode::Home => 0,
            KeyCode::End => usize::MAX,
            _ => return,
        }
        .min(self.max_scroll());
        self.detail_at_end = key == KeyCode::End;
    }

    pub(crate) fn detail_search_text(&self) -> &str {
        if self.detail_search_active {
            &self.detail_search_input
        } else {
            &self.detail_search_query
        }
    }

    pub(crate) fn detail_search_matches(&self) -> &[DetailSearchTarget] {
        &self.detail_search_matches
    }

    pub(crate) fn active_detail_search_match(&self) -> Option<DetailSearchTarget> {
        self.detail_search_matches
            .get(self.detail_search_match_index)
            .copied()
    }

    pub(crate) fn detail_search_progress(&self) -> Option<(usize, usize)> {
        if self.detail_search_text().is_empty() {
            None
        } else {
            Some((
                self.detail_search_match_index
                    .min(self.detail_search_matches.len().saturating_sub(1))
                    + usize::from(!self.detail_search_matches.is_empty()),
                self.detail_search_matches.len(),
            ))
        }
    }

    pub(crate) fn detail_search_is_fuzzy(&self) -> bool {
        self.detail_search_is_fuzzy
    }

    pub fn has_live_clock(&self) -> bool {
        match self.state {
            AppState::Tunneling => {
                self.guest_expires_at.is_some()
                    || (self.tunnel_connected && self.tunnel_connected_at.is_some())
                    || self
                        .selected_tunnel_request()
                        .is_some_and(|r| r.status.is_none() && r.error.is_none())
            }
            AppState::Listening => self
                .selected_listener_id()
                .and_then(|id| self.listening_activity.get(&id))
                .is_some_and(|a| a.delivery.is_none()),
            _ => false,
        }
    }

    pub fn split_open(&self) -> bool {
        self.split_available && self.tunnel_expanded_request_id.is_some()
    }

    pub fn set_viewport(&mut self, width: u16, height: u16) {
        self.split_available = width >= 120 && height >= 20;
        let content_width = usize::from(width.saturating_sub(4)).max(1);
        let content_height = usize::from(height.saturating_sub(
            5 + u16::from(self.available_update.is_some()) + self.tab_height(height),
        ))
        .max(1);
        if self.detail_content_width == content_width && self.viewport_height == content_height {
            return;
        }
        self.detail_content_width = content_width;
        self.viewport_height = content_height;
        if matches!(
            self.state,
            AppState::ShowRequestDetail | AppState::ForwardResult
        ) {
            if self.detail_at_end {
                self.detail_scroll = self.max_scroll();
            } else if self.active_detail_search_match().is_some()
                && matches!(self.state, AppState::ShowRequestDetail)
            {
                self.scroll_to_active_detail_search_match();
            } else {
                self.detail_scroll = self.detail_scroll.min(self.max_scroll());
            }
        }
    }

    pub fn tab_height(&self, height: u16) -> u16 {
        if matches!(self.state, AppState::ForwardResult) {
            0
        } else if height < 18 {
            1
        } else {
            3
        }
    }

    fn clear_detail_search(&mut self) {
        self.detail_search_active = false;
        self.detail_search_query.clear();
        self.detail_search_input.clear();
        self.detail_search_matches.clear();
        self.detail_search_match_index = 0;
        self.detail_search_saved_match_index = 0;
        self.detail_search_is_fuzzy = false;
        self.reset_detail_scroll();
    }

    fn detail_targets_matching<F>(&self, matches: F) -> Vec<DetailSearchTarget>
    where
        F: Fn(&str) -> bool,
    {
        let mut targets = Vec::new();

        match self.current_tab {
            0 => {
                for (index, (label, value)) in
                    crate::detail::info_fields(self).into_iter().enumerate()
                {
                    if matches(label) || matches(&value) {
                        targets.push(DetailSearchTarget::Info(index));
                    }
                }
            }
            1 => {
                if let Some(request) = &self.selected_request {
                    for (index, (key, value)) in sorted_headers(&request.headers).iter().enumerate()
                    {
                        if matches(key) || matches(value) {
                            targets.push(DetailSearchTarget::RequestHeader(index));
                        }
                    }
                }
            }
            2 => {
                if let Some(body) = self.selected_body_text() {
                    let display_body = JsonHighlighter::format_json_for_display(body);
                    for (index, line) in display_body.lines().enumerate() {
                        if matches(line) {
                            targets.push(DetailSearchTarget::RequestBody(index));
                        }
                    }
                }
            }
            3 => {
                let Some(response) = &self.selected_tunnel_response else {
                    return targets;
                };
                let status = response.status_text();
                if matches("Status") || matches(&status) {
                    targets.push(DetailSearchTarget::ResponseStatus(0));
                }

                let duration = response
                    .duration_ms
                    .map(|duration| format!("{duration}ms"))
                    .unwrap_or_else(|| "-".to_string());
                if matches("Duration") || matches(&duration) {
                    targets.push(DetailSearchTarget::ResponseStatus(1));
                }

                if let Some(error) = &response.error
                    && (matches("Error") || matches(error))
                {
                    targets.push(DetailSearchTarget::ResponseStatus(2));
                }

                for (index, (key, value)) in sorted_headers(&response.headers).iter().enumerate() {
                    if matches(key) || matches(value) {
                        targets.push(DetailSearchTarget::ResponseHeader(index));
                    }
                }

                if let Some(body) = &response.body {
                    let display_body = JsonHighlighter::format_json_for_display(body);
                    for (index, line) in display_body.lines().enumerate() {
                        if matches(line) {
                            targets.push(DetailSearchTarget::ResponseBody(index));
                        }
                    }
                }
            }
            _ => {}
        }

        targets
    }

    fn refresh_detail_search_matches(&mut self) {
        self.detail_search_matches.clear();
        self.detail_search_match_index = 0;
        self.detail_search_is_fuzzy = false;

        let query = self.detail_search_text().to_string();
        if query.is_empty() {
            self.reset_detail_scroll();
            return;
        }

        let pattern = ExactPattern::new(&query);
        self.detail_search_matches =
            self.detail_targets_matching(|text| pattern.ends(text).next().is_some());
        if self.detail_search_matches.is_empty() {
            self.detail_search_matches =
                self.detail_targets_matching(|text| fuzzy_matches(text, &query));
            self.detail_search_is_fuzzy = !self.detail_search_matches.is_empty();
        }

        self.reset_detail_scroll();
        self.scroll_to_active_detail_search_match();
    }

    fn scroll_to_active_detail_search_match(&mut self) {
        if self.active_detail_search_match().is_none() {
            return;
        }
        let doc = self.document(self.detail_content_width);
        let row = doc.active_row.unwrap_or(0);
        let max = doc.lines.len().saturating_sub(self.viewport_height);
        drop(doc);
        self.detail_at_end = false;
        self.detail_scroll = row.saturating_sub(self.viewport_height / 3).min(max);
    }

    fn move_detail_search_match(&mut self, forward: bool) {
        let match_count = self.detail_search_matches.len();
        if match_count == 0 {
            return;
        }

        self.detail_search_match_index = if forward {
            (self.detail_search_match_index + 1) % match_count
        } else {
            self.detail_search_match_index
                .checked_sub(1)
                .unwrap_or(match_count - 1)
        };
        self.scroll_to_active_detail_search_match();
    }

    pub fn handle_key_event(&mut self, key: KeyEvent) -> Result<()> {
        if key.kind != KeyEventKind::Press {
            return Ok(());
        }

        // Route modified keys first so Ctrl+R can never fall through to replay.
        if key.modifiers.intersects(
            KeyModifiers::CONTROL
                | KeyModifiers::ALT
                | KeyModifiers::SUPER
                | KeyModifiers::HYPER
                | KeyModifiers::META,
        ) {
            if key.modifiers == KeyModifiers::CONTROL {
                match key.code {
                    KeyCode::Char('c' | 'C') => self.should_quit = true,
                    KeyCode::Char('r' | 'R')
                        if !self.help_open
                            && !self.search_active
                            && !self.detail_search_active
                            && (matches!(self.state, AppState::Tunneling)
                                || (matches!(self.state, AppState::ShowRequestDetail)
                                    && self.detail_return_state
                                        == Some(DetailReturnTarget::Tunneling))) =>
                    {
                        self.tunnel_actions_open = false;
                        self.request_tunnel_reconnect();
                    }
                    _ => {}
                }
            }
            return Ok(());
        }
        if self.help_open {
            match key.code {
                KeyCode::Char('q' | 'Q') => self.should_quit = true,
                KeyCode::Char('?') | KeyCode::Esc => self.help_open = false,
                KeyCode::Home => self.help_scroll.set(0),
                KeyCode::End => self.help_scroll.set(usize::MAX),
                KeyCode::Up | KeyCode::Char('k') => self
                    .help_scroll
                    .set(self.help_scroll.get().saturating_sub(1)),
                KeyCode::Down | KeyCode::Char('j') => self
                    .help_scroll
                    .set(self.help_scroll.get().saturating_add(1)),
                KeyCode::PageUp => self
                    .help_scroll
                    .set(self.help_scroll.get().saturating_sub(self.viewport_height)),
                KeyCode::PageDown => self
                    .help_scroll
                    .set(self.help_scroll.get().saturating_add(self.viewport_height)),
                _ => {}
            }
            return Ok(());
        }
        if key.code == KeyCode::Char('?')
            && !self.search_active
            && !self.detail_search_active
            && !matches!(self.state, AppState::InputForwardUrl)
        {
            self.help_scroll.set(0);
            self.help_open = true;
            return Ok(());
        }
        if matches!(self.state, AppState::ShowRequestDetail) && self.detail_search_active {
            match key.code {
                KeyCode::Esc => {
                    self.detail_search_active = false;
                    self.detail_search_input.clear();
                    let saved_match_index = self.detail_search_saved_match_index;
                    self.refresh_detail_search_matches();
                    if !self.detail_search_matches.is_empty() {
                        self.detail_search_match_index =
                            saved_match_index.min(self.detail_search_matches.len() - 1);
                        self.scroll_to_active_detail_search_match();
                    }
                }
                KeyCode::Enter => {
                    self.detail_search_query = std::mem::take(&mut self.detail_search_input);
                    self.detail_search_active = false;
                }
                KeyCode::Backspace => {
                    backspace(&mut self.detail_search_input);
                    self.refresh_detail_search_matches();
                }
                KeyCode::Char(c) => {
                    self.detail_search_input.push(c);
                    self.refresh_detail_search_matches();
                }
                _ => {}
            }
            return Ok(());
        }

        if matches!(self.state, AppState::Tunneling)
            && !self.search_active
            && matches!(
                key.code,
                KeyCode::Up
                    | KeyCode::Down
                    | KeyCode::Home
                    | KeyCode::End
                    | KeyCode::PageUp
                    | KeyCode::PageDown
                    | KeyCode::Tab
                    | KeyCode::Char('j' | 'k' | '/')
            )
        {
            self.tunnel_selection_lost = false;
        }
        match &self.state {
            AppState::ShowRequestDetail => match key.code {
                KeyCode::Char('q' | 'Q') => {
                    self.should_quit = true;
                }
                KeyCode::Esc if !self.detail_search_query.is_empty() => {
                    self.clear_detail_search();
                }
                KeyCode::Char('b' | 'B') | KeyCode::Esc => {
                    if self.detail_return_state == Some(DetailReturnTarget::Tunneling)
                        && self.tunnel_expanded_request_id.is_some()
                    {
                        self.tunnel_preview_tab = self.current_tab;
                    }
                    self.current_tab = 0;
                    self.expired_delivery = None;
                    self.clear_detail_search();
                    self.selected_tunnel_response = None;
                    self.state = match self.detail_return_state {
                        Some(DetailReturnTarget::Tunneling) => AppState::Tunneling,
                        _ => AppState::Listening,
                    };
                    self.detail_return_state = None;
                }
                KeyCode::Char('f' | 'F' | 'e' | 'E')
                    if self.detail_return_state == Some(DetailReturnTarget::Tunneling) =>
                {
                    self.set_status_feedback(
                        FeedbackKind::Warning,
                        "Tunnel details are previews. Use R for exact local replay.",
                    );
                }
                KeyCode::Char('r' | 'R')
                    if self.detail_return_state == Some(DetailReturnTarget::Tunneling) =>
                {
                    let replay = self.replay_for_request(self.detail_tunnel_request());
                    if let Ok(input) = replay {
                        self.tunnel_replay_requested = Some(input);
                        self.state = AppState::Tunneling;
                        self.detail_return_state = None;
                        self.selected_tunnel_response = None;
                        self.clear_detail_search();
                        self.set_tunnel_feedback(
                            FeedbackKind::Info,
                            "Replaying selected request...",
                        );
                    } else if let Err(message) = replay {
                        self.set_status_feedback(FeedbackKind::Warning, message);
                    }
                }
                KeyCode::Char('f' | 'F' | 'r' | 'R')
                    if self
                        .selected_request
                        .as_ref()
                        .is_some_and(|r| r.replay_body().is_err()) =>
                {
                    self.set_status_feedback(
                        FeedbackKind::Warning,
                        "Incomplete body. Use e for JSON export.",
                    );
                }
                KeyCode::Char('f' | 'F') => {
                    self.forward_url_input.clear();
                    self.status_message = None;
                    self.state = AppState::InputForwardUrl;
                }
                KeyCode::Char('r' | 'R') => {
                    if let Some(target) = self.last_forward_url().map(str::to_owned) {
                        self.begin_forward(target);
                    } else {
                        self.set_status_feedback(
                            FeedbackKind::Warning,
                            "Press f to forward this request before replaying.",
                        );
                    }
                }
                KeyCode::Char('e' | 'E') if self.selected_request.is_some() => {
                    self.state = AppState::ExportMenu;
                }
                KeyCode::Char('/') => {
                    self.detail_search_active = true;
                    self.detail_search_input = self.detail_search_query.clone();
                    self.detail_search_saved_match_index = self.detail_search_match_index;
                }
                KeyCode::Tab | KeyCode::Right => {
                    self.current_tab = (self.current_tab + 1) % self.num_detail_tabs();
                    self.refresh_detail_search_matches();
                }
                KeyCode::BackTab | KeyCode::Left => {
                    let num_tabs = self.num_detail_tabs();
                    self.current_tab = if self.current_tab == 0 {
                        num_tabs - 1
                    } else {
                        self.current_tab - 1
                    };
                    self.refresh_detail_search_matches();
                }
                KeyCode::Char(c @ ('[' | ']'))
                    if self.detail_return_state == Some(DetailReturnTarget::Tunneling) =>
                {
                    self.jump_route(c == ']');
                }
                KeyCode::Char('n') if !self.detail_search_query.is_empty() => {
                    self.move_detail_search_match(true);
                }
                KeyCode::Char('N') if !self.detail_search_query.is_empty() => {
                    self.move_detail_search_match(false);
                }
                key => self.scroll(key),
            },
            AppState::Listening => {
                if self.search_active {
                    self.edit_filter(key.code);
                } else {
                    match key.code {
                        KeyCode::Esc if !self.search_query.is_empty() => {
                            self.search_query.clear();
                            self.follow_listening();
                        }
                        KeyCode::Char('q' | 'Q') | KeyCode::Esc => self.should_quit = true,
                        KeyCode::Char('/') => {
                            self.start_filter();
                        }
                        KeyCode::End => self.follow_listening(),
                        KeyCode::Home
                        | KeyCode::PageUp
                        | KeyCode::PageDown
                        | KeyCode::Up
                        | KeyCode::Down
                        | KeyCode::Char('j' | 'k') => {
                            let last = self.visible_listening_indices().len().saturating_sub(1);
                            self.selected_request_index = match key.code {
                                KeyCode::Home => 0,
                                KeyCode::PageUp => self.selected_request_index.saturating_sub(10),
                                KeyCode::PageDown => self.selected_request_index + 10,
                                KeyCode::Up | KeyCode::Char('k') => {
                                    self.selected_request_index.saturating_sub(1)
                                }
                                _ => self.selected_request_index + 1,
                            }
                            .min(last);
                            self.listening_follow = false;
                        }
                        KeyCode::Enter => {
                            let filtered = self.visible_listening_indices();
                            if let Some(&real_index) = filtered.get(self.selected_request_index)
                                && let Some(request) = self.listening_requests.get(real_index)
                            {
                                self.selected_request = Some(request.clone());
                                self.expired_delivery = None;
                                *self.document.get_mut() = Document::default();
                                self.listening_follow = false;
                                self.attempted_forward = None;
                                self.forward_url_input.clear();
                                self.forward_result = None;
                                self.status_message = None;
                                self.current_tab = 0;
                                self.clear_detail_search();
                                self.detail_return_state = Some(DetailReturnTarget::Listening);
                                self.state = AppState::ShowRequestDetail;
                            }
                        }
                        _ => {}
                    }
                }
            }
            AppState::Tunneling => match key.code {
                KeyCode::Char('g' | 'G')
                    if self.guest_route_id.is_some() && !self.search_active =>
                {
                    if let Some(command) = self.guest_claim_command() {
                        self.copy_tunnel_text_to_clipboard(
                            &command,
                            "Claim command copied. Sign in, then run it before expiry.",
                        );
                    } else {
                        self.set_tunnel_feedback(FeedbackKind::Warning, "Guest route expired");
                    }
                    self.tunnel_actions_open = false;
                }
                _ if self.tunnel_actions_open => {
                    match key.code {
                        KeyCode::Esc | KeyCode::Char('a') | KeyCode::Char('A') => {}
                        KeyCode::Char('q' | 'Q') => {
                            self.should_quit = true;
                        }
                        KeyCode::Char('d') | KeyCode::Char('D') => {
                            self.open_selected_tunnel_request_detail();
                        }
                        KeyCode::Char('r') | KeyCode::Char('R') => {
                            self.request_selected_tunnel_replay();
                        }
                        KeyCode::Char('c') | KeyCode::Char('C') => {
                            self.copy_tunnel_base_url();
                        }
                        KeyCode::Char('u') | KeyCode::Char('U') => {
                            self.copy_selected_tunnel_request_url();
                        }
                        KeyCode::Char('i') | KeyCode::Char('I') => {
                            self.copy_selected_tunnel_request_id();
                        }
                        KeyCode::Char('p') | KeyCode::Char('P') => {
                            self.toggle_selected_tunnel_request_pin();
                        }
                        KeyCode::Tab => {
                            self.toggle_tunnel_pinned_view();
                        }
                        _ => return Ok(()),
                    }
                    self.tunnel_actions_open = false;
                }
                _ if self.search_active => {
                    self.edit_filter(key.code);
                }
                KeyCode::Char('!') => self.history_warning = false,
                _ if self.tunnel_selection_lost
                    && matches!(
                        key.code,
                        KeyCode::Char(
                            'a' | 'A' | 'd' | 'D' | 'i' | 'I' | 'u' | 'U' | 'r' | 'R' | 'p' | 'P'
                        ) | KeyCode::Enter
                    ) =>
                {
                    self.set_tunnel_feedback(
                        FeedbackKind::Warning,
                        "Selection expired. Use arrows to reselect.",
                    );
                }
                KeyCode::Esc if self.tunnel_expanded_request_id.is_some() => {
                    self.tunnel_expanded_request_id = None;
                }
                KeyCode::Esc if !self.search_query.is_empty() => {
                    self.search_query.clear();
                    self.tunnel_selected_index = 0;
                    self.tunnel_expanded_request_id = None;
                }
                KeyCode::Char('q' | 'Q') | KeyCode::Esc => {
                    self.should_quit = true;
                }
                KeyCode::Char('/') => {
                    self.start_filter();
                    self.tunnel_selected_index = 0;
                    self.tunnel_expanded_request_id = None;
                    self.tunnel_actions_open = false;
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    self.select_tunnel_row(self.tunnel_selected_index.saturating_sub(1));
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    self.select_tunnel_row(self.tunnel_selected_index.saturating_add(1));
                }
                KeyCode::PageUp => {
                    self.select_tunnel_row(self.tunnel_selected_index.saturating_sub(10));
                }
                KeyCode::PageDown => {
                    self.select_tunnel_row(self.tunnel_selected_index.saturating_add(10));
                }
                KeyCode::Home => {
                    self.tunnel_selected_index = 0;
                    self.tunnel_expanded_request_id = None;
                }
                KeyCode::End => self.select_tunnel_row(usize::MAX),
                KeyCode::Char(c @ ('[' | ']')) if !self.tunnel_selection_lost => {
                    self.jump_route(c == ']');
                }
                KeyCode::Left | KeyCode::Right if self.split_open() => {
                    let step = if key.code == KeyCode::Left { 3 } else { 1 };
                    self.tunnel_preview_tab = (self.tunnel_preview_tab + step) % 4;
                }
                KeyCode::Tab => {
                    self.toggle_tunnel_pinned_view();
                }
                KeyCode::Enter => {
                    self.toggle_selected_tunnel_request_expansion();
                }
                KeyCode::Char('d') | KeyCode::Char('D') => {
                    self.open_selected_tunnel_request_detail();
                }
                KeyCode::Char('a') | KeyCode::Char('A') => {
                    self.tunnel_actions_open = true;
                }
                KeyCode::Char('r') | KeyCode::Char('R') => {
                    self.request_selected_tunnel_replay();
                }
                KeyCode::Char('c') | KeyCode::Char('C') => {
                    self.copy_tunnel_base_url();
                }
                KeyCode::Char('u') | KeyCode::Char('U') => {
                    self.copy_selected_tunnel_request_url();
                }
                KeyCode::Char('i') | KeyCode::Char('I') => {
                    self.copy_selected_tunnel_request_id();
                }
                KeyCode::Char('p') | KeyCode::Char('P') => {
                    self.toggle_selected_tunnel_request_pin();
                }
                _ => {}
            },
            AppState::ExportMenu => match key.code {
                KeyCode::Char('1' | 'c' | 'C') => {
                    if let Some(request) = &self.selected_request {
                        let request_id = request.id.clone();
                        match self.listener_curl(request) {
                            Ok(curl) => self.copy_or_save_export(
                                &curl,
                                &request_id,
                                "sh",
                                "cURL command copied to clipboard.",
                            ),
                            Err(error) => {
                                self.set_status_feedback(FeedbackKind::Warning, error.to_string())
                            }
                        }
                    }
                    self.state = AppState::ShowRequestDetail;
                }
                KeyCode::Char('2' | 'j' | 'J') => {
                    if let Some(request) = &self.selected_request {
                        let request_id = request.id.clone();
                        match Self::generate_json_export(request) {
                            Ok(json) => {
                                self.copy_or_save_export(
                                    &json,
                                    &request_id,
                                    "json",
                                    "JSON copied to clipboard.",
                                );
                            }
                            Err(e) => {
                                self.set_status_feedback(
                                    FeedbackKind::Error,
                                    format!("Failed to serialize request: {e}"),
                                );
                            }
                        }
                    }
                    self.state = AppState::ShowRequestDetail;
                }
                KeyCode::Esc => {
                    self.state = AppState::ShowRequestDetail;
                }
                _ => {}
            },
            AppState::InputForwardUrl => match key.code {
                KeyCode::Enter => {
                    self.begin_forward(self.forward_url_input.clone());
                }
                KeyCode::Char(c) => {
                    self.forward_url_input.push(c);
                    self.status_message = None;
                }
                KeyCode::Backspace => {
                    backspace(&mut self.forward_url_input);
                    self.status_message = None;
                }
                KeyCode::Esc => {
                    self.forward_url_input.clear();
                    self.status_message = None;
                    self.state = AppState::ShowRequestDetail;
                    self.refresh_detail_search_matches();
                }
                _ => {}
            },
            AppState::ForwardingRequest => {
                if matches!(key.code, KeyCode::Char('q' | 'Q') | KeyCode::Esc) {
                    self.should_quit = true;
                }
            }
            AppState::ForwardResult => match key.code {
                KeyCode::Char('q' | 'Q') => {
                    self.should_quit = true;
                }
                KeyCode::Char('b' | 'B') | KeyCode::Esc => {
                    self.state = AppState::ShowRequestDetail;
                    self.refresh_detail_search_matches();
                }
                key => self.scroll(key),
            },
            AppState::Error { .. } => match key.code {
                KeyCode::Char('q' | 'Q') => {
                    self.should_quit = true;
                }
                KeyCode::Char('b' | 'B') | KeyCode::Esc => {
                    self.state = AppState::ShowRequestDetail;
                    self.refresh_detail_search_matches();
                }
                KeyCode::Char('r' | 'R') => {
                    if let Some(url) = self.attempted_url().map(str::to_owned) {
                        self.begin_forward(url);
                    } else {
                        self.set_status_feedback(
                            FeedbackKind::Warning,
                            "Retry unavailable: return to the request and set a valid target URL.",
                        );
                    }
                }
                _ => {}
            },
        }

        Ok(())
    }

    #[cfg(test)]
    pub fn is_valid_url(&self, url: &str) -> bool {
        TargetPolicy::validate_manual(url).is_ok()
    }

    fn selected_target<'a>(&self, target: &'a Option<(String, String)>) -> Option<&'a str> {
        let (id, url) = target.as_ref()?;
        (self.selected_request.as_ref()?.id == *id).then_some(url.as_str())
    }

    pub fn last_forward_url(&self) -> Option<&str> {
        self.selected_target(&self.last_forward)
    }

    pub fn attempted_url(&self) -> Option<&str> {
        self.selected_target(&self.attempted_forward)
    }

    #[cfg(test)]
    pub(crate) fn seed_forward_attempt(&mut self, url: &str) {
        self.attempted_forward = Some((
            self.selected_request.as_ref().unwrap().id.clone(),
            url.into(),
        ));
    }

    fn begin_forward(&mut self, url: String) {
        let Some(request) = &self.selected_request else {
            return;
        };
        if let Err(error) = request.replay_body() {
            self.set_status_feedback(FeedbackKind::Warning, error.to_string());
        } else if let Err(error) = TargetPolicy::validate_manual(&url) {
            self.set_status_feedback(FeedbackKind::Error, error.to_string());
        } else {
            self.attempted_forward = Some((request.id.clone(), url));
            self.forward_url_input.clear();
            self.forward_result = None;
            self.status_message = None;
            self.state = AppState::ForwardingRequest;
        }
    }

    pub fn finish_forward(&mut self, id: &str, result: Result<ForwardResponse>) {
        if !matches!(self.state, AppState::ForwardingRequest)
            || self.selected_request.as_ref().is_none_or(|r| r.id != id)
        {
            return;
        }
        match result {
            Ok(response) => {
                // A received HTTP response confirms delivery even for redirects and errors.
                if response.status_code.is_some() {
                    self.last_forward.clone_from(&self.attempted_forward);
                }
                self.reset_detail_scroll();
                *self.document.get_mut() = Document::default();
                self.forward_result = Some(response);
                self.state = AppState::ForwardResult;
            }
            Err(error) => {
                self.state = AppState::Error {
                    message: format!("Forward failed: {error}"),
                    hint: Some("Check the destination before retrying.".into()),
                };
            }
        }
    }

    pub fn export_url(&self, request: &WebhookRequest) -> Result<reqwest::Url> {
        let url = if let Some(target) = self.last_forward_url() {
            TargetPolicy::listener_url(target, "")?
        } else {
            TargetPolicy::listener_url(
                &self.listening_target,
                request.path.as_deref().unwrap_or(&request.url),
            )?
        };
        Ok(request.with_query(url))
    }

    pub fn listener_curl(&self, request: &WebhookRequest) -> Result<String> {
        Self::generate_curl(request, self.export_url(request)?.as_str())
    }

    fn generate_curl(request: &WebhookRequest, url: &str) -> Result<String> {
        let body = request
            .curl_body()
            .map_err(|why| anyhow::anyhow!("{why}. Use JSON export."))?;
        let mut parts = vec![format!(
            "curl --request {} --url {} --globoff",
            shell_quote(&request.method),
            shell_quote(url)
        )];
        let mut headers: Vec<_> = request.replay_headers().collect();
        headers.sort_unstable();
        for (key, value) in headers {
            parts.push(format!(
                "  --header {}",
                shell_quote(&format!("{key}: {value}"))
            ));
        }
        if !body.is_empty() {
            parts.push(format!("  --data-raw {}", shell_quote(body)));
        }
        Ok(parts.join(SHELL_LINE_CONTINUATION))
    }

    pub fn generate_json_export(request: &WebhookRequest) -> Result<String> {
        let mut export = serde_json::to_value(request)?;
        export["body_state"] = request.captured_body().state().into();
        Ok(serde_json::to_string_pretty(&export)?)
    }

    fn export_filename(request_id: &str, extension: &str) -> String {
        let safe_id = request_id
            .chars()
            .map(|character| {
                if character.is_ascii_alphanumeric() || matches!(character, '-' | '_') {
                    character
                } else {
                    '_'
                }
            })
            .collect::<String>();
        format!("hooklistener-{safe_id}.{extension}")
    }

    fn save_export_fallback(content: &str, request_id: &str, extension: &str) -> Result<PathBuf> {
        Self::save_export_to_directory(content, request_id, extension, &std::env::current_dir()?)
    }

    fn save_export_to_directory(
        content: &str,
        request_id: &str,
        extension: &str,
        directory: &Path,
    ) -> Result<PathBuf> {
        let path = directory.join(Self::export_filename(request_id, extension));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);

        let mut file = options.open(&path)?;
        file.write_all(content.as_bytes())?;
        file.sync_all()?;
        Ok(path)
    }

    fn copy_or_save_export(
        &mut self,
        content: &str,
        request_id: &str,
        extension: &str,
        success_message: &'static str,
    ) {
        match arboard::Clipboard::new().and_then(|mut clipboard| clipboard.set_text(content)) {
            Ok(()) => self.set_status_feedback(FeedbackKind::Success, success_message),
            Err(clipboard_error) => {
                match Self::save_export_fallback(content, request_id, extension) {
                    Ok(path) => self.set_status_feedback(
                        FeedbackKind::Warning,
                        format!(
                            "Clipboard unavailable; saved export to {}.",
                            path.display()
                        ),
                    ),
                    Err(file_error) => self.set_status_feedback(
                        FeedbackKind::Error,
                        format!(
                            "Export failed: clipboard unavailable ({clipboard_error}); file write failed ({file_error})."
                        ),
                    ),
                }
            }
        }
    }

    fn selected_listener_id(&self) -> Option<String> {
        self.visible_listening_indices()
            .get(self.selected_request_index)
            .map(|&i| self.listening_requests[i].id.clone())
    }

    fn start_filter(&mut self) {
        self.saved_filter.clone_from(&self.search_query);
        self.saved_filter_selection = match self.state {
            AppState::Listening if !self.listening_follow => self.selected_listener_id(),
            AppState::Tunneling => self.selected_tunnel_request_id(),
            _ => None,
        };
        self.search_active = true;
    }

    fn select_filtered(&mut self, restore: Option<String>) {
        if matches!(self.state, AppState::Listening) {
            if let Some(id) = restore
                && let Some(index) = self
                    .visible_listening_indices()
                    .iter()
                    .position(|&i| self.listening_requests[i].id == id)
            {
                self.selected_request_index = index;
                self.listening_follow = false;
            } else {
                self.follow_listening();
            }
        } else {
            self.tunnel_selected_index = restore
                .as_ref()
                .and_then(|id| self.find_visible_tunnel_request_position(id))
                .unwrap_or(0);
            self.tunnel_expanded_request_id = None;
        }
    }

    fn edit_filter(&mut self, code: KeyCode) {
        let mut restore = None;
        match code {
            KeyCode::Esc => {
                self.search_active = false;
                self.search_query = std::mem::take(&mut self.saved_filter);
                restore = self.saved_filter_selection.take();
            }
            KeyCode::Enter => {
                self.search_active = false;
                self.saved_filter.clear();
                self.saved_filter_selection = None;
            }
            KeyCode::Backspace => backspace(&mut self.search_query),
            KeyCode::Char(c) => self.search_query.push(c),
            _ => return,
        }
        self.select_filtered(restore);
    }

    // Treat a bracketed paste as a single edit. Neither action keys nor a
    // trailing newline in clipboard text may dispatch a request.
    pub fn handle_paste(&mut self, text: &str) {
        if self.help_open {
            return;
        }
        let text = text.trim_end_matches(['\r', '\n']);
        if text.chars().any(char::is_control) {
            let message = "Paste a single line without control characters.";
            if matches!(self.state, AppState::Tunneling) {
                self.set_tunnel_feedback(FeedbackKind::Warning, message);
            } else {
                self.set_status_feedback(FeedbackKind::Warning, message);
            }
            return;
        }
        match self.state {
            AppState::InputForwardUrl => {
                self.forward_url_input.push_str(text);
                self.status_message = None;
            }
            AppState::ShowRequestDetail if self.detail_search_active => {
                self.detail_search_input.push_str(text);
                self.refresh_detail_search_matches();
            }
            AppState::Listening | AppState::Tunneling if self.search_active => {
                self.search_query.push_str(text);
                self.select_filtered(None);
            }
            _ => {}
        }
    }

    fn follow_listening(&mut self) {
        self.listening_follow = true;
        self.selected_request_index = self.visible_listening_indices().len().saturating_sub(1);
    }

    #[cfg(test)]
    fn filter_requests(requests: &VecDeque<WebhookRequest>, query: &str) -> Vec<usize> {
        Matches::default().listener_indices(requests, query, &HashMap::new())
    }

    pub fn visible_listening_indices(&self) -> Vec<usize> {
        self.listener_matches.borrow_mut().listener_indices(
            &self.listening_requests,
            &self.search_query,
            &self.listening_activity,
        )
    }

    pub fn push_listening_request(&mut self, mut request: WebhookRequest) {
        let selected = if self.listening_follow {
            None
        } else {
            self.selected_listener_id()
        };

        // Never put presentation markers in a replayable payload. Copy only the
        // retained prefix so a huge allocation cannot survive behind a short slice.
        if let Some(full) = request.body.take() {
            if full.len() > MAX_BODY_SIZE {
                request.body_preview =
                    Some(full[..full.floor_char_boundary(MAX_BODY_SIZE)].to_owned());
            } else {
                request.body = Some(full);
                request.body_preview = None;
            }
        } else if let Some(preview) = &mut request.body_preview {
            preview.truncate(preview.floor_char_boundary(MAX_BODY_SIZE));
            preview.shrink_to_fit();
        }

        self.listening_activity.insert(
            request.id.clone(),
            ListeningActivity {
                received_at: std::time::Instant::now(),
                delivery: None,
            },
        );
        self.listener_matches.get_mut().push(&request);
        self.listening_requests.push_back(request);
        self.listening_stats.total_requests += 1;
        while self.listening_requests.len() > MAX_LISTENING_REQUESTS
            || self.listener_matches.get_mut().over_budget()
        {
            let Some(expired) = self.listening_requests.pop_front() else {
                break;
            };
            self.listener_matches.get_mut().evict();
            let removed = self.listening_activity.remove(&expired.id);
            if self.inspecting_listener(&expired.id) {
                self.expired_delivery = removed.and_then(|activity| activity.delivery);
            }
        }
        self.reconcile_listener_selection(selected);
    }

    fn reconcile_listener_selection(&mut self, selected: Option<String>) {
        if self.listening_follow {
            self.follow_listening();
        } else {
            let filtered = self.visible_listening_indices();
            self.selected_request_index = filtered
                .iter()
                .position(|&i| Some(&self.listening_requests[i].id) == selected.as_ref())
                .unwrap_or(
                    self.selected_request_index
                        .min(filtered.len().saturating_sub(1)),
                );
        }
    }

    fn inspecting_listener(&self, id: &str) -> bool {
        self.detail_return_state == Some(DetailReturnTarget::Listening)
            && self.selected_request.as_ref().is_some_and(|r| r.id == id)
    }

    pub(crate) fn detail_delivery(&self) -> Option<&Delivery> {
        let request = self.selected_request.as_ref()?;
        self.listening_activity
            .get(&request.id)
            .and_then(|a| a.delivery.as_ref())
            .or(self.expired_delivery.as_ref())
    }

    fn refresh_live_detail(&mut self) {
        *self.document.get_mut() = Document::default();
        if !matches!(self.state, AppState::ShowRequestDetail) {
            return;
        }
        let at_end = self.detail_at_end;
        if !self.detail_search_text().is_empty() {
            self.refresh_detail_search_matches();
        }
        if at_end {
            self.scroll(KeyCode::End);
        }
    }

    pub fn record_delivery(&mut self, id: &str, delivery: Delivery) {
        match delivery.status {
            Some(200..=299) => self.listening_stats.successful_forwards += 1,
            Some(300..=399) => self.listening_stats.redirects += 1,
            _ => self.listening_stats.failed_forwards += 1,
        }
        let filtered = self.listener_matches.get_mut().filters_delivery();
        let selected = if filtered && !self.listening_follow {
            self.selected_listener_id()
        } else {
            None
        };
        if let Some(activity) = self.listening_activity.get_mut(id) {
            activity.delivery = Some(delivery);
            if filtered {
                self.reconcile_listener_selection(selected);
            }
        } else if self.inspecting_listener(id) {
            self.expired_delivery = Some(delivery);
        }
        if self.current_tab == 0 && self.inspecting_listener(id) {
            self.refresh_live_detail();
        }
    }

    #[cfg(test)]
    fn filter_tunnel_requests(requests: &VecDeque<TunnelRequest>, query: &str) -> Vec<usize> {
        let mut indices = Matches::default().indices(requests, query);
        indices.reverse();
        indices
    }

    pub fn visible_tunnel_request_indices(&self) -> Vec<usize> {
        let mut indices = self
            .tunnel_matches
            .borrow_mut()
            .indices(&self.tunnel_requests, &self.search_query);
        if self.tunnel_pinned_only {
            indices.retain(|&i| self.tunnel_requests[i].pinned);
        }
        indices.reverse();
        indices
    }

    fn find_visible_tunnel_request_position(&self, request_id: &str) -> Option<usize> {
        self.visible_tunnel_request_indices()
            .iter()
            .position(|request_index| {
                self.tunnel_requests
                    .get(*request_index)
                    .is_some_and(|request| request.request_id == request_id)
            })
    }

    fn selected_tunnel_request_index(&self) -> Option<usize> {
        self.visible_tunnel_request_indices()
            .get(self.tunnel_selected_index)
            .copied()
    }

    fn selected_tunnel_request(&self) -> Option<&TunnelRequest> {
        self.selected_tunnel_request_index()
            .and_then(|request_index| self.tunnel_requests.get(request_index))
    }

    fn selected_tunnel_request_id(&self) -> Option<String> {
        self.selected_tunnel_request()
            .map(|request| request.request_id.clone())
    }

    pub fn is_tunnel_follow_pinned(&self) -> bool {
        self.tunnel_selected_index != 0
            || self.tunnel_expanded_request_id.is_some()
            || self.tunnel_actions_open
            || self.help_open
            || self.detail_return_state == Some(DetailReturnTarget::Tunneling)
    }

    pub fn tunnel_pinned_count(&self) -> usize {
        self.tunnel_requests
            .iter()
            .filter(|request| request.pinned)
            .count()
    }

    fn tunnel_request_public_path(request: &TunnelRequest) -> String {
        format_path_with_query(&request.path, &request.query_string)
    }

    fn selected_tunnel_request_url(&self) -> Option<String> {
        let subdomain = self
            .tunnel_subdomain
            .as_deref()
            .map(str::trim)
            .filter(|subdomain| !subdomain.is_empty())?
            .trim_end_matches('/');
        let request = self.selected_tunnel_request()?;

        Some(format!(
            "https://{}{}",
            subdomain,
            Self::tunnel_request_public_path(request)
        ))
    }

    pub fn detail_tunnel_request(&self) -> Option<&TunnelRequest> {
        let selected = self.selected_request.as_ref()?;
        self.tunnel_requests
            .iter()
            .find(|r| r.request_id == selected.id)
    }

    fn replay_for_request(
        &self,
        request: Option<&TunnelRequest>,
    ) -> std::result::Result<Arc<TunnelReplayRequest>, &'static str> {
        let request = request.ok_or("No request selected to replay")?;
        if self.tunnel_replay_in_progress {
            return Err("Manual replay already in progress");
        }
        if let Some(input) = &request.replay_input {
            return Ok(input.clone());
        }
        Err(if request.status.is_none() && request.error.is_none() {
            "Wait for this request to finish before replaying"
        } else if request.error.is_some() {
            "Delivery failed or was interrupted. Check whether your handler ran before retrying."
        } else if self.tunnel_capture_replay {
            "No complete input saved. Replay needs a complete request within the body and header limits."
        } else {
            "Replay unavailable. Use --capture-replay for complete requests up to 64 KiB."
        })
    }

    fn request_selected_tunnel_replay(&mut self) {
        match self.replay_for_request(self.selected_tunnel_request()) {
            Ok(input) => {
                self.tunnel_replay_requested = Some(input);
                self.set_tunnel_feedback(FeedbackKind::Info, "Replaying selected request...");
            }
            Err(message) => self.set_tunnel_feedback(FeedbackKind::Warning, message),
        }
    }

    fn request_tunnel_reconnect(&mut self) {
        self.tunnel_reconnect_requested = true;
        self.tunnel_connected = false;
        self.tunnel_connected_at = None;
        self.tunnel_error = Some("Manual reconnect requested...".to_string());
        self.set_tunnel_feedback(FeedbackKind::Info, "Restarting tunnel connection...");
        if matches!(self.state, AppState::ShowRequestDetail) {
            self.set_status_feedback(FeedbackKind::Info, "Reconnecting tunnel…");
        }
    }

    pub fn guest_claim_command(&self) -> Option<String> {
        if self
            .guest_expires_at
            .is_some_and(|expiry| expiry <= UtcDateTime::now())
        {
            return None;
        }
        let route = self.guest_route_id?;
        Some(format!("hooklistener anon claim {route}"))
    }

    fn copy_tunnel_base_url(&mut self) {
        if let Some(subdomain) = &self.tunnel_subdomain {
            let url = format!("https://{}", subdomain);
            self.copy_tunnel_text_to_clipboard(&url, "Base URL copied to clipboard!");
        } else {
            self.set_tunnel_feedback(FeedbackKind::Warning, "Tunnel URL is not ready yet");
        }
    }

    fn copy_selected_tunnel_request_url(&mut self) {
        if let Some(url) = self.selected_tunnel_request_url() {
            self.copy_tunnel_text_to_clipboard(&url, "Request URL copied to clipboard!");
        } else {
            self.set_tunnel_feedback(FeedbackKind::Warning, "No request URL selected to copy");
        }
    }

    fn copy_selected_tunnel_request_id(&mut self) {
        if let Some(request_id) = self.selected_tunnel_request_id() {
            self.copy_tunnel_text_to_clipboard(&request_id, "Request ID copied to clipboard!");
        } else {
            self.set_tunnel_feedback(FeedbackKind::Warning, "No request ID selected to copy");
        }
    }

    fn toggle_selected_tunnel_request_pin(&mut self) {
        let Some(request_index) = self.selected_tunnel_request_index() else {
            self.set_tunnel_feedback(FeedbackKind::Warning, "No request selected to pin");
            return;
        };

        let Some(request) = self.tunnel_requests.get_mut(request_index) else {
            return;
        };
        request.pinned = !request.pinned;
        let request_id = request.request_id.clone();
        let pinned = request.pinned;
        self.tunnel_matches
            .get_mut()
            .changed(request_index, request);

        let status_message = if pinned {
            "Temporary pin · last 500 or 128 MiB"
        } else {
            "Request unpinned"
        };
        self.set_tunnel_feedback(FeedbackKind::Info, status_message);

        if let Some(position) = self.find_visible_tunnel_request_position(&request_id) {
            self.tunnel_selected_index = position;
        } else {
            self.clamp_tunnel_selection();
            if self.tunnel_expanded_request_id.as_deref() == Some(request_id.as_str()) {
                self.tunnel_expanded_request_id = None;
            }
        }
    }

    fn toggle_tunnel_pinned_view(&mut self) {
        let selected_request_id = self.selected_tunnel_request_id();
        self.tunnel_pinned_only = !self.tunnel_pinned_only;

        if let Some(selected_request_id) = selected_request_id
            && let Some(position) = self.find_visible_tunnel_request_position(&selected_request_id)
        {
            self.tunnel_selected_index = position;
        } else {
            self.clamp_tunnel_selection();
        }

        if let Some(expanded_id) = &self.tunnel_expanded_request_id
            && self
                .find_visible_tunnel_request_position(expanded_id)
                .is_none()
        {
            self.tunnel_expanded_request_id = None;
        }

        let status_message = if self.tunnel_pinned_only {
            "Showing pinned requests"
        } else {
            "Showing all requests"
        };
        self.set_tunnel_feedback(FeedbackKind::Info, status_message);
    }

    fn copy_tunnel_text_to_clipboard(&mut self, text: &str, success_message: &'static str) {
        match arboard::Clipboard::new().and_then(|mut cb| cb.set_text(text)) {
            Ok(_) => {
                self.set_tunnel_feedback(FeedbackKind::Success, success_message);
            }
            Err(e) => {
                self.set_tunnel_feedback(FeedbackKind::Error, format!("Failed to copy: {e}"));
            }
        }
    }

    pub fn set_tunnel_feedback(&mut self, kind: FeedbackKind, message: impl Into<String>) {
        self.tunnel_status_message = Some(FeedbackMessage::new(kind, message));
    }

    fn set_status_feedback(&mut self, kind: FeedbackKind, message: impl Into<String>) {
        self.status_message = Some(FeedbackMessage::new(kind, message));
    }

    fn clamp_tunnel_selection(&mut self) {
        let filtered_len = self.visible_tunnel_request_indices().len();
        if filtered_len == 0 {
            self.tunnel_selected_index = 0;
        } else {
            self.tunnel_selected_index = self.tunnel_selected_index.min(filtered_len - 1);
        }
    }

    pub fn push_tunnel_request(&mut self, request: TunnelRequest) {
        let selected_request_id = if self.is_tunnel_follow_pinned() {
            self.selected_tunnel_request_id()
        } else {
            None
        };

        self.tunnel_matches.get_mut().push(&request);
        self.tunnel_requests.push_back(request);
        self.trim_tunnel_history();
        self.reconcile_tunnel_selection(selected_request_id);
    }

    fn trim_tunnel_history(&mut self) {
        while self.tunnel_requests.len() > MAX_TUNNEL_REQUESTS
            || self.tunnel_matches.get_mut().over_budget()
        {
            let Some(expired) = self.tunnel_requests.pop_front() else {
                break;
            };
            self.tunnel_matches.get_mut().evict();
            if expired.pinned {
                self.set_tunnel_feedback(
                    FeedbackKind::Warning,
                    "Oldest pin expired from recent history.",
                );
            }
        }
    }

    fn reconcile_tunnel_selection(&mut self, previous: Option<String>) {
        if let Some(id) = previous.as_deref()
            && let Some(position) = self.find_visible_tunnel_request_position(id)
        {
            self.tunnel_selected_index = position;
            return;
        }
        // An open preview is an action target. Never silently retarget it on eviction.
        if (self.tunnel_actions_open || self.tunnel_expanded_request_id.is_some())
            && (previous.is_some() || self.selected_tunnel_request().is_some())
        {
            self.tunnel_actions_open = false;
            self.tunnel_selection_lost = true;
            self.set_tunnel_feedback(
                FeedbackKind::Warning,
                "Selection expired. Use arrows to reselect.",
            );
        }
        self.tunnel_expanded_request_id = None;
        self.clamp_tunnel_selection();
    }

    pub fn update_tunnel_request(&mut self, id: &str, update: impl FnOnce(&mut TunnelRequest)) {
        let Some(index) = self.tunnel_requests.iter().position(|r| r.request_id == id) else {
            return;
        };
        let selected = self.selected_tunnel_request_id();
        let request = &mut self.tunnel_requests[index];
        update(request);
        self.tunnel_matches.get_mut().changed(index, request);
        if self.detail_return_state == Some(DetailReturnTarget::Tunneling)
            && self.selected_request.as_ref().is_some_and(|r| r.id == id)
        {
            self.load_tunnel_snapshot(index);
            self.refresh_live_detail();
        }
        self.trim_tunnel_history();
        self.reconcile_tunnel_selection(selected);
    }

    fn select_tunnel_row(&mut self, requested: usize) {
        let visible = self.visible_tunnel_request_indices();
        let row = requested.min(visible.len().saturating_sub(1));
        if row == self.tunnel_selected_index {
            return;
        }
        self.tunnel_selected_index = row;
        self.tunnel_expanded_request_id = if self.split_open() {
            visible
                .get(row)
                .map(|&i| self.tunnel_requests[i].request_id.clone())
        } else {
            None
        };
    }

    fn jump_route(&mut self, older: bool) {
        let detail = matches!(self.state, AppState::ShowRequestDetail);
        let visible = self.visible_tunnel_request_indices();
        let Some(&raw) = visible.get(self.tunnel_selected_index) else {
            return;
        };
        let request = &self.tunnel_requests[raw];
        if detail
            && self
                .selected_request
                .as_ref()
                .is_none_or(|r| r.id != request.request_id)
        {
            self.set_status_feedback(FeedbackKind::Warning, "Request is no longer in this view.");
            return;
        }
        let same = |&i: &usize| request.same_route(&self.tunnel_requests[i]);
        let match_at = if older {
            let from = self.tunnel_selected_index + 1;
            visible[from..].iter().position(same).map(|n| from + n)
        } else {
            visible[..self.tunnel_selected_index].iter().rposition(same)
        };
        let Some(row) = match_at else {
            let message = if older {
                "No older request for this route in this view."
            } else {
                "No newer request for this route in this view."
            };
            if detail {
                self.set_status_feedback(FeedbackKind::Info, message);
            } else {
                self.set_tunnel_feedback(FeedbackKind::Info, message);
            }
            return;
        };
        self.tunnel_selected_index = row;
        if self.tunnel_expanded_request_id.is_some() {
            self.tunnel_expanded_request_id =
                Some(self.tunnel_requests[visible[row]].request_id.clone());
        }
        if detail {
            self.status_message = None;
            self.load_tunnel_snapshot(visible[row]);
            *self.document.get_mut() = Document::default();
            self.refresh_detail_search_matches();
        } else {
            self.tunnel_status_message = None;
        }
    }

    fn toggle_selected_tunnel_request_expansion(&mut self) {
        let Some(request_index) = self.selected_tunnel_request_index() else {
            return;
        };
        let Some(request) = self.tunnel_requests.get(request_index) else {
            return;
        };

        if self.tunnel_expanded_request_id.as_deref() == Some(request.request_id.as_str()) {
            self.tunnel_expanded_request_id = None;
        } else {
            self.tunnel_preview_tab = 3;
            self.tunnel_expanded_request_id = Some(request.request_id.clone());
        }
    }

    fn open_selected_tunnel_request_detail(&mut self) {
        if let Some(request_index) = self.selected_tunnel_request_index() {
            self.open_tunnel_request_detail(request_index);
        } else {
            self.set_tunnel_feedback(FeedbackKind::Warning, "No request selected for details");
        }
    }

    fn load_tunnel_snapshot(&mut self, request_index: usize) {
        let Some(tunnel_req) = self.tunnel_requests.get(request_index).cloned() else {
            return;
        };
        let public_path = Self::tunnel_request_public_path(&tunnel_req);

        let webhook_req = WebhookRequest {
            id: tunnel_req.request_id,
            timestamp: tunnel_req.captured_at.unix_timestamp(),
            remote_addr: "Tunnel".to_string(),
            headers: tunnel_req.headers,
            content_length: tunnel_req.body_size.unwrap_or_default() as i64,
            method: tunnel_req.method,
            url: public_path,
            path: Some(tunnel_req.path),
            query_params: parse_query_string(&tunnel_req.query_string),
            created_at: crate::timestamps::rfc3339(tunnel_req.captured_at),
            body_preview: tunnel_req.body,
            body: None,
        };
        self.selected_request = Some(webhook_req);

        let duration_ms = tunnel_req.duration_ms;
        self.selected_tunnel_response = Some(TunnelResponseData {
            status: tunnel_req.status,
            headers: tunnel_req.response_headers.unwrap_or_default(),
            body: tunnel_req.response_body,
            duration_ms,
            error: tunnel_req.error,
        });
    }

    fn open_tunnel_request_detail(&mut self, request_index: usize) {
        self.load_tunnel_snapshot(request_index);
        *self.document.get_mut() = Document::default();
        self.current_tab = if self.split_open() {
            self.tunnel_preview_tab
        } else {
            0
        };
        self.clear_detail_search();
        self.detail_return_state = Some(DetailReturnTarget::Tunneling);
        self.state = AppState::ShowRequestDetail;
    }

    pub fn tick(&mut self) {
        // Update loading animation frame
        self.loading_frame = (self.loading_frame + 1) % 8;

        // Expire tunnel status message after 2s
        if let Some(feedback) = &self.tunnel_status_message
            && feedback.created_at.elapsed() > std::time::Duration::from_secs(2)
        {
            self.tunnel_status_message = None;
        }

        // Expire general status message after 3s
        if let Some(feedback) = &self.status_message
            && feedback.created_at.elapsed() > std::time::Duration::from_secs(3)
        {
            self.status_message = None;
        }
    }

    pub fn take_tunnel_reconnect_request(&mut self) -> bool {
        std::mem::take(&mut self.tunnel_reconnect_requested)
    }

    pub fn take_tunnel_replay_request(&mut self) -> Option<Arc<TunnelReplayRequest>> {
        self.tunnel_replay_requested.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};

    fn make_config() -> Config {
        Config {
            access_token: Some("test-token".to_string()),
            ..Config::default()
        }
    }

    fn key_event(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        }
    }

    fn key_event_with_modifiers(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent {
            code,
            modifiers,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        }
    }

    fn apply_detail_search(app: &mut App, query: &str) {
        app.handle_key_event(key_event(KeyCode::Char('/'))).unwrap();
        for ch in query.chars() {
            app.handle_key_event(key_event(KeyCode::Char(ch))).unwrap();
        }
        app.handle_key_event(key_event(KeyCode::Enter)).unwrap();
    }

    fn make_app_with_state(state: AppState) -> App {
        let mut app = App::with_config(make_config());
        app.state = state;
        app
    }

    fn make_tunnel_request(
        id: &str,
        method: &str,
        path: &str,
        status: Option<u16>,
    ) -> TunnelRequest {
        TunnelRequest {
            body_size: None,
            response_body_size: None,
            replay_input: None,
            last_replay: None,
            request_id: id.to_string(),
            method: method.to_string(),
            path: path.to_string(),
            received_at: std::time::Instant::now(),
            status,
            captured_at: UtcDateTime::now(),
            duration_ms: status.map(|_| 0),
            error: None,
            headers: HashMap::new(),
            body: None,
            query_string: String::new(),
            response_headers: None,
            response_body: None,
            pinned: false,
        }
    }

    #[test]
    fn fuzzy_matches_accepts_case_insensitive_subsequences() {
        assert!(fuzzy_matches("Content-Type", "cntyp"));
    }

    #[test]
    fn fuzzy_matches_rejects_characters_in_the_wrong_order() {
        assert!(!fuzzy_matches("Content-Type", "typecontent"));
    }

    // is_valid_url tests
    #[test]
    fn test_is_valid_url_http() {
        let app = App::with_config(make_config());
        assert!(app.is_valid_url("http://localhost:3000"));
    }

    #[test]
    fn test_is_valid_url_https() {
        let app = App::with_config(make_config());
        assert!(app.is_valid_url("https://example.com/webhook"));
    }

    #[test]
    fn test_is_valid_url_ftp_invalid() {
        let app = App::with_config(make_config());
        assert!(!app.is_valid_url("ftp://example.com"));
    }

    #[test]
    fn test_is_valid_url_empty() {
        let app = App::with_config(make_config());
        assert!(!app.is_valid_url(""));
    }

    #[test]
    fn test_is_valid_url_garbage() {
        let app = App::with_config(make_config());
        assert!(!app.is_valid_url("not a url"));
    }

    #[test]
    fn test_is_valid_url_requires_host() {
        let app = App::with_config(make_config());
        assert!(!app.is_valid_url("http://"));
    }

    // tick tests
    #[test]
    fn test_tick_advances_loading_frame() {
        let mut app = App::with_config(make_config());
        assert_eq!(app.loading_frame, 0);
        app.tick();
        assert_eq!(app.loading_frame, 1);
    }

    #[test]
    fn test_tick_wraps_at_8() {
        let mut app = App::with_config(make_config());
        app.loading_frame = 7;
        app.tick();
        assert_eq!(app.loading_frame, 0);
    }

    // with_config tests
    #[test]
    fn test_with_config_defaults_to_listening() {
        let app = App::with_config(make_config());
        assert!(matches!(app.state, AppState::Listening));
    }

    #[test]
    fn test_tunnel_stats_record_response_tracks_status_buckets() {
        let mut stats = TunnelStats::default();

        stats.record_response(101, 2);
        stats.record_response(200, 20);
        stats.record_response(307, 8);
        stats.record_response(404, 30);
        stats.record_response(503, 40);

        assert_eq!(stats.responses, 5);
        assert_eq!(stats.status_2xx, 1);
        assert_eq!(stats.status_3xx, 1);
        assert_eq!(stats.status_4xx, 1);
        assert_eq!(stats.status_5xx, 1);
        assert_eq!(stats.total_duration_ms, 100);
    }

    #[test]
    fn test_filter_tunnel_requests_empty_query_returns_newest_first() {
        let mut requests = VecDeque::new();
        requests.push_back(make_tunnel_request("old", "GET", "/old", Some(200)));
        requests.push_back(make_tunnel_request("new", "POST", "/new", Some(201)));

        assert_eq!(App::filter_tunnel_requests(&requests, ""), vec![1, 0]);
    }

    #[test]
    fn test_filter_tunnel_requests_supports_field_queries() {
        let mut requests = VecDeque::new();
        requests.push_back(make_tunnel_request("ok", "GET", "/health", Some(200)));
        requests.push_back(make_tunnel_request(
            "fail",
            "POST",
            "/webhooks/stripe",
            Some(500),
        ));
        requests[0].pinned = true;

        assert_eq!(
            App::filter_tunnel_requests(&requests, "method:post"),
            vec![1]
        );
        assert_eq!(
            App::filter_tunnel_requests(&requests, "status:500"),
            vec![1]
        );
        assert_eq!(
            App::filter_tunnel_requests(&requests, "path:health"),
            vec![0]
        );
        assert_eq!(
            App::filter_tunnel_requests(&requests, "pinned:true"),
            vec![0]
        );
        assert_eq!(
            App::filter_tunnel_requests(&requests, "pinned:false"),
            vec![1]
        );
    }

    #[test]
    fn test_visible_tunnel_request_indices_respects_pinned_view() {
        let mut app = make_app_with_state(AppState::Tunneling);
        let mut pinned = make_tunnel_request("pinned", "GET", "/important", Some(200));
        pinned.pinned = true;
        app.tunnel_requests
            .push_back(make_tunnel_request("normal", "GET", "/normal", Some(200)));
        app.tunnel_requests.push_back(pinned);

        assert_eq!(app.visible_tunnel_request_indices(), vec![1, 0]);

        app.tunnel_pinned_only = true;
        assert_eq!(app.visible_tunnel_request_indices(), vec![1]);
    }

    #[test]
    fn test_slash_activates_search_in_tunneling() {
        let mut app = make_app_with_state(AppState::Tunneling);

        app.handle_key_event(key_event(KeyCode::Char('/'))).unwrap();
        app.handle_key_event(key_event(KeyCode::Char('p'))).unwrap();

        assert!(app.search_active);
        assert_eq!(app.search_query, "p");
        assert_eq!(app.tunnel_selected_index, 0);
    }

    #[test]
    fn test_esc_from_tunneling_clears_inactive_filter() {
        let mut app = make_app_with_state(AppState::Tunneling);
        app.search_query = "status:500".to_string();
        app.tunnel_selected_index = 2;

        app.handle_key_event(key_event(KeyCode::Esc)).unwrap();

        assert!(!app.should_quit);
        assert!(app.search_query.is_empty());
        assert_eq!(app.tunnel_selected_index, 0);
    }

    #[test]
    fn test_enter_from_tunneling_expands_filtered_selection() {
        let mut app = make_app_with_state(AppState::Tunneling);
        app.tunnel_requests
            .push_back(make_tunnel_request("get", "GET", "/health", Some(200)));
        app.tunnel_requests
            .push_back(make_tunnel_request("post", "POST", "/webhooks", Some(202)));
        app.search_query = "method:get".to_string();

        app.handle_key_event(key_event(KeyCode::Enter)).unwrap();

        assert!(matches!(app.state, AppState::Tunneling));
        assert_eq!(app.tunnel_expanded_request_id.as_deref(), Some("get"));
    }

    // handle_key_event state transitions
    #[test]
    fn test_esc_from_input_forward_url_goes_to_request_detail() {
        let mut app = make_app_with_state(AppState::InputForwardUrl);
        app.handle_key_event(key_event(KeyCode::Esc)).unwrap();
        assert!(matches!(app.state, AppState::ShowRequestDetail));
    }

    #[test]
    fn test_char_input_in_forward_url() {
        let mut app = make_app_with_state(AppState::InputForwardUrl);
        app.handle_key_event(key_event(KeyCode::Char('h'))).unwrap();
        app.handle_key_event(key_event(KeyCode::Char('t'))).unwrap();
        assert_eq!(app.forward_url_input, "ht");
    }

    #[test]
    fn test_backspace_in_forward_url() {
        let mut app = make_app_with_state(AppState::InputForwardUrl);
        app.forward_url_input = "http".to_string();
        app.handle_key_event(key_event(KeyCode::Backspace)).unwrap();
        assert_eq!(app.forward_url_input, "htt");
    }

    #[test]
    fn test_tab_cycling_in_request_detail() {
        let mut app = make_app_with_state(AppState::ShowRequestDetail);
        app.selected_request = Some(WebhookRequest {
            id: "r1".to_string(),
            timestamp: 0,
            remote_addr: "".to_string(),
            headers: std::collections::HashMap::new(),
            content_length: 0,
            method: "GET".to_string(),
            url: "/".to_string(),
            path: None,
            query_params: std::collections::HashMap::new(),
            created_at: "".to_string(),
            body_preview: None,
            body: None,
        });
        assert_eq!(app.current_tab, 0);
        app.handle_key_event(key_event(KeyCode::Tab)).unwrap();
        assert_eq!(app.current_tab, 1);
        app.handle_key_event(key_event(KeyCode::Tab)).unwrap();
        assert_eq!(app.current_tab, 2);
        app.handle_key_event(key_event(KeyCode::Tab)).unwrap();
        assert_eq!(app.current_tab, 0);
    }

    #[test]
    fn slash_starts_find_in_request_detail() {
        let mut app = make_app_with_state(AppState::ShowRequestDetail);

        app.handle_key_event(key_event(KeyCode::Char('/'))).unwrap();
        app.handle_key_event(key_event(KeyCode::Char('q'))).unwrap();

        assert!(app.detail_search_active);
        assert_eq!(app.detail_search_text(), "q");
        assert!(app.detail_search_query.is_empty());
        assert!(!app.should_quit);
    }

    #[test]
    fn detail_find_prefers_exact_matches_over_fuzzy_matches() {
        let mut app = make_app_with_state(AppState::ShowRequestDetail);
        let mut request = make_request("POST", "/webhook");
        request.body = Some("repository\nr-e-p-o".to_string());
        app.selected_request = Some(request);
        app.current_tab = 2;

        apply_detail_search(&mut app, "repo");

        assert_eq!(
            app.detail_search_matches,
            [DetailSearchTarget::RequestBody(0)]
        );
        assert!(!app.detail_search_is_fuzzy());
        assert_eq!(app.detail_search_progress(), Some((1, 1)));
    }

    #[test]
    fn detail_find_falls_back_to_fuzzy_subsequence_matching() {
        let mut app = make_app_with_state(AppState::ShowRequestDetail);
        let mut request = make_request("POST", "/webhook");
        request.body = Some("r-e-p-o".to_string());
        app.selected_request = Some(request);
        app.current_tab = 2;

        apply_detail_search(&mut app, "repo");

        assert_eq!(
            app.detail_search_matches,
            [DetailSearchTarget::RequestBody(0)]
        );
        assert!(app.detail_search_is_fuzzy());
    }

    #[test]
    fn detail_find_navigation_wraps_and_scrolls_to_matches() {
        let mut app = make_app_with_state(AppState::ShowRequestDetail);
        let mut request = make_request("POST", "/webhook");
        let mut lines = vec!["needle".to_string()];
        lines.extend((1..25).map(|index| format!("line {index}")));
        lines.push("needle again".to_string());
        request.body = Some(lines.join("\n"));
        app.selected_request = Some(request);
        app.current_tab = 2;

        apply_detail_search(&mut app, "needle");
        assert_eq!(app.detail_search_progress(), Some((1, 2)));

        app.handle_key_event(key_event(KeyCode::Char('n'))).unwrap();
        assert_eq!(app.detail_search_progress(), Some((2, 2)));
        assert!(app.detail_scroll > 0);

        app.handle_key_event(key_event(KeyCode::Char('n'))).unwrap();
        assert_eq!(app.detail_search_progress(), Some((1, 2)));
        assert_eq!(app.detail_scroll, 0);

        app.handle_key_event(key_event(KeyCode::Char('N'))).unwrap();
        assert_eq!(app.detail_search_progress(), Some((2, 2)));
    }

    #[test]
    fn escape_cancels_detail_find_edits_before_clearing_applied_query() {
        let mut app = make_app_with_state(AppState::ShowRequestDetail);
        let mut request = make_request("POST", "/webhook");
        request.body = Some("repository".to_string());
        app.selected_request = Some(request);
        app.current_tab = 2;
        apply_detail_search(&mut app, "repo");

        app.handle_key_event(key_event(KeyCode::Char('/'))).unwrap();
        app.handle_key_event(key_event(KeyCode::Char('x'))).unwrap();
        assert_eq!(app.detail_search_text(), "repox");

        app.handle_key_event(key_event(KeyCode::Esc)).unwrap();
        assert!(!app.detail_search_active);
        assert_eq!(app.detail_search_query, "repo");
        assert_eq!(app.detail_search_progress(), Some((1, 1)));

        app.handle_key_event(key_event(KeyCode::Esc)).unwrap();
        assert!(app.detail_search_query.is_empty());
        assert_eq!(app.detail_search_progress(), None);
    }

    #[test]
    fn detail_find_is_scoped_to_the_current_tab() {
        let mut app = make_app_with_state(AppState::ShowRequestDetail);
        let mut request = make_request("POST", "/webhook");
        request
            .headers
            .insert("content-type".to_string(), "application/json".to_string());
        request.body = Some("no matching content".to_string());
        app.selected_request = Some(request);
        app.current_tab = 1;
        apply_detail_search(&mut app, "content-type");
        assert_eq!(app.detail_search_progress(), Some((1, 1)));

        app.handle_key_event(key_event(KeyCode::Tab)).unwrap();
        assert_eq!(app.current_tab, 2);
        assert_eq!(app.detail_search_progress(), Some((0, 0)));
    }

    #[test]
    fn response_find_orders_status_headers_and_body_as_one_sequence() {
        let mut app = make_app_with_state(AppState::ShowRequestDetail);
        app.selected_request = Some(make_request("POST", "/webhook"));
        app.selected_tunnel_response = Some(TunnelResponseData {
            status: Some(500),
            headers: HashMap::from([("x-error".to_string(), "needle header".to_string())]),
            body: Some("needle body".to_string()),
            duration_ms: Some(42),
            error: Some("needle error".to_string()),
        });
        app.current_tab = 3;

        apply_detail_search(&mut app, "needle");

        assert_eq!(
            app.detail_search_matches,
            [
                DetailSearchTarget::ResponseStatus(2),
                DetailSearchTarget::ResponseHeader(0),
                DetailSearchTarget::ResponseBody(0),
            ]
        );
        assert_eq!(app.detail_search_progress(), Some((1, 3)));
    }

    #[test]
    fn escape_clears_applied_detail_search_before_going_back() {
        let mut app = make_app_with_state(AppState::ShowRequestDetail);
        app.detail_return_state = Some(DetailReturnTarget::Listening);
        app.detail_search_query = "signature".to_string();

        app.handle_key_event(key_event(KeyCode::Esc)).unwrap();

        assert!(matches!(app.state, AppState::ShowRequestDetail));
        assert!(app.detail_search_query.is_empty());
    }

    #[test]
    fn opening_detail_keeps_the_request_list_filter() {
        let mut app = make_app_with_state(AppState::Listening);
        app.listening_requests
            .push_back(make_request("POST", "/billing"));
        app.search_query = "billing".to_string();

        app.handle_key_event(key_event(KeyCode::Enter)).unwrap();

        assert!(matches!(app.state, AppState::ShowRequestDetail));
        assert_eq!(app.search_query, "billing");
        assert!(app.detail_search_query.is_empty());
    }

    #[test]
    fn test_q_from_listening_quits() {
        let mut app = make_app_with_state(AppState::Listening);
        app.handle_key_event(key_event(KeyCode::Char('q'))).unwrap();
        assert!(app.should_quit);
    }

    #[test]
    fn test_q_from_tunneling_quits() {
        let mut app = make_app_with_state(AppState::Tunneling);
        app.handle_key_event(key_event(KeyCode::Char('q'))).unwrap();
        assert!(app.should_quit);
    }

    #[test]
    fn test_ctrl_r_from_tunneling_requests_reconnect() {
        let mut app = make_app_with_state(AppState::Tunneling);
        app.handle_key_event(key_event_with_modifiers(
            KeyCode::Char('r'),
            KeyModifiers::CONTROL,
        ))
        .unwrap();
        assert!(app.take_tunnel_reconnect_request());
        assert!(app.tunnel_status_message.is_some());
        assert!(app.tunnel_error.is_some());
    }

    #[test]
    fn test_q_from_error_quits() {
        let mut app = make_app_with_state(AppState::Error {
            message: "test".to_string(),
            hint: None,
        });
        app.handle_key_event(key_event(KeyCode::Char('q'))).unwrap();
        assert!(app.should_quit);
    }

    #[test]
    fn test_back_from_request_detail_goes_to_listening() {
        let mut app = make_app_with_state(AppState::ShowRequestDetail);
        app.detail_return_state = Some(DetailReturnTarget::Listening);
        app.handle_key_event(key_event(KeyCode::Char('b'))).unwrap();
        assert!(matches!(app.state, AppState::Listening));
    }

    #[test]
    fn test_back_from_request_detail_goes_to_tunneling() {
        let mut app = make_app_with_state(AppState::ShowRequestDetail);
        app.detail_return_state = Some(DetailReturnTarget::Tunneling);
        app.handle_key_event(key_event(KeyCode::Char('b'))).unwrap();
        assert!(matches!(app.state, AppState::Tunneling));
    }

    fn split_fixture() -> App {
        let mut a = make_app_with_state(AppState::Tunneling);
        a.set_viewport(120, 32);
        for (i, (method, path, code)) in [
            ("POST", "/invoice", 200),
            ("GET", "/invoice", 200),
            ("POST", "/invoice", 503),
            ("POST", "/invoice.paid", 201),
            ("POST", "/invoice", 503),
        ]
        .into_iter()
        .enumerate()
        {
            let mut r = make_tunnel_request(&format!("id{i}"), method, path, Some(code));
            r.query_string = format!("attempt={i}");
            r.response_body = Some(format!("response {i}"));
            r.pinned = i == 0 || i == 4;
            a.push_tunnel_request(r);
        }
        press(&mut a, KeyCode::Enter);
        a
    }

    #[test]
    fn split_navigation_preserves_tab_and_only_matches_the_visible_method_and_path() {
        let mut a = split_fixture();
        assert!(a.split_open());
        assert_eq!(a.tunnel_preview_tab, 3);
        press(&mut a, KeyCode::Char(']'));
        assert_eq!(a.tunnel_expanded_request_id.as_deref(), Some("id2"));
        press(&mut a, KeyCode::Left);
        press(&mut a, KeyCode::Char('d'));
        assert_eq!(a.current_tab, 2);
        press(&mut a, KeyCode::Right);
        press(&mut a, KeyCode::Char(']'));
        assert_eq!(a.detail_tunnel_request().unwrap().request_id, "id0");
        assert_eq!(a.current_tab, 3);
        assert!(
            a.document(80)
                .lines
                .iter()
                .any(|line| line.to_string().contains("response 0"))
        );
        // At the oldest match, stay on the same request.
        press(&mut a, KeyCode::Char(']'));
        assert_eq!(a.tunnel_selected_index, 4);
        press(&mut a, KeyCode::Char('['));
        press(&mut a, KeyCode::Esc);
        assert_eq!(a.tunnel_expanded_request_id.as_deref(), Some("id2"));
        assert_eq!(a.tunnel_preview_tab, 3);
        press(&mut a, KeyCode::Esc);
        assert!(!a.should_quit && !a.split_open());
        assert_eq!(a.selected_tunnel_request_id().as_deref(), Some("id2"));
        assert!(a.take_tunnel_replay_request().is_none());
    }

    #[test]
    fn split_follows_deliberate_motion_but_keeps_identity_on_arrival_and_resize() {
        let mut a = split_fixture();
        press(&mut a, KeyCode::Down);
        press(&mut a, KeyCode::Right);
        assert_eq!(a.tunnel_preview_tab, 0);
        a.push_tunnel_request(make_tunnel_request("new", "POST", "/invoice", Some(500)));
        assert_eq!(a.tunnel_selected_index, 2);
        assert_eq!(a.tunnel_expanded_request_id.as_deref(), Some("id3"));
        for (width, height, open) in [
            (119, 32, false),
            (120, 19, false),
            (120, 20, true),
            (80, 24, false),
            (144, 36, true),
        ] {
            a.set_viewport(width, height);
            assert_eq!(a.split_open(), open);
            assert_eq!(a.tunnel_expanded_request_id.as_deref(), Some("id3"));
            assert_eq!(a.tunnel_preview_tab, 0);
        }
        press(&mut a, KeyCode::End);
        assert_eq!(a.tunnel_expanded_request_id.as_deref(), Some("id0"));
        press(&mut a, KeyCode::Home);
        assert!(!a.is_tunnel_follow_pinned());
        assert_eq!(a.selected_tunnel_request_id().as_deref(), Some("new"));
    }

    #[test]
    fn route_jumps_respect_pins_and_filters_and_are_literal_in_an_editor() {
        let mut a = split_fixture();
        press(&mut a, KeyCode::Tab);
        assert!(a.tunnel_pinned_only && a.split_open());
        press(&mut a, KeyCode::Char(']'));
        assert_eq!(a.tunnel_expanded_request_id.as_deref(), Some("id0"));
        press(&mut a, KeyCode::Tab);
        press(&mut a, KeyCode::Char('/'));
        press(&mut a, KeyCode::Char(']'));
        assert_eq!(a.search_query, "]");
        press(&mut a, KeyCode::Esc);
        press(&mut a, KeyCode::Char('/'));
        a.handle_paste("status:503");
        press(&mut a, KeyCode::Enter);
        press(&mut a, KeyCode::Enter);
        for _ in 0..2 {
            press(&mut a, KeyCode::Char(']'));
        }
        assert_eq!(a.tunnel_expanded_request_id.as_deref(), Some("id2"));
        press(&mut a, KeyCode::Esc);
        assert_eq!(a.search_query, "status:503");
        press(&mut a, KeyCode::Esc);
        assert!(a.search_query.is_empty() && !a.should_quit);
    }

    #[test]
    fn expired_split_cannot_act_on_replacement_or_jump_from_a_stale_detail() {
        let mut a = split_fixture();
        press(&mut a, KeyCode::End);
        press(&mut a, KeyCode::Char('d'));
        for i in 0..MAX_TUNNEL_REQUESTS {
            a.push_tunnel_request(make_tunnel_request(
                &format!("new-{i}"),
                "POST",
                "/invoice",
                Some(200),
            ));
        }
        assert!(a.tunnel_selection_lost && !a.split_open());
        press(&mut a, KeyCode::Char('['));
        assert_eq!(a.selected_request.as_ref().unwrap().id, "id0");
        press(&mut a, KeyCode::Esc);
        for c in ['p', 'r', 'a', 'd', ']'] {
            press(&mut a, KeyCode::Char(c));
        }
        assert!(!a.tunnel_actions_open && a.take_tunnel_replay_request().is_none());
        assert_eq!(a.tunnel_pinned_count(), 0);
        assert!(matches!(a.state, AppState::Tunneling));
        press(&mut a, KeyCode::Home);
        press(&mut a, KeyCode::Enter);
        assert!(a.split_open());
    }

    #[test]
    fn test_enter_from_tunneling_toggles_expanded_request() {
        let mut app = make_app_with_state(AppState::Tunneling);
        app.tunnel_requests
            .push_back(make_tunnel_request("req-1", "POST", "/webhook", Some(200)));

        app.handle_key_event(key_event(KeyCode::Enter)).unwrap();
        assert_eq!(app.tunnel_expanded_request_id.as_deref(), Some("req-1"));

        app.handle_key_event(key_event(KeyCode::Enter)).unwrap();
        assert_eq!(app.tunnel_expanded_request_id, None);
    }

    #[test]
    fn test_p_from_tunneling_toggles_selected_pin() {
        let mut app = make_app_with_state(AppState::Tunneling);
        app.tunnel_requests
            .push_back(make_tunnel_request("req-1", "POST", "/webhook", Some(200)));

        app.handle_key_event(key_event(KeyCode::Char('p'))).unwrap();
        assert!(app.tunnel_requests[0].pinned);
        assert_eq!(app.tunnel_pinned_count(), 1);
        assert_eq!(
            app.tunnel_status_message
                .as_ref()
                .map(|feedback| feedback.message.as_str()),
            Some("Temporary pin · last 500 or 128 MiB")
        );

        app.handle_key_event(key_event(KeyCode::Char('p'))).unwrap();
        assert!(!app.tunnel_requests[0].pinned);
        assert_eq!(app.tunnel_pinned_count(), 0);
    }

    #[test]
    fn test_p_from_tunneling_without_selection_sets_status_message() {
        let mut app = make_app_with_state(AppState::Tunneling);

        app.handle_key_event(key_event(KeyCode::Char('p'))).unwrap();

        assert_eq!(
            app.tunnel_status_message
                .as_ref()
                .map(|feedback| feedback.message.as_str()),
            Some("No request selected to pin")
        );
    }

    #[test]
    fn test_tab_from_tunneling_toggles_pinned_view_and_preserves_pinned_selection() {
        let mut app = make_app_with_state(AppState::Tunneling);
        let mut pinned = make_tunnel_request("pinned", "GET", "/important", Some(200));
        pinned.pinned = true;
        app.tunnel_requests.push_back(pinned);
        app.tunnel_requests
            .push_back(make_tunnel_request("normal", "GET", "/normal", Some(200)));
        app.tunnel_selected_index = 1;

        app.handle_key_event(key_event(KeyCode::Tab)).unwrap();

        assert!(app.tunnel_pinned_only);
        assert_eq!(app.tunnel_selected_index, 0);
        assert_eq!(app.selected_tunnel_request_id().as_deref(), Some("pinned"));
        assert_eq!(
            app.tunnel_status_message
                .as_ref()
                .map(|feedback| feedback.message.as_str()),
            Some("Showing pinned requests")
        );

        app.handle_key_event(key_event(KeyCode::Tab)).unwrap();

        assert!(!app.tunnel_pinned_only);
        assert_eq!(app.tunnel_selected_index, 1);
        assert_eq!(app.selected_tunnel_request_id().as_deref(), Some("pinned"));
    }

    #[test]
    fn test_tab_from_tunneling_selects_first_pin_when_selection_is_unpinned() {
        let mut app = make_app_with_state(AppState::Tunneling);
        let mut pinned = make_tunnel_request("pinned", "GET", "/important", Some(200));
        pinned.pinned = true;
        app.tunnel_requests.push_back(pinned);
        app.tunnel_requests
            .push_back(make_tunnel_request("normal", "GET", "/normal", Some(200)));
        app.tunnel_selected_index = 0;

        app.handle_key_event(key_event(KeyCode::Tab)).unwrap();

        assert!(app.tunnel_pinned_only);
        assert_eq!(app.selected_tunnel_request_id().as_deref(), Some("pinned"));
    }

    #[test]
    fn test_push_tunnel_request_follows_newest_when_at_top() {
        let mut app = make_app_with_state(AppState::Tunneling);
        app.tunnel_requests
            .push_back(make_tunnel_request("old", "GET", "/old", Some(200)));

        app.push_tunnel_request(make_tunnel_request("new", "GET", "/new", Some(201)));

        assert_eq!(app.tunnel_selected_index, 0);
        assert_eq!(app.selected_tunnel_request_id().as_deref(), Some("new"));
    }

    #[test]
    fn test_push_tunnel_request_preserves_selected_older_request() {
        let mut app = make_app_with_state(AppState::Tunneling);
        app.tunnel_requests
            .push_back(make_tunnel_request("old", "GET", "/old", Some(200)));
        app.tunnel_requests
            .push_back(make_tunnel_request("current", "GET", "/current", Some(201)));
        app.tunnel_selected_index = 1;

        app.push_tunnel_request(make_tunnel_request("new", "GET", "/new", Some(202)));

        assert_eq!(app.tunnel_selected_index, 2);
        assert_eq!(app.selected_tunnel_request_id().as_deref(), Some("old"));
    }

    #[test]
    fn test_push_tunnel_request_preserves_expanded_top_request() {
        let mut app = make_app_with_state(AppState::Tunneling);
        app.tunnel_requests.push_back(make_tunnel_request(
            "current",
            "POST",
            "/webhook",
            Some(200),
        ));
        app.tunnel_expanded_request_id = Some("current".to_string());

        app.push_tunnel_request(make_tunnel_request("new", "POST", "/new", Some(201)));

        assert_eq!(app.tunnel_selected_index, 1);
        assert_eq!(app.selected_tunnel_request_id().as_deref(), Some("current"));
        assert_eq!(app.tunnel_expanded_request_id.as_deref(), Some("current"));
    }

    #[test]
    fn test_tunnel_follow_state_is_live_at_top() {
        let app = make_app_with_state(AppState::Tunneling);

        assert!(!app.is_tunnel_follow_pinned());
    }

    #[test]
    fn test_tunnel_follow_state_is_pinned_for_older_or_expanded_request() {
        let mut app = make_app_with_state(AppState::Tunneling);
        app.tunnel_selected_index = 1;

        assert!(app.is_tunnel_follow_pinned());

        app.tunnel_selected_index = 0;
        app.tunnel_expanded_request_id = Some("req-1".to_string());

        assert!(app.is_tunnel_follow_pinned());
    }

    #[test]
    fn test_selected_tunnel_request_url_includes_path_and_query() {
        let mut app = make_app_with_state(AppState::Tunneling);
        app.tunnel_subdomain = Some("abc123.hook.events".to_string());
        let mut request = make_tunnel_request("req-1", "GET", "search", Some(200));
        request.query_string = "q=hello%20world".to_string();
        app.tunnel_requests.push_back(request);

        assert_eq!(
            app.selected_tunnel_request_url().as_deref(),
            Some("https://abc123.hook.events/search?q=hello%20world")
        );
    }

    #[test]
    fn test_selected_tunnel_request_url_uses_filtered_selection() {
        let mut app = make_app_with_state(AppState::Tunneling);
        app.tunnel_subdomain = Some("abc123.hook.events".to_string());
        app.tunnel_requests
            .push_back(make_tunnel_request("get", "GET", "/health", Some(200)));
        app.tunnel_requests
            .push_back(make_tunnel_request("post", "POST", "/webhook", Some(202)));
        app.search_query = "method:get".to_string();

        assert_eq!(
            app.selected_tunnel_request_url().as_deref(),
            Some("https://abc123.hook.events/health")
        );
        assert_eq!(app.selected_tunnel_request_id().as_deref(), Some("get"));
    }

    #[test]
    fn test_selected_tunnel_request_url_missing_without_subdomain_or_request() {
        let mut app = make_app_with_state(AppState::Tunneling);
        app.tunnel_requests
            .push_back(make_tunnel_request("req-1", "GET", "/health", Some(200)));

        assert_eq!(app.selected_tunnel_request_url(), None);

        app.tunnel_subdomain = Some("abc123.hook.events".to_string());
        app.search_query = "method:post".to_string();

        assert_eq!(app.selected_tunnel_request_url(), None);
    }

    #[tokio::test]
    async fn test_r_from_tunneling_requests_selected_replay() {
        let mut app = make_app_with_state(AppState::Tunneling);
        let mut request = make_tunnel_request("req-1", "POST", "/webhook", Some(200));
        let target =
            crate::target_policy::TargetPolicy::resolve("http://127.0.0.1:4567", false, false)
                .await
                .unwrap();
        request.body = Some("[binary body]".into());
        let exact = crate::tunnel::ReplayInput::capture(
            &target,
            None,
            "req-1",
            "POST",
            "/webhook",
            "",
            &[],
            &[0, 255, 1],
        )
        .unwrap()
        .complete("0".repeat(64), 1024);
        request.replay_input = Some(exact.clone());
        app.tunnel_requests.push_back(request);
        app.handle_key_event(key_event(KeyCode::Char('r'))).unwrap();
        assert!(Arc::ptr_eq(
            &app.take_tunnel_replay_request().unwrap(),
            &exact
        ));
    }

    fn press(app: &mut App, code: KeyCode) {
        app.handle_key_event(key_event(code)).unwrap();
    }

    #[tokio::test]
    async fn modified_keys_never_replay_even_when_the_selected_input_is_complete() {
        let target = TargetPolicy::resolve("http://127.0.0.1:4567", false, false)
            .await
            .unwrap();
        for (setup, reconnect) in [
            ("", true),
            ("a", true),
            ("d", true),
            ("/", false),
            ("d/", false),
            ("?", false),
        ] {
            let mut app = make_app_with_state(AppState::Tunneling);
            let mut r = make_tunnel_request("req", "POST", "/order", Some(201));
            r.replay_input = Some(
                crate::tunnel::ReplayInput::capture(
                    &target,
                    None,
                    "req",
                    "POST",
                    "/order",
                    "",
                    &[],
                    b"{}",
                )
                .unwrap()
                .complete("0".repeat(64), 1024),
            );
            app.push_tunnel_request(r);
            for c in setup.chars() {
                press(&mut app, KeyCode::Char(c));
            }
            for modifier in [KeyModifiers::ALT, KeyModifiers::CONTROL] {
                app.handle_key_event(key_event_with_modifiers(KeyCode::Char('r'), modifier))
                    .unwrap();
                assert!(app.take_tunnel_replay_request().is_none(), "{setup}");
                assert_eq!(
                    app.take_tunnel_reconnect_request(),
                    reconnect && modifier == KeyModifiers::CONTROL,
                    "{setup}"
                );
            }
            app.handle_key_event(key_event_with_modifiers(
                KeyCode::Char('c'),
                KeyModifiers::CONTROL,
            ))
            .unwrap();
            assert!(app.should_quit);
        }
    }

    #[test]
    fn arrival_preserves_menu_target_and_eviction_requires_reselection() {
        let mut app = make_app_with_state(AppState::Tunneling);
        app.push_tunnel_request(make_tunnel_request("first", "POST", "/old", Some(200)));
        press(&mut app, KeyCode::Char('a'));
        app.push_tunnel_request(make_tunnel_request("second", "POST", "/new", Some(200)));
        press(&mut app, KeyCode::Char('p'));
        assert!(app.tunnel_requests[0].pinned);
        assert!(!app.tunnel_requests[1].pinned);
        press(&mut app, KeyCode::Char('a'));
        for i in 2..=MAX_TUNNEL_REQUESTS {
            app.push_tunnel_request(make_tunnel_request(&i.to_string(), "GET", "/", Some(200)));
        }
        assert!(!app.tunnel_actions_open && app.tunnel_selection_lost);
        press(&mut app, KeyCode::Char('p'));
        assert_eq!(app.tunnel_pinned_count(), 0);
        press(&mut app, KeyCode::Home);
        press(&mut app, KeyCode::Char('p'));
        assert!(app.tunnel_requests.back().unwrap().pinned);
    }

    #[test]
    fn filtered_selection_tracks_ids_and_live_completion_refreshes_find() {
        use crate::tunnel::TunnelEvent;
        let mut app = make_app_with_state(AppState::Tunneling);
        for id in ["one", "two", "three"] {
            let mut r = make_tunnel_request(id, "POST", "/test", None);
            r.body = Some("previous status:404 Óscar".into());
            r.received_at -= std::time::Duration::from_secs(60);
            app.push_tunnel_request(r);
        }
        for (query, expected) in [
            ("status:404", 0),
            ("body:ÓSCAR", 3),
            ("id:ONE", 1),
            ("one", 1),
            ("status:pending", 3),
        ] {
            app.search_query = query.into();
            assert_eq!(
                app.visible_tunnel_request_indices().len(),
                expected,
                "{query}"
            );
        }
        press(&mut app, KeyCode::End);
        app.update_tunnel_request("three", |r| r.status = Some(201));
        assert_eq!(app.tunnel_selected_index, 1);
        assert_eq!(app.selected_tunnel_request_id().as_deref(), Some("one"));
        press(&mut app, KeyCode::Char('d'));
        let created = app.selected_request.as_ref().unwrap().created_at.clone();
        app.current_tab = 3;
        apply_detail_search(&mut app, "created");
        assert_eq!(app.detail_search_progress(), Some((0, 0)));
        crate::tui::apply_event(
            &mut app,
            TunnelEvent::RequestForwarded {
                request_id: "one".into(),
                status: 201,
                duration_ms: 42,
                replay_input: None,
                response_headers: HashMap::new(),
                response_body: Some("created".into()),
                response_body_size: 7,
            },
        );
        let response = app.selected_tunnel_response.as_ref().unwrap();
        assert_eq!(response.status_text(), "201");
        assert_eq!(response.duration_ms, Some(42));
        assert_eq!(app.tunnel_requests[0].duration_ms, Some(42));
        assert_eq!(app.tunnel_stats.total_duration_ms, 42);
        assert_eq!(app.selected_request.as_ref().unwrap().created_at, created);
        assert_eq!(app.detail_search_progress(), Some((1, 1)));
        assert!(app.document(76).active_row.is_some());
        assert_eq!(app.selected_tunnel_request_id().as_deref(), Some("two"));
        app.search_query = "body:CREATED".into();
        assert_eq!(app.visible_tunnel_request_indices(), vec![0]);
        app.search_query = "status:failed".into();
        crate::tui::apply_event(
            &mut app,
            TunnelEvent::RequestFailed {
                request_id: "two".into(),
                error: "refused".into(),
            },
        );
        assert_eq!(app.visible_tunnel_request_indices(), vec![1]);
        app.open_selected_tunnel_request_detail();
        assert_eq!(
            app.selected_tunnel_response.as_ref().unwrap().status_text(),
            "Failed"
        );
    }

    #[test]
    fn stream_gaps_persist_across_feedback_and_count_across_acknowledgements() {
        let mut app = make_app_with_state(AppState::Tunneling);
        for n in 1..=2 {
            crate::tui::apply_event(
                &mut app,
                crate::tunnel::TunnelEvent::StreamGap { dropped_events: 3 },
            );
            app.tunnel_status_message = None;
            app.tick();
            assert!(app.history_warning);
            assert_eq!(app.skipped_events, n * 3);
            press(&mut app, KeyCode::Char('!'));
            assert!(!app.history_warning);
        }
    }

    #[test]
    fn unavailable_streamed_body_is_never_replayed_or_exported_as_empty() {
        let mut app = make_app_with_state(AppState::Tunneling);
        let mut request = make_tunnel_request("req-1", "POST", "/hook", Some(500));
        request.body_size = Some(11);
        request.headers.insert("content-length".into(), "11".into());
        app.tunnel_requests.push_back(request);
        for menu in [false, true] {
            app.tunnel_actions_open = menu;
            app.handle_key_event(key_event(KeyCode::Char('r'))).unwrap();
            assert!(app.take_tunnel_replay_request().is_none());
        }
        app.handle_key_event(key_event(KeyCode::Char('d'))).unwrap();
        assert_eq!(app.selected_request.as_ref().unwrap().content_length, 11);
        for key in ['f', 'e', 'r', 'R'] {
            app.handle_key_event(key_event(KeyCode::Char(key))).unwrap();
            assert!(matches!(app.state, AppState::ShowRequestDetail));
            assert!(app.take_tunnel_replay_request().is_none());
        }
    }

    #[test]
    fn guest_claim_shortcut_preserves_navigation_and_search() {
        let mut app = make_app_with_state(AppState::Tunneling);
        app.guest_route_id = Some(uuid::Uuid::new_v4());
        app.tunnel_selected_index = 1;
        app.handle_key_event(key_event(KeyCode::Char('k'))).unwrap();
        assert_eq!(app.tunnel_selected_index, 0);
        for key in "/kgG".chars() {
            app.handle_key_event(key_event(KeyCode::Char(key))).unwrap();
        }
        assert_eq!(app.search_query, "kgG");
        assert!(app.tunnel_status_message.is_none());
    }

    #[test]
    fn guest_command_has_no_token_and_disappears_at_expiry() {
        let mut app = make_app_with_state(AppState::Tunneling);
        let route = uuid::Uuid::new_v4();
        app.guest_route_id = Some(route);
        app.guest_expires_at = Some(UtcDateTime::now() + time::Duration::minutes(1));
        assert_eq!(
            app.guest_claim_command(),
            Some(format!("hooklistener anon claim {route}"))
        );
        app.guest_expires_at = Some(UtcDateTime::now());
        assert_eq!(app.guest_claim_command(), None);
    }

    #[test]
    fn test_r_from_tunneling_without_selection_sets_status_message() {
        let mut app = make_app_with_state(AppState::Tunneling);

        app.handle_key_event(key_event(KeyCode::Char('r'))).unwrap();

        assert!(app.take_tunnel_replay_request().is_none());
        assert_eq!(
            app.tunnel_status_message
                .as_ref()
                .map(|feedback| feedback.message.as_str()),
            Some("No request selected to replay")
        );
    }

    #[test]
    fn test_r_from_tunneling_refuses_truncated_body_replay() {
        let mut app = make_app_with_state(AppState::Tunneling);
        let mut request = make_tunnel_request("req-1", "POST", "/webhook", Some(200));
        request.body = Some(format!("partial{}", TRUNCATED_BODY_MARKER));
        app.tunnel_requests.push_back(request);

        app.handle_key_event(key_event(KeyCode::Char('r'))).unwrap();

        assert!(app.take_tunnel_replay_request().is_none());
        assert_eq!(
            app.tunnel_status_message
                .as_ref()
                .map(|feedback| feedback.message.as_str()),
            Some("Replay unavailable. Use --capture-replay for complete requests up to 64 KiB.")
        );
    }

    #[test]
    fn test_a_from_tunneling_opens_actions() {
        let mut app = make_app_with_state(AppState::Tunneling);

        app.handle_key_event(key_event(KeyCode::Char('a'))).unwrap();

        assert!(app.tunnel_actions_open);
    }

    #[test]
    fn test_esc_closes_tunnel_actions_without_quitting() {
        let mut app = make_app_with_state(AppState::Tunneling);
        app.tunnel_actions_open = true;

        app.handle_key_event(key_event(KeyCode::Esc)).unwrap();

        assert!(!app.tunnel_actions_open);
        assert!(!app.should_quit);
    }

    #[test]
    fn test_q_from_action_menu_quits() {
        let mut app = make_app_with_state(AppState::Tunneling);
        app.tunnel_actions_open = true;

        app.handle_key_event(key_event(KeyCode::Char('q'))).unwrap();

        assert!(!app.tunnel_actions_open);
        assert!(app.should_quit);
    }

    #[test]
    fn test_action_menu_r_rejects_missing_input_and_closes() {
        let mut app = make_app_with_state(AppState::Tunneling);
        app.tunnel_actions_open = true;
        app.tunnel_requests
            .push_back(make_tunnel_request("req-1", "GET", "/health", Some(200)));

        app.handle_key_event(key_event(KeyCode::Char('r'))).unwrap();

        assert!(!app.tunnel_actions_open);
        assert!(app.take_tunnel_replay_request().is_none());
    }

    #[test]
    fn test_action_menu_p_toggles_pin_and_closes() {
        let mut app = make_app_with_state(AppState::Tunneling);
        app.tunnel_actions_open = true;
        app.tunnel_requests
            .push_back(make_tunnel_request("req-1", "GET", "/health", Some(200)));

        app.handle_key_event(key_event(KeyCode::Char('p'))).unwrap();

        assert!(!app.tunnel_actions_open);
        assert!(app.tunnel_requests[0].pinned);
    }

    #[test]
    fn test_action_menu_tab_toggles_pinned_view_and_closes() {
        let mut app = make_app_with_state(AppState::Tunneling);
        app.tunnel_actions_open = true;

        app.handle_key_event(key_event(KeyCode::Tab)).unwrap();

        assert!(!app.tunnel_actions_open);
        assert!(app.tunnel_pinned_only);
    }

    #[test]
    fn test_action_menu_ctrl_r_requests_reconnect_and_closes() {
        let mut app = make_app_with_state(AppState::Tunneling);
        app.tunnel_actions_open = true;

        app.handle_key_event(key_event_with_modifiers(
            KeyCode::Char('r'),
            KeyModifiers::CONTROL,
        ))
        .unwrap();

        assert!(!app.tunnel_actions_open);
        assert!(app.take_tunnel_reconnect_request());
    }

    #[test]
    fn test_d_from_tunneling_opens_detail() {
        let mut app = make_app_with_state(AppState::Tunneling);
        app.tunnel_requests.push_back(TunnelRequest {
            body_size: None,
            response_body_size: None,
            replay_input: None,
            last_replay: None,
            request_id: "req-1".to_string(),
            method: "POST".to_string(),
            path: "/webhook".to_string(),
            received_at: std::time::Instant::now(),
            status: Some(200),
            captured_at: UtcDateTime::now(),
            duration_ms: Some(0),
            error: None,
            headers: HashMap::new(),
            body: Some("{\"test\":true}".to_string()),
            query_string: String::new(),
            response_headers: Some(HashMap::from([(
                "content-type".to_string(),
                "application/json".to_string(),
            )])),
            response_body: Some("{\"ok\":true}".to_string()),
            pinned: false,
        });
        app.tunnel_selected_index = 0;
        app.handle_key_event(key_event(KeyCode::Char('d'))).unwrap();
        assert!(matches!(app.state, AppState::ShowRequestDetail));
        assert_eq!(app.detail_return_state, Some(DetailReturnTarget::Tunneling));
        assert!(app.selected_request.is_some());
        assert!(app.selected_tunnel_response.is_some());
        let resp = app.selected_tunnel_response.unwrap();
        assert_eq!(resp.status, Some(200));
        assert!(resp.body.is_some());
    }

    #[test]
    fn test_d_from_tunneling_decodes_query_params() {
        let mut app = make_app_with_state(AppState::Tunneling);
        app.tunnel_requests.push_back(TunnelRequest {
            body_size: None,
            response_body_size: None,
            replay_input: None,
            last_replay: None,
            request_id: "req-2".to_string(),
            method: "GET".to_string(),
            path: "/search".to_string(),
            received_at: std::time::Instant::now(),
            status: Some(200),
            captured_at: UtcDateTime::now(),
            duration_ms: Some(0),
            error: None,
            headers: HashMap::new(),
            body: None,
            query_string: "q=hello%20world&plus=a+b".to_string(),
            response_headers: Some(HashMap::new()),
            response_body: None,
            pinned: false,
        });
        app.tunnel_selected_index = 0;
        app.handle_key_event(key_event(KeyCode::Char('d'))).unwrap();

        let selected = app
            .selected_request
            .expect("selected request should be set");
        assert_eq!(selected.url, "/search?q=hello%20world&plus=a+b");
        assert_eq!(
            selected.query_params.get("q"),
            Some(&"hello world".to_string())
        );
        assert_eq!(selected.query_params.get("plus"), Some(&"a b".to_string()));
    }

    #[test]
    fn test_tab_cycling_with_response_tab() {
        let mut app = make_app_with_state(AppState::ShowRequestDetail);
        app.selected_request = Some(make_request("GET", "/"));
        app.selected_tunnel_response = Some(TunnelResponseData {
            status: Some(200),
            headers: HashMap::new(),
            body: None,
            duration_ms: Some(42),
            error: None,
        });
        assert_eq!(app.current_tab, 0);
        // Cycle through 4 tabs: 0 -> 1 -> 2 -> 3 -> 0
        app.handle_key_event(key_event(KeyCode::Tab)).unwrap();
        assert_eq!(app.current_tab, 1);
        app.handle_key_event(key_event(KeyCode::Tab)).unwrap();
        assert_eq!(app.current_tab, 2);
        app.handle_key_event(key_event(KeyCode::Tab)).unwrap();
        assert_eq!(app.current_tab, 3);
        app.handle_key_event(key_event(KeyCode::Tab)).unwrap();
        assert_eq!(app.current_tab, 0);
    }

    #[test]
    fn test_response_tab_scrolls_headers_then_body() {
        let mut app = make_app_with_state(AppState::ShowRequestDetail);
        app.selected_request = Some(make_request("GET", "/"));

        let headers = (0..10)
            .map(|i| (format!("x-test-{}", i), format!("value-{}", i)))
            .collect();
        let body = (0..30)
            .map(|i| format!("line {}", i))
            .collect::<Vec<_>>()
            .join("\n");

        app.selected_tunnel_response = Some(TunnelResponseData {
            status: Some(200),
            headers,
            body: Some(body),
            duration_ms: Some(42),
            error: None,
        });
        app.current_tab = 3;

        // The entire response is one document, including all headers.
        for _ in 0..11 {
            app.handle_key_event(key_event(KeyCode::Down)).unwrap();
        }
        assert_eq!(app.detail_scroll, 11);
        app.handle_key_event(key_event(KeyCode::End)).unwrap();
        assert_eq!(app.detail_scroll + 16, app.document(76).lines.len());
    }

    #[test]
    fn test_body_scroll_advances_for_compact_json() {
        let mut app = make_app_with_state(AppState::ShowRequestDetail);
        let mut request = make_request("POST", "/webhook");
        let items = (0..50).map(|i| i.to_string()).collect::<Vec<_>>().join(",");
        request.body = Some(format!(r#"{{"items":[{}]}}"#, items));
        app.selected_request = Some(request);
        app.current_tab = 2;

        app.handle_key_event(key_event(KeyCode::Down)).unwrap();

        assert_eq!(app.detail_scroll, 1);
    }

    #[test]
    fn test_header_scroll_advances_for_long_wrapped_value() {
        let mut app = make_app_with_state(AppState::ShowRequestDetail);
        let large_value = "a".repeat(2_500);
        app.selected_request = Some(make_request_with_headers(
            "POST",
            "/webhook",
            vec![("x-large-header", large_value.as_str())],
        ));
        app.current_tab = 1;

        app.handle_key_event(key_event(KeyCode::Down)).unwrap();

        assert_eq!(app.detail_scroll, 1);
    }

    #[test]
    fn test_truncate_body_under_limit() {
        let small = Some("hello".to_string());
        assert_eq!(truncate_body(small), Some("hello".to_string()));
    }

    #[test]
    fn test_truncate_body_over_limit() {
        let large = Some("x".repeat(MAX_BODY_SIZE + 100));
        let result = truncate_body(large).unwrap();
        assert!(result.len() < MAX_BODY_SIZE + 100);
        assert!(result.ends_with("\n...(truncated)"));
    }

    #[test]
    fn test_truncate_body_over_limit_utf8_boundary() {
        // 3-byte codepoint makes MAX_BODY_SIZE likely land mid-character.
        let large = Some("€".repeat((MAX_BODY_SIZE / 3) + 100));
        let result = truncate_body(large).unwrap();

        assert!(result.ends_with("\n...(truncated)"));
        let prefix = result.strip_suffix("\n...(truncated)").unwrap();
        assert!(prefix.len() <= MAX_BODY_SIZE);
        assert!(prefix.is_char_boundary(prefix.len()));
    }

    #[test]
    fn test_truncate_body_none() {
        assert_eq!(truncate_body(None), None);
    }

    // Helper to build test WebhookRequests
    fn make_request(method: &str, url: &str) -> WebhookRequest {
        WebhookRequest {
            id: uuid::Uuid::new_v4().to_string(),
            timestamp: 0,
            remote_addr: "127.0.0.1".to_string(),
            headers: std::collections::HashMap::new(),
            content_length: 0,
            method: method.to_string(),
            url: url.to_string(),
            path: Some(url.to_string()),
            query_params: std::collections::HashMap::new(),
            created_at: "2024-01-01T00:00:00Z".to_string(),
            body_preview: None,
            body: None,
        }
    }

    fn make_request_with_headers(
        method: &str,
        url: &str,
        headers: Vec<(&str, &str)>,
    ) -> WebhookRequest {
        let mut r = make_request(method, url);
        for (k, v) in headers {
            r.headers.insert(k.to_string(), v.to_string());
        }
        r
    }

    // === Tunnel status message tests ===

    #[test]
    fn test_tunnel_status_message_clears_after_tick() {
        let mut app = App::with_config(make_config());
        // Set a message with an instant far in the past
        app.tunnel_status_message = Some(FeedbackMessage {
            kind: FeedbackKind::Info,
            message: "Test".to_string(),
            created_at: std::time::Instant::now() - std::time::Duration::from_secs(5),
        });
        app.tick();
        assert!(app.tunnel_status_message.is_none());
    }

    #[test]
    fn test_tunnel_status_message_persists_when_fresh() {
        let mut app = App::with_config(make_config());
        app.tunnel_status_message = Some(FeedbackMessage::new(FeedbackKind::Info, "Test"));
        app.tick();
        assert!(app.tunnel_status_message.is_some());
    }

    // === Replay tests ===

    #[test]
    fn paste_is_an_edit_and_target_reuse_is_confirmed_and_request_specific() {
        let mut app = make_app_with_state(AppState::Listening);
        let mut request = make_request("DELETE", "/orders/1000");
        request
            .query_params
            .insert("tenant".into(), "north wind".into());
        request.body = Some("test!".into());
        request.content_length = 5;
        let id = request.id.clone();
        app.listening_target = "http://localhost:3000/api".into();
        app.push_listening_request(request);
        app.handle_paste("qrp\n");
        assert!(!app.should_quit);
        press(&mut app, KeyCode::Enter);
        let curl = app
            .listener_curl(app.selected_request.as_ref().unwrap())
            .unwrap();
        assert!(curl.contains("http://localhost:3000/api/orders/1000?tenant=north+wind"));
        assert!(curl.contains("DELETE") && curl.contains("--data-raw") && curl.contains("test!"));
        press(&mut app, KeyCode::Char('f'));
        app.handle_paste("http://localhost:3000/test?x=1");
        press(&mut app, KeyCode::Enter);
        assert!(matches!(app.state, AppState::InputForwardUrl));
        assert!(app.attempted_url().is_none());
        press(&mut app, KeyCode::Esc);
        press(&mut app, KeyCode::Char('r'));
        assert!(matches!(app.state, AppState::ShowRequestDetail));
        assert!(app.last_forward_url().is_none());
        press(&mut app, KeyCode::Char('f'));
        app.handle_paste("http://localhost:3001/first\nr\n");
        assert!(app.forward_url_input.is_empty());
        let target = "http://localhost:3001/first";
        app.handle_paste(&format!("{target}\r\n"));
        assert!(matches!(app.state, AppState::InputForwardUrl));
        assert_eq!(app.forward_url_input, target);
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.attempted_url(), Some(target));
        assert!(app.last_forward_url().is_none());
        app.finish_forward("wrong-id", Err(anyhow::anyhow!("wrong request")));
        assert!(matches!(app.state, AppState::ForwardingRequest));
        app.finish_forward(
            &id,
            Ok(ForwardResponse {
                success: false,
                status_code: Some(503),
                headers: Default::default(),
                body: "busy".into(),
                error_message: None,
                target_url: target.into(),
                duration_ms: 25,
            }),
        );
        assert!(app.document(76).title.contains("503 HTTP error"));
        press(&mut app, KeyCode::Esc);
        press(&mut app, KeyCode::Char('f'));
        app.handle_paste("http://localhost:3002/canceled");
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.last_forward_url(), Some(target));
        assert!(app.forward_url_input.is_empty());
        press(&mut app, KeyCode::Char('r'));
        assert_eq!(app.attempted_url(), Some(target));
        app.finish_forward(&id, Err(anyhow::anyhow!("connection failed")));
        press(&mut app, KeyCode::Esc);
        press(&mut app, KeyCode::Esc);
        app.push_listening_request(make_request("POST", "/other"));
        press(&mut app, KeyCode::End);
        press(&mut app, KeyCode::Enter);
        assert!(app.last_forward_url().is_none());
        press(&mut app, KeyCode::Char('r'));
        assert!(matches!(app.state, AppState::ShowRequestDetail));
    }

    #[test]
    fn oversized_utf8_preview_never_becomes_payload_or_curl() {
        let mut app = make_app_with_state(AppState::Listening);
        let mut request = make_request("POST", "/test");
        request.body = Some("€".repeat(MAX_BODY_SIZE / 3 + 2));
        request.content_length = request.body.as_ref().unwrap().len() as i64;
        app.push_listening_request(request);
        press(&mut app, KeyCode::Enter);
        let selected = app.selected_request.as_ref().unwrap();
        let preview = selected.body_preview.as_deref().unwrap();
        assert!(preview.len() <= MAX_BODY_SIZE && !preview.contains(TRUNCATED_BODY_MARKER));
        assert!(app.listener_curl(selected).is_err());
        assert!(selected.replay_body().is_err());
        let json: serde_json::Value =
            serde_json::from_str(&App::generate_json_export(selected).unwrap()).unwrap();
        assert_eq!(json["body_state"], "preview");
        assert!(json["body"].is_null());
        for key in ['r', 'f'] {
            press(&mut app, KeyCode::Char(key));
            assert!(matches!(app.state, AppState::ShowRequestDetail));
        }
    }

    #[test]
    fn listener_navigation_and_cancel_keep_the_inspected_id_until_end() {
        let mut app = make_app_with_state(AppState::Listening);
        for i in 0..15 {
            let mut r = make_request("POST", "/order");
            r.id = format!("order-{i:02}");
            app.push_listening_request(r);
        }
        assert_eq!(app.selected_request_index, 14);
        press(&mut app, KeyCode::Home);
        press(&mut app, KeyCode::PageDown);
        assert_eq!(app.selected_listener_id().as_deref(), Some("order-10"));
        assert!(!app.listening_follow);
        press(&mut app, KeyCode::Char('/'));
        app.handle_paste("id:ORDER-01");
        assert_eq!(app.selected_listener_id().as_deref(), Some("order-01"));
        app.push_listening_request(make_request("GET", "/health"));
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.selected_listener_id().as_deref(), Some("order-10"));
        assert!(!app.listening_follow);
        press(&mut app, KeyCode::Enter);
        app.push_listening_request(make_request("GET", "/health"));
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.selected_listener_id().as_deref(), Some("order-10"));
        press(&mut app, KeyCode::End);
        assert!(app.listening_follow);
        assert_eq!(app.selected_request_index, 16);
        press(&mut app, KeyCode::Char('/'));
        app.handle_paste("POST");
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.selected_listener_id().as_deref(), Some("order-14"));
        press(&mut app, KeyCode::Esc);
        assert!(app.search_query.is_empty() && !app.should_quit);
        press(&mut app, KeyCode::Esc);
        assert!(app.should_quit);
    }

    #[test]
    fn open_listener_detail_preserves_outcome_across_eviction_and_tab_changes() {
        for late in [false, true] {
            let mut app = make_app_with_state(AppState::Listening);
            app.listening_target = "http://localhost:3000".into();
            let request = make_request("POST", "/test");
            let id = request.id.clone();
            let delivery = || Delivery {
                status: Some(503),
                target: "http://localhost:3000/test".into(),
                error: None,
                duration_ms: 42,
            };
            app.push_listening_request(request);
            press(&mut app, KeyCode::Enter);
            if !late {
                app.record_delivery(&id, delivery());
            }
            press(&mut app, KeyCode::Tab);
            for _ in 0..MAX_LISTENING_REQUESTS {
                app.push_listening_request(make_request("GET", "/health"));
            }
            assert!(!app.listening_activity.contains_key(&id));
            if late {
                app.record_delivery(&id, delivery());
            }
            press(&mut app, KeyCode::Left);
            let fields = crate::detail::info_fields(&app);
            assert!(
                fields
                    .iter()
                    .any(|(name, value)| *name == "Delivery" && value == "503 HTTP error · 42ms")
            );
            press(&mut app, KeyCode::Esc);
            press(&mut app, KeyCode::Enter);
            assert!(app.detail_delivery().is_none());
        }
    }

    #[test]
    fn end_stays_at_bottom_when_a_pending_response_finishes() {
        let mut app = make_app_with_state(AppState::Tunneling);
        app.push_tunnel_request(make_tunnel_request("one", "POST", "/", None));
        press(&mut app, KeyCode::Char('d'));
        press(&mut app, KeyCode::Left);
        app.set_viewport(40, 12);
        press(&mut app, KeyCode::End);
        app.update_tunnel_request("one", |r| {
            r.status = Some(503);
            r.response_body = Some("line\n".repeat(75));
        });
        assert!(app.detail_scroll > 0);
        assert_eq!(app.detail_scroll, app.max_scroll());
    }

    #[test]
    fn listener_results_join_by_id_and_filter_by_real_outcome() {
        let mut app = make_app_with_state(AppState::Listening);
        for id in ["ok", "rejected", "moved", "lost"] {
            let mut r = make_request("POST", "/test");
            r.id = id.into();
            r.body = Some("previous status:503".into());
            r.remote_addr = "Tunnel".into();
            r.headers
                .insert("content-type".into(), "application/json".into());
            r.headers.insert("x-real-ip".into(), "2001:db8::1".into());
            app.push_listening_request(r);
        }
        press(&mut app, KeyCode::Char('/'));
        app.handle_paste("status:pending");
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Up);
        assert_eq!(app.selected_listener_id().as_deref(), Some("moved"));
        for (id, status) in [
            ("rejected", Some(503)),
            ("lost", None),
            ("ok", Some(201)),
            ("moved", Some(302)),
        ] {
            let delivery = Delivery {
                status,
                target: "http://localhost:3000/orders".into(),
                duration_ms: 42,
                error: status.is_none().then(|| "refused".into()),
            };
            app.record_delivery(id, delivery);
            if id != "moved" {
                assert_eq!(app.selected_listener_id().as_deref(), Some("moved"));
            }
        }
        assert!(app.visible_listening_indices().is_empty());
        assert_eq!(app.listening_stats.successful_forwards, 1);
        assert_eq!(app.listening_stats.failed_forwards, 2);
        assert_eq!(app.listening_stats.redirects, 1);
        for (query, expected) in [
            ("status:503", vec![1]),
            ("status:failed", vec![3]),
            ("error:refused", vec![3]),
            ("status:302", vec![2]),
            ("from:json", vec![]),
            ("from:2001:db8", vec![0, 1, 2, 3]),
            ("body:status:503", vec![0, 1, 2, 3]),
            ("lost", vec![3]),
        ] {
            app.search_query = query.into();
            assert_eq!(app.visible_listening_indices(), expected, "{query}");
        }
        press(&mut app, KeyCode::Enter);
        let fields = crate::detail::info_fields(&app);
        assert!(
            fields
                .iter()
                .any(|(key, value)| *key == "Delivery" && value == "Transport failed · 42ms")
        );
        assert!(
            fields
                .iter()
                .any(|(key, value)| *key == "Error" && value == "refused")
        );
    }

    #[test]
    fn search_handles_overlapping_matches_unicode_and_long_repetitive_input() {
        assert_eq!(detail_match_indices("abABA", "aba", false), [0, 1, 2, 3, 4]);
        assert_eq!(detail_match_indices("Óscar", "ÓS", false), [0, 1]);
        assert_eq!(detail_match_indices("👩🏽‍💻 test", "test", false), [5, 6, 7, 8]);
        assert!(
            detail_match_indices(
                &"a".repeat(90_000),
                &format!("{}b", "a".repeat(30_000)),
                false
            )
            .is_empty()
        );
        let mut app = make_app_with_state(AppState::Listening);
        press(&mut app, KeyCode::Char('/'));
        app.handle_paste("Q👩🏽‍💻e\u{301}");
        press(&mut app, KeyCode::Backspace);
        assert_eq!(app.search_query, "Q👩🏽‍💻");
        press(&mut app, KeyCode::Backspace);
        assert_eq!(app.search_query, "Q");
        assert!(!app.should_quit);
    }

    #[test]
    fn test_replay_with_valid_url_transitions_to_forwarding() {
        let mut app = make_app_with_state(AppState::ShowRequestDetail);
        app.selected_request = Some(make_request("POST", "/webhook"));
        app.last_forward = Some((
            app.selected_request.as_ref().unwrap().id.clone(),
            "http://localhost:3000".to_string(),
        ));
        app.handle_key_event(key_event(KeyCode::Char('r'))).unwrap();
        assert!(matches!(app.state, AppState::ForwardingRequest));
    }

    #[test]
    fn test_replay_without_url_stays_in_detail() {
        let mut app = make_app_with_state(AppState::ShowRequestDetail);
        app.selected_request = Some(make_request("POST", "/webhook"));
        app.forward_url_input.clear();
        app.handle_key_event(key_event(KeyCode::Char('r'))).unwrap();
        assert!(matches!(app.state, AppState::ShowRequestDetail));
    }

    #[test]
    fn test_replay_with_invalid_url_stays_in_detail() {
        let mut app = make_app_with_state(AppState::ShowRequestDetail);
        app.selected_request = Some(make_request("POST", "/webhook"));
        app.forward_url_input = "not-a-url".to_string();
        app.handle_key_event(key_event(KeyCode::Char('r'))).unwrap();
        assert!(matches!(app.state, AppState::ShowRequestDetail));
    }

    #[test]
    fn invalid_forward_url_reports_error_without_leaving_input() {
        let mut app = make_app_with_state(AppState::InputForwardUrl);
        app.selected_request = Some(make_request("POST", "/webhook"));
        app.forward_url_input = "ftp://example.com".to_string();

        app.handle_key_event(key_event(KeyCode::Enter)).unwrap();

        assert!(matches!(app.state, AppState::InputForwardUrl));
        assert_eq!(
            app.status_message.as_ref().map(|feedback| feedback.kind),
            Some(FeedbackKind::Error)
        );
    }

    #[test]
    fn error_escape_returns_to_request_detail() {
        let mut app = make_app_with_state(AppState::Error {
            message: "Forward failed".to_string(),
            hint: None,
        });

        app.handle_key_event(key_event(KeyCode::Esc)).unwrap();

        assert!(matches!(app.state, AppState::ShowRequestDetail));
        assert!(!app.should_quit);
    }

    #[test]
    fn error_retry_restarts_forward_when_target_is_valid() {
        let mut app = make_app_with_state(AppState::Error {
            message: "Forward failed".to_string(),
            hint: None,
        });
        app.selected_request = Some(make_request("POST", "/webhook"));
        app.attempted_forward = Some((
            app.selected_request.as_ref().unwrap().id.clone(),
            "http://localhost:3000".to_string(),
        ));

        app.handle_key_event(key_event(KeyCode::Char('r'))).unwrap();

        assert!(matches!(app.state, AppState::ForwardingRequest));
    }

    // === Export tests ===

    #[test]
    fn test_e_key_opens_export_menu() {
        let mut app = make_app_with_state(AppState::ShowRequestDetail);
        app.selected_request = Some(make_request("GET", "/test"));
        app.handle_key_event(key_event(KeyCode::Char('e'))).unwrap();
        assert!(matches!(app.state, AppState::ExportMenu));
    }

    #[test]
    fn test_e_key_no_request_stays_in_detail() {
        let mut app = make_app_with_state(AppState::ShowRequestDetail);
        app.selected_request = None;
        app.handle_key_event(key_event(KeyCode::Char('e'))).unwrap();
        assert!(matches!(app.state, AppState::ShowRequestDetail));
    }

    #[test]
    fn test_esc_from_export_menu_returns_to_detail() {
        let mut app = make_app_with_state(AppState::ExportMenu);
        app.handle_key_event(key_event(KeyCode::Esc)).unwrap();
        assert!(matches!(app.state, AppState::ShowRequestDetail));
    }

    #[test]
    fn test_generate_curl_basic_get() {
        let request = make_request("GET", "https://example.com/hook");
        let curl = App::generate_curl(&request, &request.url).unwrap();
        assert!(curl.contains("curl --request 'GET' --url 'https://example.com/hook'"));
        assert!(curl.contains("https://example.com/hook"));
        assert!(!curl.contains("--data-raw"));
    }

    #[test]
    fn test_generate_curl_post_with_body() {
        let request = make_request_with_headers(
            "POST",
            "https://example.com/hook",
            vec![("content-type", "application/json")],
        );
        let mut request = request;
        request.body = Some(r#"{"key":"value"}"#.to_string());

        let curl = App::generate_curl(&request, &request.url).unwrap();
        assert!(curl.contains("curl --request 'POST'"));
        assert!(curl.contains("--data-raw"));
        assert!(curl.contains("--header 'content-type: application/json'"));
    }

    #[test]
    fn generate_curl_shell_quotes_remote_derived_arguments() {
        let request = make_request_with_headers(
            "POST'; touch /tmp/method #",
            "https://example.com/'$(touch /tmp/url)",
            vec![("x-'header", "value'; touch /tmp/header #")],
        );

        let curl = App::generate_curl(&request, &request.url).unwrap();

        #[cfg(not(windows))]
        let expected = [
            "--request 'POST'\\''; touch /tmp/method #'",
            "--url 'https://example.com/'\\''$(touch /tmp/url)'",
            "--header 'x-'\\''header: value'\\''; touch /tmp/header #'",
        ];
        #[cfg(windows)]
        let expected = [
            "--request 'POST''; touch /tmp/method #'",
            "--url 'https://example.com/''$(touch /tmp/url)'",
            "--header 'x-''header: value''; touch /tmp/header #'",
        ];

        for argument in expected {
            assert!(
                curl.contains(argument),
                "generated curl missing {argument:?}: {curl}"
            );
        }
    }

    #[test]
    fn powershell_quote_keeps_command_separators_inside_one_argument() {
        assert_eq!(
            powershell_quote("GET'; Start-Process calc; #"),
            "'GET''; Start-Process calc; #'"
        );
    }

    #[test]
    fn generate_curl_uses_data_raw_for_at_prefixed_body() {
        let mut request = make_request("POST", "https://example.com/hook");
        request.body = Some("@/etc/passwd".to_string());

        let curl = App::generate_curl(&request, &request.url).unwrap();

        assert!(curl.contains("--data-raw '@/etc/passwd'"));
    }

    #[test]
    fn test_generate_curl_skips_internal_headers() {
        let request = make_request_with_headers(
            "GET",
            "https://example.com/hook",
            vec![
                ("cf-connecting-ip", "1.2.3.4"),
                ("x-forwarded-for", "1.2.3.4"),
                ("host", "example.com"),
                ("content-length", "42"),
                ("x-real-ip", "1.2.3.4"),
                ("authorization", "Bearer tok"),
            ],
        );

        let curl = App::generate_curl(&request, &request.url).unwrap();
        assert!(!curl.contains("cf-connecting-ip"));
        assert!(!curl.contains("x-forwarded-for"));
        assert!(!curl.contains("host"));
        assert!(!curl.contains("content-length"));
        assert!(!curl.contains("x-real-ip"));
        // authorization should be kept
        assert!(curl.contains("authorization"));
    }

    #[test]
    fn test_generate_curl_skips_untrusted_proxy_headers() {
        let request = make_request_with_headers(
            "POST",
            "https://example.com/hook",
            vec![
                ("Forwarded", "for=203.0.113.9"),
                ("X-Forwarded-Host", "evil.example"),
                ("True-Client-IP", "203.0.113.9"),
                ("Client-IP", "203.0.113.9"),
                ("x-client-ip", "203.0.113.9"),
                ("x-originating-ip", "203.0.113.9"),
                ("x-remote-ip", "203.0.113.9"),
                ("x-remote-addr", "203.0.113.9"),
                ("Via", "1.1 evil.example"),
                ("stripe-signature", "t=1,v1=abc"),
            ],
        );

        let curl = App::generate_curl(&request, &request.url).unwrap();

        assert!(!curl.contains("203.0.113.9"), "{curl}");
        assert!(!curl.contains("evil.example"), "{curl}");
        assert!(curl.contains("stripe-signature: t=1,v1=abc"), "{curl}");
    }

    #[test]
    fn test_generate_json_export() {
        let request = make_request("POST", "/webhook");
        let json = App::generate_json_export(&request).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed["method"], "POST");
        assert_eq!(parsed["url"], "/webhook");
    }

    // === Search / filter tests ===

    #[test]
    fn test_filter_requests_empty_query_returns_all() {
        let requests = vec![make_request("GET", "/a"), make_request("POST", "/b")].into();
        let result = App::filter_requests(&requests, "");
        assert_eq!(result, vec![0, 1]);
    }

    #[test]
    fn test_filter_requests_by_method() {
        let requests = vec![
            make_request("GET", "/a"),
            make_request("POST", "/b"),
            make_request("GET", "/c"),
        ]
        .into();
        let result = App::filter_requests(&requests, "POST");
        assert_eq!(result, vec![1]);
    }

    #[test]
    fn test_filter_requests_by_path() {
        let requests = vec![
            make_request("GET", "/api/webhook"),
            make_request("POST", "/api/users"),
            make_request("GET", "/webhook/test"),
        ]
        .into();
        let result = App::filter_requests(&requests, "webhook");
        assert_eq!(result, vec![0, 2]);
    }

    #[test]
    fn test_filter_requests_case_insensitive() {
        let requests = vec![
            make_request("GET", "/API/Webhook"),
            make_request("POST", "/other"),
        ]
        .into();
        let result = App::filter_requests(&requests, "webhook");
        assert_eq!(result, vec![0]);
    }

    #[test]
    fn listening_history_is_bounded_while_total_remains_lifetime_count() {
        let mut app = App::with_config(make_config());

        for index in 0..=MAX_LISTENING_REQUESTS {
            let mut request = make_request("POST", "/webhook");
            request.id = format!("req-{index}");
            app.push_listening_request(request);
        }

        assert_eq!(app.listening_requests.len(), MAX_LISTENING_REQUESTS);
        assert_eq!(
            app.listening_stats.total_requests,
            (MAX_LISTENING_REQUESTS + 1) as u64
        );
        assert_eq!(
            app.listening_requests
                .front()
                .map(|request| request.id.as_str()),
            Some("req-1")
        );
    }

    #[test]
    fn listening_history_truncates_oversized_bodies_before_storage() {
        let mut app = App::with_config(make_config());
        let mut request = make_request("POST", "/webhook");
        request.body = Some("x".repeat(MAX_BODY_SIZE + 1));

        app.push_listening_request(request);

        let stored = app.listening_requests.front().unwrap();
        assert!(stored.body.is_none());
        assert_eq!(stored.body_preview.as_ref().unwrap().len(), MAX_BODY_SIZE);
        assert!(stored.replay_body().is_err());
        assert!(app.listener_curl(stored).is_err());
        let json = App::generate_json_export(stored).unwrap();
        assert!(json.contains("\"body_state\": \"preview\""));
        assert!(!json.contains(TRUNCATED_BODY_MARKER));
    }

    #[test]
    fn export_filename_replaces_unsafe_characters() {
        assert_eq!(
            App::export_filename("req/../../unsafe", "json"),
            "hooklistener-req_______unsafe.json"
        );
    }

    #[cfg(unix)]
    #[test]
    fn save_export_to_directory_creates_private_file() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().unwrap();
        let path =
            App::save_export_to_directory("secret", "request", "json", directory.path()).unwrap();

        assert_eq!(
            std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[cfg(unix)]
    #[test]
    fn save_export_to_directory_refuses_preexisting_symlink() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("target");
        std::fs::write(&target, "unchanged").unwrap();
        let export = directory.path().join("hooklistener-request.json");
        symlink(&target, &export).unwrap();

        let result = App::save_export_to_directory("secret", "request", "json", directory.path());

        assert!(result.is_err());
        assert_eq!(std::fs::read_to_string(target).unwrap(), "unchanged");
    }

    #[test]
    fn test_slash_activates_search_in_listening() {
        let mut app = make_app_with_state(AppState::Listening);
        assert!(!app.search_active);
        app.handle_key_event(key_event(KeyCode::Char('/'))).unwrap();
        assert!(app.search_active);
    }

    #[test]
    fn test_status_message_clears_after_tick() {
        let mut app = App::with_config(make_config());
        app.status_message = Some(FeedbackMessage {
            kind: FeedbackKind::Success,
            message: "Copied!".to_string(),
            created_at: std::time::Instant::now() - std::time::Duration::from_secs(5),
        });
        app.tick();
        assert!(app.status_message.is_none());
    }

    #[test]
    fn available_update_persists_after_tick() {
        let mut app = App::with_config(make_config());
        app.available_update = Some("1.9.0".to_string());

        app.tick();

        assert_eq!(app.available_update.as_deref(), Some("1.9.0"));
    }
}
