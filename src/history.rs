//! Filter retained records in capture order, independent of display order.
//! Normalize payload text once on arrival and re-evaluate only changed entries.
//! Both the normalized copy and original count against the history byte budget.
use crate::{
    app::{ListeningActivity, TunnelRequest},
    models::{WebhookRequest, tunnel_request_source},
};
use memchr::memmem::Finder;
use std::collections::{HashMap, VecDeque};

const HISTORY_BYTES: usize = 128 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct Matches {
    raw: String,
    filter: Filter,
    entries: VecDeque<Entry>,
    bytes: usize,
}

struct Entry {
    hit: bool,
    normalized: [Option<Box<str>>; 2],
    bytes: usize,
}

impl Entry {
    fn new(request: &impl Searchable, filter: &Filter) -> Self {
        let mut bytes = request.metadata_bytes();
        let normalized = request.bodies().map(|text| {
            let text = text?;
            bytes += text.len();
            let lower = text.to_lowercase();
            if lower == text {
                return None;
            }
            bytes += lower.len();
            Some(lower.into_boxed_str())
        });
        let mut entry = Self {
            hit: false,
            normalized,
            bytes,
        };
        entry.update(request, filter);
        entry
    }

    fn update(&mut self, request: &impl Searchable, filter: &Filter) {
        self.hit = request.matches(filter, || {
            self.normalized
                .iter()
                .zip(request.bodies())
                .any(|(lower, original)| {
                    lower
                        .as_deref()
                        .or(original)
                        .is_some_and(|s| filter.pattern.find(s.as_bytes()).is_some())
                })
        });
    }
}

pub(crate) struct Filter {
    field: String,
    pattern: Finder<'static>,
}

impl Default for Filter {
    fn default() -> Self {
        Self::parse("", false)
    }
}

impl Filter {
    fn parse(query: &str, supports_pins: bool) -> Self {
        let query = query.trim().to_lowercase();
        let (field, value) = match query.split_once(':') {
            _ if supports_pins && matches!(query.as_str(), "pin" | "pinned") => ("pin", "true"),
            Some(("pin" | "pinned", _)) if !supports_pins => ("", query.as_str()),
            Some((field, value))
                if matches!(
                    field.trim(),
                    "id" | "method"
                        | "path"
                        | "url"
                        | "status"
                        | "body"
                        | "headers"
                        | "header"
                        | "from"
                        | "ip"
                        | "error"
                        | "pin"
                        | "pinned"
                ) =>
            {
                (field.trim(), value.trim())
            }
            _ => ("", query.as_str()),
        };
        Self {
            field: field.into(),
            pattern: Finder::new(value).into_owned(),
        }
    }

    fn contains(&self, value: &str) -> bool {
        self.pattern.find(value.as_bytes()).is_some()
            || self.pattern.find(value.to_lowercase().as_bytes()).is_some()
    }

    fn status(&self, code: Option<u16>, failed: bool) -> bool {
        match code {
            Some(code) => self.contains(&code.to_string()),
            None if failed => self.contains("failed") || self.contains("error"),
            None => self.contains("pending"),
        }
    }

    fn headers(&self, headers: &std::collections::HashMap<String, String>) -> bool {
        headers
            .iter()
            .any(|(k, v)| self.contains(k) || self.contains(v))
    }
}

fn map_bytes(values: &HashMap<String, String>) -> usize {
    values.iter().map(|(k, v)| k.len() + v.len()).sum()
}

pub(crate) trait Searchable {
    const SUPPORTS_PINS: bool = false;
    fn metadata_bytes(&self) -> usize;
    fn bodies(&self) -> [Option<&str>; 2];
    fn matches(&self, filter: &Filter, body: impl FnOnce() -> bool) -> bool;
}

impl Searchable for WebhookRequest {
    fn metadata_bytes(&self) -> usize {
        self.id.len()
            + self.remote_addr.len()
            + self.method.len()
            + self.url.len()
            + self.path.as_ref().map_or(0, String::len)
            + self.created_at.len()
            + map_bytes(&self.headers)
            + map_bytes(&self.query_params)
    }

    fn bodies(&self) -> [Option<&str>; 2] {
        [self.body.as_deref().or(self.body_preview.as_deref()), None]
    }

    fn matches(&self, filter: &Filter, body: impl FnOnce() -> bool) -> bool {
        let has = |s: &str| filter.contains(s);
        let path = || has(&self.url) || self.path.as_deref().is_some_and(has);
        match filter.field.as_str() {
            "id" => has(&self.id),
            "method" => has(&self.method),
            "path" | "url" => path(),
            "header" | "headers" => filter.headers(&self.headers),
            "from" | "ip" => {
                if self.remote_addr == "Tunnel" {
                    has(&tunnel_request_source(&self.headers))
                } else {
                    has(&self.remote_addr)
                }
            }
            // Delivery fields arrive separately, keyed by request ID.
            "status" | "error" => true,
            "body" => body(),
            _ => {
                filter.pattern.needle().is_empty()
                    || has(&self.id)
                    || has(&self.method)
                    || path()
                    || has(&self.remote_addr)
                    || body()
            }
        }
    }
}

