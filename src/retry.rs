//! API retry policy: transient failures are retried with exponential backoff,
//! capped and jittered so concurrent agents hitting a shared rate limit do
//! not retry in lockstep.

use std::future::Future;
use std::time::Duration;

use fastrand::Rng;

pub const DEFAULT_MAX_ATTEMPTS: u32 = 3;
pub const DEFAULT_BASE_DELAY_MS: u64 = 1000;
pub const DEFAULT_MAX_DELAY_MS: u64 = 30000;

/// A plain failure for tests of the policy itself: an HTTP status, a
/// transport error code (`ECONNRESET`, ...) and a message.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetryableError {
    pub status: Option<u16>,
    pub code: Option<String>,
    pub message: String,
}

/// Anything the retry policy can inspect: an HTTP status, a transport error
/// code (`ECONNRESET`, ...) and the message.
pub trait Retryable {
    fn status(&self) -> Option<u16>;
    fn code(&self) -> Option<&str>;
    fn message(&self) -> &str;
}

#[cfg(test)]
impl Retryable for RetryableError {
    fn status(&self) -> Option<u16> {
        self.status
    }
    fn code(&self) -> Option<&str> {
        self.code.as_deref()
    }
    fn message(&self) -> &str {
        &self.message
    }
}

const TRANSIENT_CODES: &[&str] = &[
    "ECONNRESET",
    "ETIMEDOUT",
    "ECONNREFUSED",
    "EAI_AGAIN",
    "ECONNABORTED",
    "EPIPE",
    "ENOTFOUND",
];

pub fn is_retryable_status(status: u16) -> bool {
    status == 429 || status == 408 || status == 409 || status >= 500
}

/// Mirrors the TypeScript rule and its order: a status (or a status quoted in
/// the message) decides on its own, then the transport code, then the message.
pub fn is_retryable_error(err: Option<&dyn Retryable>) -> bool {
    let Some(err) = err else {
        return false;
    };
    if let Some(status) = err.status() {
        return is_retryable_status(status);
    }
    if let Some(status) = status_in_message(err.message()) {
        return is_retryable_status(status);
    }
    if let Some(code) = err.code() {
        if TRANSIENT_CODES.contains(&code) {
            return true;
        }
    }
    const PATTERN: &str = "(?i)fetch failed|network|socket hang up|connection error|terminated";
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(PATTERN).expect("valid regex"))
        .is_match(err.message())
}

fn status_in_message(message: &str) -> Option<u16> {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"status code (\d{3})").expect("valid regex"));
    re.captures(message)?.get(1)?.as_str().parse().ok()
}

/// Exponential backoff capped at `max_delay_ms`, jittered by ±25%.
pub fn retry_delay_ms(attempt: u32, base_delay_ms: u64, max_delay_ms: u64) -> u64 {
    let exponential =
        (base_delay_ms as f64 * 2f64.powi(attempt.max(1) as i32 - 1)).min(max_delay_ms as f64);
    (exponential * (0.75 + Rng::new().f64() * 0.5)).round() as u64
}

#[derive(Debug, Clone, Default)]
pub struct RetryOptions {
    pub attempts: Option<u32>,
    pub base_delay_ms: Option<u64>,
    pub max_delay_ms: Option<u64>,
}

