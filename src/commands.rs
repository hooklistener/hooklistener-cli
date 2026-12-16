//! Command implementations, one module per top-level subcommand, plus helpers they share.

pub mod anon;
pub mod cases;
pub mod completions;
pub mod config;
pub mod endpoint;
mod guest_claim;
pub mod inbox;
pub mod listen;
pub mod login;
pub mod monitor;
pub mod org;
pub mod share;
pub mod static_tunnel;
pub mod tunnel;

use anyhow::{Result, anyhow};
use std::future::Future;
use std::io::{self, IsTerminal, Write};
use tokio::task::JoinHandle;

use crate::render::{OutputStatus, eprint_field, eprint_status, sanitize_terminal_display};

/// One monotonic deadline across all server polls. A zero timeout always makes
/// one immediate query. Positive sub-second waits use a one-second server poll
/// which is cancelled locally when the caller's deadline expires.
async fn wait_until<T, F: Future<Output = Result<Option<T>>>>(
    timeout: std::time::Duration,
    mut poll: impl FnMut(u64) -> F,
) -> Result<Option<T>> {
    use tokio::time::{Instant, timeout_at};
    if timeout.is_zero() {
        return poll(0).await;
    }
    let deadline = Instant::now() + timeout;
    loop {
        let start = Instant::now();
        let remaining = deadline.saturating_duration_since(start);
        if remaining.is_zero() {
            return Ok(None);
        }
        let seconds = (remaining.as_secs() + u64::from(remaining.subsec_nanos() != 0)).min(60);
        match timeout_at(deadline, poll(seconds)).await {
            Err(_) => return Ok(None),
            Ok(Ok(None)) => {
                // Some proxies return an immediate empty response. Avoid a tight
                // request loop without losing the last fraction of the timeout.
                let retry = (start + std::time::Duration::from_millis(25)).min(deadline);
                if retry > Instant::now() {
                    tokio::time::sleep_until(retry).await;
                }
            }
            Ok(result) => return result,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum WorkerCompletion<T> {
    Stream(T),
    Shutdown,
}

pub async fn supervise_json_worker<T, S: Future<Output = T>, Q: Future<Output = Result<()>>>(
    worker: JoinHandle<()>,
    stream: S,
    shutdown: Q,
) -> Result<WorkerCompletion<T>> {
    tokio::pin!(stream);
    tokio::pin!(shutdown);
    let result = tokio::select! {
        value = &mut stream => WorkerCompletion::Stream(value),
        signal = &mut shutdown => { signal?; WorkerCompletion::Shutdown }
    };
    worker.abort();
    if let Err(error) = worker.await
        && !error.is_cancelled()
    {
        return Err(error.into());
    }
    Ok(result)
}

pub fn confirmation_is_yes(input: &str) -> bool {
    input.trim().eq_ignore_ascii_case("yes")
}

pub fn confirm_destructive_action(
    title: &str,
    resource: &str,
    organization_id: &str,
    confirmed: bool,
    json: bool,
) -> Result<bool> {
    if confirmed {
        return Ok(true);
    }

    if json || !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        return Err(anyhow!(
            "Confirmation required for {resource}. Re-run with --yes after verifying the resource and organization."
        ));
    }

    eprint_status(OutputStatus::Warn, title);
    eprintln!();
    eprint_field("RESOURCE", sanitize_terminal_display(resource));
    eprint_field("ORGANIZATION", sanitize_terminal_display(organization_id));
    eprint_field("CONSEQUENCE", "This action cannot be undone.");
    eprint!("TYPE YES      Type `yes` to continue: ");
    io::stderr().flush()?;

    let mut response = String::new();
    io::stdin().read_line(&mut response)?;
    if confirmation_is_yes(&response) {
        return Ok(true);
    }

    eprintln!();
    eprint_status(OutputStatus::Info, "COMMAND CANCELED");
    eprint_field("ACTION", "No changes were made.");
    Ok(false)
}

#[cfg(test)]
mod wait_tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn only_zero_is_an_immediate_check_and_positive_waits_round_up() {
        for (timeout, expected) in [(0, 0), (500, 1), (1000, 1), (1500, 2), (60_500, 60)] {
            let mut calls = vec![];
            let result = wait_until(Duration::from_millis(timeout), |seconds| {
                calls.push(seconds);
                std::future::ready(Ok(Some("received")))
            })
            .await
            .unwrap();
            assert_eq!(calls, [expected]);
            assert_eq!(result, Some("received"));
        }
    }

    #[tokio::test]
    async fn a_slow_poll_cannot_outlive_a_short_deadline() {
        let start = tokio::time::Instant::now();
        let limit = Duration::from_millis(25);
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            wait_until::<(), _>(limit, |seconds| {
                assert_eq!(seconds, 1);
                std::future::pending()
            }),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(result, None);
        assert!(start.elapsed() >= limit);
    }

    #[tokio::test]
    async fn early_empty_polls_retry_without_spinning() {
        let mut calls = 0;
        let result = wait_until(Duration::from_secs(2), |_| {
            calls += 1;
            std::future::ready(Ok((calls == 2).then_some("arrived")))
        })
        .await
        .unwrap();
        assert_eq!(result, Some("arrived"));
        assert_eq!(calls, 2);
    }
}
