//! The optional `[jobs]` config section.

use chrono_tz::Tz;
use serde::Deserialize;

/// `[jobs]` settings. Empty `pause_file` / `lock_dir` mean "use the default".
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct JobsConfig {
    /// IANA time zone the schedules are written in.
    pub timezone: String,
    /// Pause file; empty = `~/.config/ghost-alpha/pause`.
    pub pause_file: String,
    /// Directory of the runner lock file; empty = `$XDG_RUNTIME_DIR/ghost-alpha`, else
    /// `~/.local/state/ghost-alpha`.
    pub lock_dir: String,
    /// Job output logs, relative to the working directory.
    pub log_dir: String,
    /// Backup destination, relative to the working directory.
    pub backup_dir: String,
    /// Number of `ghost_alpha-*.db` backups to keep (at least 1).
    pub backup_keep: usize,
    /// How long a run polls for a busy runner lock before recording `locked` (0 = no wait).
    pub lock_wait_secs: u64,
}

impl Default for JobsConfig {
    fn default() -> Self {
        Self {
            timezone: "America/Los_Angeles".to_string(),
            pause_file: String::new(),
            lock_dir: String::new(),
            log_dir: "logs".to_string(),
            backup_dir: "backups".to_string(),
            backup_keep: 14,
            lock_wait_secs: 2400,
        }
    }
}

impl JobsConfig {
    /// Check the time zone is a known IANA name and `backup_keep >= 1`.
    pub fn validate(&self) -> Result<(), String> {
        if self.timezone.parse::<Tz>().is_err() {
            return Err(format!(
                "timezone '{}' is not a valid IANA time zone name",
                self.timezone
            ));
        }
        if self.backup_keep == 0 {
            return Err("backup_keep must be at least 1".to_string());
        }
        if self.lock_wait_secs > 86_400 {
            return Err("lock_wait_secs must be at most 86400 (one day)".to_string());
        }
        Ok(())
    }
}