/// Runs `attempt_fn` until it succeeds, the attempts run out, or the failure
/// is not retryable.
pub async fn with_retry<T, E, Fut>(
    mut attempt_fn: impl FnMut() -> Fut,
    options: RetryOptions,
    mut on_retry: impl FnMut(&E, u32, u64),
) -> Result<T, E>
where
    Fut: Future<Output = Result<T, E>>,
    E: Retryable,
{
    let attempts = options.attempts.unwrap_or(DEFAULT_MAX_ATTEMPTS).max(1);
    let base_delay_ms = options.base_delay_ms.unwrap_or(DEFAULT_BASE_DELAY_MS);
    let max_delay_ms = options.max_delay_ms.unwrap_or(DEFAULT_MAX_DELAY_MS);

    let mut attempt = 1;
    loop {
        match attempt_fn().await {
            Ok(value) => return Ok(value),
            Err(err) => {
                if attempt >= attempts || !is_retryable_error(Some(&err)) {
                    return Err(err);
                }
                let delay_ms = retry_delay_ms(attempt, base_delay_ms, max_delay_ms);
                on_retry(&err, attempt + 1, delay_ms);
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                attempt += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error(status: Option<u16>, code: Option<&str>, message: &str) -> RetryableError {
        RetryableError {
            status,
            code: code.map(str::to_string),
            message: message.to_string(),
        }
    }

    #[test]
    fn retries_rate_limit_timeout_conflict_and_server_errors() {
        for status in [429u16, 408, 409, 503] {
            assert!(
                is_retryable_error(Some(&error(Some(status), None, ""))),
                "{status}"
            );
        }
        assert!(is_retryable_error(Some(&error(
            None,
            None,
            "Request failed with status code 502"
        ))));
    }

    #[test]
    fn does_not_retry_client_errors_or_unknown_failures() {
        for status in [400u16, 401] {
            assert!(
                !is_retryable_error(Some(&error(Some(status), None, ""))),
                "{status}"
            );
        }
        assert!(!is_retryable_error(Some(&error(
            None,
            None,
            "Something odd happened"
        ))));
        assert!(!is_retryable_error(None));
    }

    #[test]
    fn retries_transient_network_errors() {
        for code in ["ECONNRESET", "ETIMEDOUT"] {
            assert!(
                is_retryable_error(Some(&error(None, Some(code), ""))),
                "{code}"
            );
        }
        assert!(is_retryable_error(Some(&error(None, None, "fetch failed"))));
        assert!(is_retryable_error(Some(&error(
            None,
            None,
            "Connection error."
        ))));
    }

    #[test]
    fn a_status_in_the_message_decides_on_its_own() {
        assert!(!is_retryable_error(Some(&error(
            None,
            Some("ECONNRESET"),
            "status code 400"
        ))));
    }

    #[test]
    fn applies_jitter_around_the_exponential_backoff() {
        for _ in 0..50 {
            let delay = retry_delay_ms(2, 1000, DEFAULT_MAX_DELAY_MS);
            assert!((1500..=2500).contains(&delay), "{delay}");
        }
    }

    #[test]
    fn caps_the_backoff() {
        for _ in 0..50 {
            let delay = retry_delay_ms(30, 1000, 8000);
            assert!((6000..=10000).contains(&delay), "{delay}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn retries_until_success_and_reports_each_retry() {
        let mut calls = 0;
        let mut retries = Vec::new();
        let result: Result<&str, RetryableError> = with_retry(
            || {
                calls += 1;
                std::future::ready(if calls < 3 {
                    Err(error(Some(503), None, "upstream down"))
                } else {
                    Ok("ok")
                })
            },
            RetryOptions::default(),
            |err: &RetryableError, next, delay| retries.push((err.status, next, delay)),
        )
        .await;
        assert_eq!(result, Ok("ok"));
        assert_eq!(calls, 3);
        assert_eq!(retries.len(), 2);
        assert_eq!(retries[0].1, 2);
    }

    #[tokio::test(start_paused = true)]
    async fn stops_immediately_on_a_non_retryable_failure() {
        let mut calls = 0;
        let result: Result<(), RetryableError> = with_retry(
            || {
                calls += 1;
                std::future::ready(Err(error(Some(401), None, "bad key")))
            },
            RetryOptions::default(),
            |_, _, _| {},
        )
        .await;
        assert_eq!(result.unwrap_err().status, Some(401));
        assert_eq!(calls, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn gives_up_after_the_configured_attempts() {
        let mut calls = 0;
        let result: Result<(), RetryableError> = with_retry(
            || {
                calls += 1;
                std::future::ready(Err(error(Some(500), None, "down")))
            },
            RetryOptions {
                attempts: Some(2),
                ..RetryOptions::default()
            },
            |_, _, _| {},
        )
        .await;
        assert_eq!(result.unwrap_err().status, Some(500));
        assert_eq!(calls, 2);
    }
}
