//! Black-box tests for JSON-RPC notification handling in the stdio MCP server.
//!
//! JSON-RPC 2.0 section 4.1: a request object without an `id` member is a
//! notification and the server MUST NOT reply to it. An explicit `"id": null`
//! is a request (discouraged but valid) and MUST get a reply.
//!
//! The tests spawn the real `ghost-alpha-mcp` binary, write all input, close
//! stdin and read stdout until EOF (with a timeout to avoid hangs).

use serde_json::Value;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// Run the server with the given input lines; return the parsed stdout lines.
fn run_server(lines: &[&str]) -> Vec<Value> {
    let tmp = tempfile::tempdir().expect("tempdir");
    let db = tmp.path().join("mcp_test.db");

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ghost-alpha-mcp"));
    cmd.arg("--env-only")
        // cwd is a temp dir. dotenvy may still search parent directories for a
        // dotenv file, but that is harmless: explicit env vars take precedence
        // over its values, and no test here uses alert channels.
        .current_dir(tmp.path())
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", tmp.path())
        .env("GHOST_ALPHA_FINNHUB_API_KEY", "dummy-key")
        .env("GHOST_ALPHA_DB_PATH", &db)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().expect("spawn ghost-alpha-mcp");

    let out_rx = drain(child.stdout.take().expect("stdout"));
    let err_rx = drain(child.stderr.take().expect("stderr"));

    let mut stdin = child.stdin.take().expect("stdin");
    let mut input = String::new();
    for l in lines {
        input.push_str(l);
        input.push('\n');
    }
    // The server may exit early (e.g. after `shutdown`), so a broken pipe is
    // tolerated here; the output assertions decide the outcome.
    let write_res = stdin.write_all(input.as_bytes());
    drop(stdin); // EOF

    let out = match out_rx.recv_timeout(Duration::from_secs(20)) {
        Ok(s) => s,
        Err(_) => {
            let _ = child.kill();
            let err = err_rx
                .recv_timeout(Duration::from_secs(2))
                .unwrap_or_default();
            panic!("timed out waiting for ghost-alpha-mcp output / EOF; stderr: {err}");
        }
    };
    let _ = child.wait();
    let err = err_rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap_or_default();
    if let Err(e) = write_res {
        if e.kind() != std::io::ErrorKind::BrokenPipe || out.is_empty() {
            panic!("writing stdin failed: {e}; stdout: {out:?}; stderr: {err}");
        }
    }

    out.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            serde_json::from_str(l)
                .unwrap_or_else(|e| panic!("bad JSON line {l:?}: {e}; stderr: {err}"))
        })
        .collect()
}

/// Read a pipe to EOF on a background thread.
fn drain<R: Read + Send + 'static>(mut r: R) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = String::new();
        let _ = r.read_to_string(&mut buf);
        let _ = tx.send(buf);
    });
    rx
}

const INIT: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#;