impl Searchable for TunnelRequest {
    const SUPPORTS_PINS: bool = true;
    fn metadata_bytes(&self) -> usize {
        self.request_id.len()
            + self.method.len()
            + self.path.len()
            + self.query_string.len()
            + self.error.as_ref().map_or(0, String::len)
            + map_bytes(&self.headers)
            + self.response_headers.as_ref().map_or(0, map_bytes)
            + self.replay_input.as_ref().map_or(0, |r| r.retained_bytes())
    }

    fn bodies(&self) -> [Option<&str>; 2] {
        [self.body.as_deref(), self.response_body.as_deref()]
    }

    fn matches(&self, filter: &Filter, body: impl FnOnce() -> bool) -> bool {
        let has = |s: &str| filter.contains(s);
        let path = || has(&self.path) || has(&self.query_string);
        let status = || filter.status(self.status, self.error.is_some());
        match filter.field.as_str() {
            "id" => has(&self.request_id),
            "method" => has(&self.method),
            "path" | "url" => path(),
            "status" => status(),
            "body" => body(),
            "header" | "headers" => filter.headers(&self.headers),
            "from" | "ip" => has(&tunnel_request_source(&self.headers)),
            "error" => self.error.as_deref().is_some_and(has),
            "pinned" | "pin" => match filter.pattern.needle() {
                b"true" | b"yes" | b"1" | b"on" => self.pinned,
                b"false" | b"no" | b"0" | b"off" => !self.pinned,
                _ => false,
            },
            _ => {
                filter.pattern.needle().is_empty()
                    || has(&self.request_id)
                    || has(&self.method)
                    || path()
                    || status()
                    || self.error.as_deref().is_some_and(has)
                    || filter.headers(&self.headers)
                    || body()
            }
        }
    }
}

impl Matches {
    pub fn listener_indices(
        &mut self,
        requests: &VecDeque<WebhookRequest>,
        query: &str,
        activity: &HashMap<String, ListeningActivity>,
    ) -> Vec<usize> {
        let mut indices = self.indices(requests, query);
        if self.filters_delivery() {
            indices.retain(|&i| {
                let delivery = activity
                    .get(&requests[i].id)
                    .and_then(|a| a.delivery.as_ref());
                if self.filter.field == "error" {
                    delivery
                        .and_then(|d| d.error.as_deref())
                        .is_some_and(|s| self.filter.contains(s))
                } else {
                    self.filter
                        .status(delivery.and_then(|d| d.status), delivery.is_some())
                }
            });
        }
        indices
    }

    pub fn filters_delivery(&self) -> bool {
        matches!(self.filter.field.as_str(), "status" | "error")
    }

    pub fn indices<T: Searchable>(&mut self, requests: &VecDeque<T>, query: &str) -> Vec<usize> {
        if self.entries.len() != requests.len() {
            self.entries.clear();
            self.bytes = 0;
            for r in requests {
                self.push(r);
            }
        }
        if self.raw != query {
            self.raw = query.to_string();
            self.filter = Filter::parse(query, T::SUPPORTS_PINS);
            for (entry, request) in self.entries.iter_mut().zip(requests) {
                entry.update(request, &self.filter);
            }
        }
        self.entries
            .iter()
            .enumerate()
            .filter_map(|(i, entry)| entry.hit.then_some(i))
            .collect()
    }

    pub fn push(&mut self, request: &impl Searchable) {
        let entry = Entry::new(request, &self.filter);
        self.bytes += entry.bytes;
        self.entries.push_back(entry);
    }

    pub fn over_budget(&self) -> bool {
        self.bytes > HISTORY_BYTES
    }

    pub fn evict(&mut self) {
        if let Some(entry) = self.entries.pop_front() {
            self.bytes -= entry.bytes;
        }
    }

    pub fn changed(&mut self, index: usize, request: &impl Searchable) {
        if let Some(entry) = self.entries.get_mut(index) {
            self.bytes -= entry.bytes;
            *entry = Entry::new(request, &self.filter);
            self.bytes += entry.bytes;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Simulate large records without allocating the entire history budget.
    struct Record(usize, &'static str);
    impl Searchable for Record {
        fn metadata_bytes(&self) -> usize {
            self.0
        }
        fn bodies(&self) -> [Option<&str>; 2] {
            [Some(self.1), None]
        }
        fn matches(&self, _: &Filter, body: impl FnOnce() -> bool) -> bool {
            body()
        }
    }

    #[test]
    fn retained_bytes_include_normalized_payloads_and_shrink_on_change_and_eviction() {
        let mut matches = Matches::default();
        matches.push(&Record(HISTORY_BYTES - 4, "xx"));
        assert!(!matches.over_budget());
        matches.push(&Record(0, "Hi"));
        assert!(matches.over_budget());
        matches.changed(0, &Record(0, "x"));
        assert!(!matches.over_budget());
        assert_eq!(matches.bytes, 5);
        matches.evict();
        matches.evict();
        assert_eq!(matches.bytes, 0);
    }
}
