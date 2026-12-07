//! S1 review R4: secrets must not reach logs, `job_runs.error` or backups.
//!
//! Contract: `ghost_alpha::jobs::redact_secrets(&str) -> String` masks the VALUE of `token=`,
//! `apikey=`, `api_key=` and `key=` query/assignment pairs (up to the next `&`, whitespace, quote
//! or closing paren) and of `Authorization: Bearer <value>`; all other text is unchanged. The
//! replacement text is not pinned. The runner applies it to the stored error and the appended
//! log output, and Finnhub provider errors no longer embed the request URL.

#![cfg(unix)]

#[path = "jobs_support/mod.rs"]
mod support;

use chrono::NaiveDate;
use ghost_alpha::data::fetcher::FinnhubClient;
use ghost_alpha::data::provider::DataProvider;
use ghost_alpha::error::DataError;
use ghost_alpha::jobs::redact_secrets;
use support::*;

#[test]
fn test_redact_secrets_when_query_keys_present_should_mask_values_and_keep_the_rest() {
    for key in ["token", "apikey", "api_key", "key"] {
        let input = format!("GET https://h.example/v1/q?symbol=AAPL&{key}=SECRET123&res=D failed");
        let out = redact_secrets(&input);
        assert!(!out.contains("SECRET123"), "{key}: {out}");
        assert!(out.contains("symbol=AAPL"), "{key}: {out}");
        assert!(out.contains("res=D"), "{key}: {out}");
        assert!(out.contains(&format!("{key}=")), "{key} name kept: {out}");
        assert!(out.ends_with("failed"), "{out}");
    }
}

#[test]
fn test_redact_secrets_when_key_is_last_param_or_parenthesised_should_mask_it() {
    let out = redact_secrets("error sending request for url (https://h/x?a=1&token=SECRET123)");
    assert!(!out.contains("SECRET123"), "{out}");
    assert!(out.contains("a=1"), "{out}");
}

#[test]
fn test_redact_secrets_when_several_secrets_should_mask_all() {
    let out =
        redact_secrets("a?token=AAA111&x=1 and b?api_key=BBB222 Authorization: Bearer CCC333");
    for s in ["AAA111", "BBB222", "CCC333"] {
        assert!(!out.contains(s), "{s} leaked: {out}");
    }
    assert!(out.contains("x=1"));
}

#[test]
fn test_redact_secrets_when_authorization_bearer_should_mask_token() {
    let out = redact_secrets("sent header Authorization: Bearer abc.def-123 to host");
    assert!(!out.contains("abc.def-123"), "{out}");
    assert!(out.contains("Authorization"), "{out}");
    assert!(out.ends_with("to host"), "{out}");
}

#[test]
fn test_redact_secrets_when_nothing_secret_should_return_text_unchanged() {
    for s in [
        "",
        "plain failure: status=200 symbol=AAPL rows=3",
        "line one\nline two with = signs a=b\n",
        "unicode ✓ ok",
    ] {
        assert_eq!(redact_secrets(s), s);
    }
}

#[test]
fn test_run_when_child_stderr_has_a_token_should_not_store_or_log_it() {
    let sb = Sandbox::new();
    let script = "echo 'GET https://h/p?symbol=A&token=SECRET123 failed' >&2; \
                  echo 'out: apikey=SECRET123'; exit 1";
    let runner = sb.runner(vec![sh_job("demo", script)]);

    runner.run("demo").unwrap();

    let err = sb.store().last_run("demo").unwrap().unwrap().error.unwrap();
    assert!(!err.contains("SECRET123"), "error column leaked: {err}");
    assert!(err.contains("failed"), "useful context kept: {err}");
    for entry in std::fs::read_dir(sb.log_dir()).unwrap() {
        let text = std::fs::read_to_string(entry.unwrap().path()).unwrap();
        assert!(!text.contains("SECRET123"), "log leaked: {text}");
        assert!(text.contains("failed"));
    }
}

#[tokio::test]
async fn test_finnhub_http_error_when_connection_dropped_should_not_contain_key_or_query() {
    // A local listener that accepts and immediately drops each connection yields a real
    // reqwest transport error without any network access.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            drop(conn);
        }
    });
    // `new_with_base_url` is #[cfg(test)]-only inside the crate; `base_url` is a pub field.
    let mut client = FinnhubClient::new("KEYSECRET777".to_string());
    client.base_url = format!("http://{addr}");

    let res = client
        .fetch_candles(
            "AAPL",
            NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            NaiveDate::from_ymd_opt(2026, 1, 31).unwrap(),
        )
        .await;

    let e = res.expect_err("dropped connection must be an error");
    assert!(matches!(e, DataError::Http(_)), "{e:?}");
    let shown = format!("{e} | {e:?}");
    assert!(!shown.contains("KEYSECRET777"), "key leaked: {shown}");
    assert!(!shown.contains("token="), "query string leaked: {shown}");
}