#[test]
fn test_initialize_initialized_tools_list_when_notification_sent_should_yield_exactly_two_replies()
{
    let out = run_server(&[
        INIT,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
    ]);
    assert_eq!(
        out.len(),
        2,
        "expected exactly 2 output lines, got: {out:?}"
    );
    assert_eq!(out[0]["id"], 1);
    assert!(
        out[0].get("error").is_none(),
        "initialize errored: {}",
        out[0]
    );
    assert_eq!(out[1]["id"], 2);
    assert!(
        out[1].get("error").is_none(),
        "tools/list errored: {}",
        out[1]
    );
    let tools = out[1]["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 5, "expected 5 tools: {tools:?}");
}

#[test]
fn test_notification_when_id_member_absent_should_produce_no_output() {
    let notifications = [
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        r#"{"jsonrpc":"2.0","method":"initialized"}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":7,"reason":"user"}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/unknown_thing"}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/unknown_thing","params":{"a":1}}"#,
    ];
    for n in notifications {
        let out = run_server(&[n]);
        assert!(
            out.is_empty(),
            "notification {n} must not be answered, got: {out:?}"
        );
    }
}

#[test]
fn test_ping_after_notifications_should_be_next_and_only_line() {
    let out = run_server(&[
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        r#"{"jsonrpc":"2.0","method":"initialized"}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":3}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/unknown_thing"}"#,
        r#"{"jsonrpc":"2.0","id":42,"method":"ping"}"#,
    ]);
    assert_eq!(out.len(), 1, "expected only the ping reply, got: {out:?}");
    assert_eq!(out[0]["id"], 42);
    assert!(out[0].get("error").is_none(), "ping errored: {}", out[0]);
    assert!(out[0].get("result").is_some());
}

#[test]
fn test_unknown_method_when_id_present_should_return_method_not_found_with_that_id() {
    let out = run_server(&[r#"{"jsonrpc":"2.0","id":9,"method":"nope/nothing"}"#]);
    assert_eq!(out.len(), 1, "got: {out:?}");
    assert_eq!(out[0]["id"], 9);
    assert_eq!(out[0]["error"]["code"], -32601);
}

#[test]
fn test_unknown_method_when_string_id_present_should_echo_string_id() {
    let out = run_server(&[r#"{"jsonrpc":"2.0","id":"abc","method":"nope/nothing"}"#]);
    assert_eq!(out.len(), 1, "got: {out:?}");
    assert_eq!(out[0]["id"], "abc");
    assert_eq!(out[0]["error"]["code"], -32601);
}

// Assumption: an explicit `"id": null` is a request (JSON-RPC 2.0: discouraged
// but valid), so it still gets a reply carrying id null. Implementers must
// distinguish an absent `id` member from an explicit null (e.g. via
// `Option<Option<Value>>` / raw-map inspection).
#[test]
fn test_unknown_method_when_explicit_null_id_should_still_reply_with_null_id() {
    let out = run_server(&[r#"{"jsonrpc":"2.0","id":null,"method":"nope/nothing"}"#]);
    assert_eq!(out.len(), 1, "explicit null id is a request: {out:?}");
    assert!(out[0]["id"].is_null());
    assert!(out[0].get("id").is_some(), "reply must carry id member");
    assert_eq!(out[0]["error"]["code"], -32601);
}

#[test]
fn test_ping_when_explicit_null_id_should_reply_with_result() {
    let out = run_server(&[r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#]);
    assert_eq!(out.len(), 1, "got: {out:?}");
    assert!(out[0]["id"].is_null());
    assert!(out[0].get("result").is_some());
}

#[test]
fn test_invalid_json_should_return_parse_error_with_null_id() {
    let out = run_server(&["{this is not json"]);
    assert_eq!(out.len(), 1, "got: {out:?}");
    assert!(out[0]["id"].is_null());
    assert_eq!(out[0]["error"]["code"], -32700);
}

#[test]
fn test_invalid_json_between_notifications_should_only_reply_to_the_invalid_line() {
    let out = run_server(&[
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        "not json at all",
        r#"{"jsonrpc":"2.0","id":5,"method":"ping"}"#,
    ]);
    assert_eq!(out.len(), 2, "got: {out:?}");
    assert_eq!(out[0]["error"]["code"], -32700);
    assert_eq!(out[1]["id"], 5);
}

#[test]
fn test_shutdown_when_id_member_absent_should_not_stop_server() {
    let out = run_server(&[
        r#"{"jsonrpc":"2.0","method":"shutdown"}"#,
        r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
    ]);
    assert_eq!(out.len(), 1, "expected only the ping reply, got: {out:?}");
    assert_eq!(out[0]["id"], 1);
    assert!(out[0].get("result").is_some());
}

#[test]
fn test_shutdown_when_id_present_should_reply_and_exit() {
    let out = run_server(&[
        r#"{"jsonrpc":"2.0","id":7,"method":"shutdown"}"#,
        r#"{"jsonrpc":"2.0","id":8,"method":"ping"}"#,
    ]);
    assert_eq!(
        out.len(),
        1,
        "expected only the shutdown reply, got: {out:?}"
    );
    assert_eq!(out[0]["id"], 7);
    assert!(out[0].get("error").is_none());
}
