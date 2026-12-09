//! T1 build-shape checks (spec 2.1 and section 3 "Build"). No feature gate: these run in the default
//! `cargo test` and inspect the dependency graph with `cargo tree` (offline, no compilation).
//!
//! - The default build must not link DuckDB: `cargo tree -e normal` has no `libduckdb-sys`.
//! - `--features terminal` must pull it in (proves the feature really enables the optional `duckdb`
//!   dependency, and that the feature exists at all).
//!
//! If `cargo` cannot be spawned (unusual sandboxes) both tests print a note and return.

use std::path::Path;
use std::process::Command;

fn cargo_tree(extra: &[&str]) -> Option<(bool, String, String)> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let out = Command::new(cargo)
        .args([
            "tree",
            "--offline",
            "-e",
            "normal",
            "--prefix",
            "none",
            "--manifest-path",
        ])
        .arg(&manifest)
        .args(extra)
        .output()
        .ok()?;
    Some((
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    ))
}

#[test]
fn test_default_build_when_resolved_should_not_depend_on_duckdb() {
    let Some((ok, stdout, stderr)) = cargo_tree(&[]) else {
        eprintln!("skipping: cannot run cargo");
        return;
    };
    assert!(ok, "cargo tree failed: {stderr}");
    assert!(
        stdout.contains("ghost-alpha"),
        "unexpected cargo tree output: {stdout}"
    );
    assert!(
        !stdout.contains("libduckdb-sys") && !stdout.contains("duckdb v"),
        "the default build must not link DuckDB"
    );
}

#[test]
fn test_terminal_feature_when_enabled_should_pull_in_bundled_duckdb() {
    let Some((ok, stdout, stderr)) = cargo_tree(&["--features", "terminal"]) else {
        eprintln!("skipping: cannot run cargo");
        return;
    };
    assert!(ok, "cargo tree --features terminal failed: {stderr}");
    assert!(
        stdout.contains("libduckdb-sys"),
        "feature `terminal` must enable the duckdb dependency"
    );
}
