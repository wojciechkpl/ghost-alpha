//! Where the market store lives (pure, so it can be unit tested without touching the environment).

use std::path::{Path, PathBuf};

/// File name of the DuckDB store inside the data folder.
pub const DB_FILE: &str = "market.duckdb";

/// Resolves the data folder: an explicit folder (env var, then config) wins, else the platform default
/// `<data home>/ghost-alpha/market` (macOS `~/Library/Application Support`, elsewhere `$XDG_DATA_HOME` or
/// `~/.local/share`). Returns `None` when no folder can be determined.
pub fn resolve_data_dir(
    env_dir: Option<&str>,
    config_dir: Option<&str>,
    home: Option<&Path>,
    xdg_data_home: Option<&Path>,
    macos: bool,
) -> Option<PathBuf> {
    let non_empty = |s: &&str| !s.trim().is_empty();
    if let Some(dir) = env_dir.filter(non_empty).or(config_dir.filter(non_empty)) {
        return Some(PathBuf::from(dir));
    }
    let base = if macos {
        home?.join("Library").join("Application Support")
    } else {
        match xdg_data_home.filter(|p| !p.as_os_str().is_empty()) {
            Some(x) => x.to_path_buf(),
            None => home?.join(".local").join("share"),
        }
    };
    Some(base.join("ghost-alpha").join("market"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_resolve_data_dir_when_env_is_set_should_win_over_config() {
        let got = resolve_data_dir(Some("/a"), Some("/b"), None, None, true);
        assert_eq!(got, Some(PathBuf::from("/a")));
        let got = resolve_data_dir(Some(" "), Some("/b"), None, None, true);
        assert_eq!(got, Some(PathBuf::from("/b")));
    }

    #[test]
    fn test_resolve_data_dir_when_unset_should_use_platform_default() {
        let home = Path::new("/h");
        assert_eq!(
            resolve_data_dir(None, None, Some(home), None, true),
            Some(PathBuf::from(
                "/h/Library/Application Support/ghost-alpha/market"
            ))
        );
        assert_eq!(
            resolve_data_dir(None, None, Some(home), None, false),
            Some(PathBuf::from("/h/.local/share/ghost-alpha/market"))
        );
        assert_eq!(
            resolve_data_dir(None, None, Some(home), Some(Path::new("/x")), false),
            Some(PathBuf::from("/x/ghost-alpha/market"))
        );
        assert_eq!(resolve_data_dir(None, None, None, None, false), None);
    }
}
