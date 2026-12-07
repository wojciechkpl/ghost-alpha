//! S1 jobs runner: the optional `[jobs]` config section.
//!
//! Contract: `AppConfig.jobs: ghost_alpha::jobs::JobsConfig` (Debug, Clone, PartialEq,
//! Deserialize, Default) with `#[serde(default, deny_unknown_fields)]`, validated in
//! `AppConfig::validate` (so `AppConfig::from_file` rejects bad values, like `[quality_value]`).
//! Fields (all pub): timezone: String, pause_file: String, lock_dir: String, log_dir: String,
//! backup_dir: String, backup_keep: usize.
//! Defaults: "America/Los_Angeles", "", "", "logs", "backups", 14.
//! Validation: timezone must be a valid IANA name (chrono-tz); backup_keep >= 1.

use ghost_alpha::config::AppConfig;
use ghost_alpha::jobs::JobsConfig;
use std::path::Path;

fn load(extra: &str) -> Result<AppConfig, ghost_alpha::error::ConfigError> {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("cfg.toml");
    std::fs::write(&p, format!("[finnhub]\napi_key = \"k\"\n\n{extra}\n")).unwrap();
    AppConfig::from_file(p.to_str().unwrap())
}

#[test]
fn test_jobs_config_when_section_absent_should_use_spec_defaults() {
    let cfg = load("").unwrap();
    let j = &cfg.jobs;
    assert_eq!(j.timezone, "America/Los_Angeles");
    assert_eq!(j.pause_file, "");
    assert_eq!(j.lock_dir, "");
    assert_eq!(j.log_dir, "logs");
    assert_eq!(j.backup_dir, "backups");
    assert_eq!(j.backup_keep, 14);
    assert_eq!(*j, JobsConfig::default());
}

#[test]
fn test_jobs_config_when_partial_section_should_override_only_given_keys() {
    let cfg = load("[jobs]\nbackup_keep = 3\nlog_dir = \"/var/log/ga\"\n").unwrap();
    assert_eq!(cfg.jobs.backup_keep, 3);
    assert_eq!(cfg.jobs.log_dir, "/var/log/ga");
    assert_eq!(cfg.jobs.timezone, "America/Los_Angeles");
    assert_eq!(cfg.jobs.backup_dir, "backups");
}

#[test]
fn test_jobs_config_when_all_keys_given_should_parse_them() {
    let cfg = load(
        "[jobs]\ntimezone = \"Europe/Berlin\"\npause_file = \"/p/pause\"\nlock_dir = \"/p/lock\"\nlog_dir = \"l\"\nbackup_dir = \"b\"\nbackup_keep = 7\n",
    )
    .unwrap();
    let j = cfg.jobs;
    assert_eq!(j.timezone, "Europe/Berlin");
    assert_eq!(Path::new(&j.pause_file), Path::new("/p/pause"));
    assert_eq!(Path::new(&j.lock_dir), Path::new("/p/lock"));
    assert_eq!((j.log_dir.as_str(), j.backup_dir.as_str()), ("l", "b"));
    assert_eq!(j.backup_keep, 7);
}

#[test]
fn test_jobs_config_when_unknown_key_should_fail_to_deserialize() {
    let r = toml::from_str::<AppConfig>("[jobs]\nbogus_key = 1\n");
    assert!(r.is_err(), "deny_unknown_fields must reject unknown keys");
}

#[test]
fn test_jobs_config_when_unknown_key_in_file_should_fail_loading() {
    assert!(load("[jobs]\nbogus_key = 1\n").is_err());
}

#[test]
fn test_jobs_config_when_timezone_invalid_should_fail_loading() {
    for bad in ["Mars/Phobos", "", "PST8PDT-ish", "america/los_angeles_x"] {
        let r = load(&format!("[jobs]\ntimezone = \"{bad}\"\n"));
        assert!(r.is_err(), "timezone {bad:?} must be rejected");
    }
}

#[test]
fn test_jobs_config_when_timezone_valid_iana_should_load() {
    for ok in ["UTC", "Europe/Berlin", "America/New_York", "Asia/Tokyo"] {
        load(&format!("[jobs]\ntimezone = \"{ok}\"\n"))
            .unwrap_or_else(|e| panic!("{ok} should be accepted: {e}"));
    }
}

#[test]
fn test_jobs_config_when_backup_keep_zero_should_fail_loading() {
    assert!(load("[jobs]\nbackup_keep = 0\n").is_err());
}

#[test]
fn test_jobs_config_when_backup_keep_negative_should_fail_to_deserialize() {
    assert!(toml::from_str::<AppConfig>("[jobs]\nbackup_keep = -1\n").is_err());
}

#[test]
fn test_config_example_when_read_should_document_jobs_section() {
    let text =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("config.example.toml"))
            .unwrap();
    assert!(
        text.contains("[jobs]"),
        "config.example.toml must document a [jobs] section"
    );
    // the documented example must itself load
    let cfg: AppConfig = toml::from_str(&text).expect("example config parses");
    assert_eq!(cfg.jobs.backup_keep, 14);
}

// ------------------------------------------------------------------ R1: lock_wait_secs

#[test]
fn test_jobs_config_when_lock_wait_absent_should_default_to_2400_seconds() {
    // New field: `pub lock_wait_secs: u64`, default 2400 (m9: longer than momentum-eod's 1800 s timeout).
    assert_eq!(load("").unwrap().jobs.lock_wait_secs, 2400);
    assert_eq!(JobsConfig::default().lock_wait_secs, 2400);
}

#[test]
fn test_jobs_config_when_lock_wait_given_should_parse_including_zero() {
    assert_eq!(
        load("[jobs]\nlock_wait_secs = 30\n")
            .unwrap()
            .jobs
            .lock_wait_secs,
        30
    );
    assert_eq!(
        load("[jobs]\nlock_wait_secs = 0\n")
            .unwrap()
            .jobs
            .lock_wait_secs,
        0,
        "0 disables waiting"
    );
}

#[test]
fn test_jobs_config_when_lock_wait_negative_should_fail_to_deserialize() {
    assert!(toml::from_str::<AppConfig>("[jobs]\nlock_wait_secs = -5\n").is_err());
}

#[test]
fn test_jobs_config_when_lock_wait_over_one_day_should_fail_loading() {
    // Assumption: validation caps the wait at 86400 s (one day); anything larger is a typo.
    assert!(load("[jobs]\nlock_wait_secs = 86400\n").is_ok());
    assert!(load("[jobs]\nlock_wait_secs = 86401\n").is_err());
}
