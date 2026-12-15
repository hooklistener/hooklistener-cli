//! Interactive replay uses complete wire inputs, never display previews.
//! Nothing is persisted or serialized to the machine event stream.
use super::http::{TrustedForwardedHeaders, should_forward_request_header};
use crate::target_policy::TargetPolicy;
use anyhow::{Result, anyhow, ensure};
use sha2::{Digest, Sha256};
use std::sync::Arc;

pub(super) const MAX_REPLAY_BODY: usize = 64 * 1024;
const MAX_REPLAY_METADATA: usize = 32 * 1024;
const MAX_REPLAY_HEADERS: usize = 128;

pub(crate) struct ReplayInput {
    request_id: String,
    target: TargetPolicy,
    url: reqwest::Url,
    method: reqwest::Method,
    headers: Vec<(String, String)>,
    trusted: Option<TrustedForwardedHeaders>,
    body: Vec<u8>,
}

pub struct TunnelReplayRequest {
    input: ReplayInput,
    original_response_sha256: String,
    max_response_body_bytes: usize,
}

impl std::fmt::Debug for TunnelReplayRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TunnelReplayRequest")
            .field("body_bytes", &self.input.body.len())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct TunnelReplayOutcome {
    pub status: u16,
    pub duration_ms: u64,
    pub body_changed: bool,
}

impl TunnelReplayOutcome {
    pub fn body_comparison(self) -> &'static str {
        if self.body_changed {
            "body changed"
        } else {
            "body unchanged"
        }
    }
}

impl ReplayInput {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn capture(
        target: &TargetPolicy,
        trusted: Option<TrustedForwardedHeaders>,
        request_id: &str,
        method: &str,
        path: &str,
        query: &str,
        headers: &[(String, String)],
        body: &[u8],
    ) -> Option<Self> {
        if body.len() > MAX_REPLAY_BODY
            || headers.len() > MAX_REPLAY_HEADERS
            || path.len()
                + query.len()
                + method.len()
                + headers
                    .iter()
                    .map(|(k, v)| k.len() + v.len())
                    .sum::<usize>()
                > MAX_REPLAY_METADATA
        {
            return None;
        }
        let url = target.request_url(path, Some(query)).ok()?;
        let method = reqwest::Method::from_bytes(method.as_bytes()).ok()?;
        Some(Self {
            request_id: request_id.into(),
            target: target.clone(),
            url,
            method,
            trusted,
            headers: headers.to_vec(),
            body: body.to_vec(),
        })
    }

    // Only a completed original exchange can be dispatched again.
    pub(crate) fn complete(
        self,
        original_response_sha256: String,
        max_response_body_bytes: usize,
    ) -> Arc<TunnelReplayRequest> {
        Arc::new(TunnelReplayRequest {
            input: self,
            original_response_sha256,
            max_response_body_bytes,
        })
    }
}

impl TunnelReplayRequest {
    pub fn request_id(&self) -> &str {
        &self.input.request_id
    }

    pub(crate) fn retained_bytes(&self) -> usize {
        self.input.body.len()
            + self.input.request_id.len()
            + self.input.url.as_str().len()
            + self.input.method.as_str().len()
            + self.original_response_sha256.len()
            + self
                .input
                .headers
                .iter()
                .map(|(k, v)| k.len() + v.len())
                .sum::<usize>()
    }

    pub(crate) fn body_size(&self) -> u64 {
        self.input.body.len() as u64
    }

    pub(crate) fn preview(&self) -> Option<String> {
        super::body_preview(
            &self.input.body,
            &self.input.headers.iter().cloned().collect(),
        )
    }