// ------------------------------------------------------------------ N3: webhook errors

#[tokio::test]
async fn test_webhook_error_when_connection_dropped_should_not_leak_url_path() {
    use ghost_alpha::alerts::channel::{AlertChannel, OutboundAlert};
    use ghost_alpha::alerts::webhook::WebhookChannel;
    use ghost_alpha::data::models::Severity;

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            drop(conn);
        }
    });
    let url = format!("http://{addr}/services/T000/B000/SECRETPATH");
    let ch = WebhookChannel::new(url.clone(), None, &[], "test-hook".to_string());
    let alert = OutboundAlert {
        ticker: "AAPL".to_string(),
        alert_type: "test".to_string(),
        severity: Severity::Info,
        message: "hello".to_string(),
        composite_score: 1.0,
        narrative: None,
    };

    let e = ch
        .send(&alert)
        .await
        .expect_err("dropped connection is an error");

    let shown = format!("{e} | {e:?}");
    assert!(!shown.contains("SECRETPATH"), "path secret leaked: {shown}");
    assert!(!shown.contains(&url), "full URL leaked: {shown}");
    assert!(!shown.contains("/services/"), "path leaked: {shown}");
}

// ------------------------------------------------------------------ round 4: webhook non-2xx

/// Minimal HTTP server: answers every request with `status` and a short body. It reads the whole
/// request (headers and body) first so the client sees a clean response, not a reset.
fn http_server(status_line: &'static str) -> std::net::SocketAddr {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut s) = conn else { continue };
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            let header_end = loop {
                let n = s.read(&mut chunk).unwrap_or(0);
                if n == 0 {
                    break None;
                }
                buf.extend_from_slice(&chunk[..n]);
                if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break Some(p + 4);
                }
            };
            if let Some(end) = header_end {
                let head = String::from_utf8_lossy(&buf[..end]).to_lowercase();
                let want: usize = head
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:"))
                    .and_then(|v| v.trim().parse().ok())
                    .unwrap_or(0);
                while buf.len() < end + want {
                    let n = s.read(&mut chunk).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
            }
            let body = "nope";
            let _ = write!(
                s,
                "HTTP/1.1 {status_line}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    addr
}

async fn webhook_error_for(status_line: &'static str) -> (String, String) {
    use ghost_alpha::alerts::channel::{AlertChannel, OutboundAlert};
    use ghost_alpha::alerts::webhook::WebhookChannel;
    use ghost_alpha::data::models::Severity;

    let addr = http_server(status_line);
    let url = format!("http://{addr}/services/T000/B000/SECRETPATH");
    let ch = WebhookChannel::new(url.clone(), None, &[], "test-hook".to_string());
    let alert = OutboundAlert {
        ticker: "AAPL".to_string(),
        alert_type: "test".to_string(),
        severity: Severity::Info,
        message: "hello".to_string(),
        composite_score: 1.0,
        narrative: None,
    };
    let e = ch
        .send(&alert)
        .await
        .expect_err("a non-2xx answer is an error");
    (format!("{e} | {e:?}"), url)
}

#[tokio::test]
async fn test_webhook_error_when_server_answers_404_should_not_leak_url_path() {
    let (shown, url) = webhook_error_for("404 Not Found").await;
    assert!(shown.contains("404"), "status code is useful: {shown}");
    assert!(!shown.contains("SECRETPATH"), "path secret leaked: {shown}");
    assert!(!shown.contains("/services/"), "path leaked: {shown}");
    assert!(!shown.contains(&url), "full URL leaked: {shown}");
}

#[tokio::test]
async fn test_webhook_error_when_server_answers_429_should_not_leak_url_path() {
    let (shown, url) = webhook_error_for("429 Too Many Requests").await;
    assert!(shown.contains("429"), "status code is useful: {shown}");
    assert!(!shown.contains("SECRETPATH"), "path secret leaked: {shown}");
    assert!(!shown.contains("/services/"), "path leaked: {shown}");
    assert!(!shown.contains(&url), "full URL leaked: {shown}");
}