    pub async fn send(&self) -> Result<TunnelReplayOutcome> {
        let input = &self.input;
        let client = input.target.http_client()?;
        let mut request = client.request(input.method.clone(), input.url.clone());
        for (name, value) in &input.headers {
            if should_forward_request_header(name) {
                request = request.header(name, value);
            }
        }
        if let Some(trusted) = &input.trusted {
            request = trusted.apply(request);
        }
        let started_at = std::time::Instant::now();
        let mut response = request
            .body(input.body.clone())
            .send()
            .await
            .map_err(|error| anyhow!(error.without_url()))?;
        let status = response.status().as_u16();
        let mut bytes = 0usize;
        let mut digest = Sha256::new();
        // A 2xx head can precede a broken stream. Read to completion under
        // the pinned client's timeout and compare without retaining the body.
        while let Some(chunk) = response.chunk().await.map_err(|e| {
            anyhow!(
                "HTTP {status}, incomplete local response: {}",
                e.without_url()
            )
        })? {
            bytes = bytes.saturating_add(chunk.len());
            ensure!(
                bytes <= self.max_response_body_bytes,
                "HTTP {status}, local response exceeded the tunnel body limit"
            );
            digest.update(&chunk);
        }
        Ok(TunnelReplayOutcome {
            status,
            body_changed: format!("{:x}", digest.finalize()) != self.original_response_sha256,
            duration_ms: started_at.elapsed().as_millis() as u64,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn binary_replay_keeps_payload_repeated_queries_and_headers_without_following_redirects()
    {
        let mut server = mockito::Server::new_async().await;
        let original = server
            .mock("POST", "/base/hook?x=1&x=2")
            .match_header("x-signature", "original")
            .match_request(|req| {
                req.header("x-list")
                    .iter()
                    .map(|h| h.as_bytes())
                    .eq([b"first".as_slice(), b"second".as_slice()])
            })
            .match_header("x-forwarded-host", "example.hook.events")
            .match_header("x-forwarded-proto", "https")
            .match_header("forwarded", mockito::Matcher::Missing)
            .match_header("x-real-ip", mockito::Matcher::Missing)
            .match_body(vec![0, 255, 1])
            .with_status(307)
            .with_header("location", "/unexpected")
            .create_async()
            .await;
        let unexpected = server
            .mock("POST", "/unexpected")
            .expect(0)
            .create_async()
            .await;
        let policy = TargetPolicy::resolve(&format!("{}/base", server.url()), false, false)
            .await
            .unwrap();
        let headers = [
            ("X-Signature", "original"),
            ("x-list", "first"),
            ("x-list", "second"),
            ("x-forwarded-host", "wrong.example"),
            ("forwarded", "untrusted"),
            ("x-real-ip", "untrusted"),
            ("content-length", "123"),
        ]
        .map(|(k, v)| (k.to_owned(), v.to_owned()));
        let replay = ReplayInput::capture(
            &policy,
            TrustedForwardedHeaders::from_public_host("example.hook.events"),
            "id",
            "POST",
            "hook",
            "x=1&x=2",
            &headers,
            &[0, 255, 1],
        )
        .unwrap()
        .complete(format!("{:x}", Sha256::digest([])), 1024);
        assert!(replay.preview().unwrap().starts_with("[binary body:"));
        assert!(!format!("{replay:?}").contains("original"));
        let outcome = replay.send().await.unwrap();
        assert_eq!(outcome.status, 307);
        assert!(!outcome.body_changed);
        original.assert_async().await;
        unexpected.assert_async().await;
    }

    #[tokio::test]
    async fn compares_complete_response_bytes_and_rejects_oversize_responses() {
        let mut server = mockito::Server::new_async().await;
        let signed = b" { \"k\": true }\r\n";
        let result = server
            .mock("POST", "/")
            .match_header("x-signature", "unchanged")
            .match_body(signed.to_vec())
            .with_body(vec![255u8, 0, 3])
            .expect(3)
            .create_async()
            .await;
        let policy = TargetPolicy::resolve(&server.url(), false, false)
            .await
            .unwrap();
        let replay = |original: &[u8], limit| {
            ReplayInput::capture(
                &policy,
                None,
                "id",
                "POST",
                "/",
                "",
                &[("X-Signature".into(), "unchanged".into())],
                signed,
            )
            .unwrap()
            .complete(format!("{:x}", Sha256::digest(original)), limit)
        };
        let matching = replay(&[255, 0, 3], 3).send().await.unwrap();
        assert_eq!(matching.body_comparison(), "body unchanged");
        let changed = replay(&[255, 0, 2], 3).send().await.unwrap();
        assert_eq!(changed.body_comparison(), "body changed");
        assert!(
            replay(&[], 2)
                .send()
                .await
                .unwrap_err()
                .to_string()
                .contains("exceeded")
        );
        result.assert_async().await;
    }

    #[tokio::test]
    async fn a_success_status_with_a_truncated_response_is_not_a_completed_replay() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let target = TargetPolicy::resolve(&url, false, false).await.unwrap();
        let handler = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(socket.read_u8().await.unwrap());
            }
            socket
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\nConnection: close\r\n\r\nshort",
                )
                .await
                .unwrap();
            socket.shutdown().await.unwrap();
        });
        let replay = ReplayInput::capture(&target, None, "id", "GET", "/", "", &[], &[])
            .unwrap()
            .complete(format!("{:x}", Sha256::digest(b"short")), 32);
        let error = replay.send().await.unwrap_err();
        assert!(
            error.to_string().contains("incomplete local response"),
            "{error}"
        );
        handler.await.unwrap();
    }

    #[tokio::test]
    async fn replay_accepts_known_empty_and_refuses_incomplete_inputs() {
        let policy = TargetPolicy::resolve("http://127.0.0.1:4567", false, false)
            .await
            .unwrap();
        let capture = |path: &str, body: &[u8]| {
            ReplayInput::capture(&policy, None, "id", "POST", path, "", &[], body)
        };
        assert!(capture("/", &[]).is_some());
        assert!(capture("/", &vec![1; MAX_REPLAY_BODY]).is_some());
        assert!(capture("/", &vec![1; MAX_REPLAY_BODY + 1]).is_none());
        assert!(capture(&"x".repeat(MAX_REPLAY_METADATA), &[]).is_none());
        let signed = b" { \"k\": true }\r\n";
        assert_eq!(capture("/", signed).unwrap().body, signed);
    }
}
