//! DuckDB-backed market store (feature `terminal`).
//!
//! Safety model of the SQL console (`query_readonly`):
//! 1. the instance is opened with external access OFF, extension autoinstall/autoload OFF, and the
//!    configuration LOCKED, so no statement can re-enable file, network or extension access;
//! 2. the text must parse as exactly one `SELECT` (see `sqlguard`), which also stops multi-statement
//!    smuggling before `duckdb-rs` could execute the leading statements;
//! 3. it runs on its own connection inside `START TRANSACTION READ ONLY`, rolled back afterwards, with a
//!    row cap and a watchdog that interrupts the query when it runs too long.

use super::adjust::{adjust, AdjustIssue, AdjustedBar, Adjustment};
use super::sqlguard;
use super::version::{approx_eq, bar_unchanged, next_known_from, validate_actions, validate_bars};
use super::{
    ActionKind, ActionTag, CorporateAction, IngestStats, MarketError, QueryResult, RawBar,
    Security, SecurityKind, StoreStats,
};
use chrono::NaiveDate;
use duckdb::types::ValueRef;
use duckdb::{params, AccessMode, Config, Connection};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Mutex;
use std::time::Duration;

/// Forward-only schema migrations: `(version, DDL)`. Version N is recorded in `schema_version` once applied.
const MIGRATIONS: &[(i32, &str)] = &[(
    1,
    "
    CREATE TABLE schema_version (version INTEGER NOT NULL);
    CREATE TABLE securities (
        security_id TEXT PRIMARY KEY,
        name        TEXT NOT NULL,
        kind        TEXT NOT NULL CHECK (kind IN ('stock', 'etf', 'index', 'fund')),
        exchange    TEXT,
        currency    TEXT NOT NULL,
        delisted    BOOLEAN NOT NULL,
        source      TEXT NOT NULL
    );
    CREATE TABLE daily_bars (
        security_id TEXT NOT NULL,
        date        DATE NOT NULL,
        known_from  DATE NOT NULL,
        open        DOUBLE NOT NULL,
        high        DOUBLE NOT NULL,
        low         DOUBLE NOT NULL,
        close       DOUBLE NOT NULL,
        volume      UBIGINT NOT NULL,
        source      TEXT NOT NULL,
        PRIMARY KEY (security_id, date, known_from)
    );
    CREATE TABLE corporate_actions (
        security_id TEXT NOT NULL,
        ex_date     DATE NOT NULL,
        kind        TEXT NOT NULL CHECK (kind IN ('split', 'dividend')),
        value       DOUBLE NOT NULL,
        removed     BOOLEAN NOT NULL DEFAULT false,
        known_from  DATE NOT NULL,
        source      TEXT NOT NULL,
        PRIMARY KEY (security_id, ex_date, kind, known_from)
    );
    ",
)];

/// The schema version this build writes and understands.
const SCHEMA_VERSION: i32 = 1;

/// Longest a console query may run before it is interrupted.
pub const QUERY_TIMEOUT: Duration = Duration::from_secs(30);

fn min_date() -> NaiveDate {
    NaiveDate::MIN.max(NaiveDate::from_ymd_opt(1, 1, 1).unwrap_or(NaiveDate::MIN))
}

fn max_date() -> NaiveDate {
    NaiveDate::from_ymd_opt(9999, 12, 31).unwrap_or(NaiveDate::MAX)
}

/// DuckDB's DATE range is narrower than chrono's: keep every date handed to it inside years 1..=9999.
fn clamp_date(d: NaiveDate) -> NaiveDate {
    d.clamp(min_date(), max_date())
}

/// All migrations concatenated: the schema a fresh store has (used by the console's statement validator).
fn full_schema_ddl() -> String {
    MIGRATIONS
        .iter()
        .map(|(_, ddl)| *ddl)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Resource limits of the DuckDB instance, fixed before its configuration is locked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreOptions {
    /// DuckDB `memory_limit`, for example `"2GB"`. A query over it fails instead of killing the process.
    pub memory_limit: String,
    /// DuckDB `max_temp_directory_size` in bytes; 0 forbids spilling to disk.
    pub max_temp_bytes: u64,
}

impl Default for StoreOptions {
    fn default() -> Self {
        Self {
            memory_limit: "2GB".to_string(),
            max_temp_bytes: 0,
        }
    }
}

/// What identifies an open store: the canonical path (the only identity a not-yet-created file has) and,
/// once the file exists, its (device, inode), which also catches hard links and case variants.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum FileKey {
    Path(PathBuf),
    Id(u64, u64),
}

/// Serializes the creation of a store file, so two spellings of one new file cannot both pass the registry
/// before either exists (the loser would otherwise hit DuckDB's lock error instead of `AlreadyOpen`).
static CREATE_LOCK: Mutex<()> = Mutex::new(());

/// Files open in this process. One open per FILE keeps DuckDB's file lock meaningful: two instances of
/// one file in one process would not exclude each other and could lose writes.
static OPEN_FILES: Mutex<BTreeSet<FileKey>> = Mutex::new(BTreeSet::new());

#[cfg(unix)]
fn file_id(path: &Path) -> Option<FileKey> {
    use std::os::unix::fs::MetadataExt;
    // `stat` opens no file descriptor, so it cannot release another handle's lock.
    std::fs::metadata(path)
        .ok()
        .map(|m| FileKey::Id(m.dev(), m.ino()))
}

#[cfg(not(unix))]
fn file_id(_path: &Path) -> Option<FileKey> {
    None
}

/// Holds a file's keys in [`OPEN_FILES`] until dropped.
struct FileGuard {
    keys: Vec<FileKey>,
}

impl FileGuard {
    /// Resolves `path` to the canonical file DuckDB should open (symlinks followed) and claims it.
    fn acquire(path: &Path) -> Result<(Self, PathBuf), MarketError> {
        let canonical = match std::fs::canonicalize(path) {
            Ok(p) => p,
            Err(_) => {
                // Not created yet: canonicalize the folder and keep the file name.
                let file = path.file_name().ok_or_else(|| {
                    MarketError::Validation(format!("{} has no file name", path.display()))
                })?;
                let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
                std::fs::canonicalize(parent.unwrap_or_else(|| Path::new(".")))?.join(file)
            }
        };
        let mut keys = vec![FileKey::Path(canonical.clone())];
        keys.extend(file_id(&canonical));
        let mut open = OPEN_FILES.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(taken) = keys.iter().find(|k| open.contains(*k)) {
            return Err(MarketError::AlreadyOpen(match taken {
                FileKey::Path(p) => p.display().to_string(),
                FileKey::Id(..) => canonical.display().to_string(),
            }));
        }
        open.extend(keys.iter().cloned());
        drop(open);
        Ok((Self { keys }, canonical))
    }

    /// Adds the (device, inode) key once DuckDB has created the file.
    /// Refuses if another handle already holds that file.
    fn register_created(&mut self, canonical: &Path) -> Result<(), MarketError> {
        if let Some(id) = file_id(canonical) {
            if !self.keys.contains(&id) {
                let mut open = OPEN_FILES.lock().unwrap_or_else(|p| p.into_inner());
                if !open.insert(id.clone()) {
                    return Err(MarketError::AlreadyOpen(canonical.display().to_string()));
                }
                self.keys.push(id);
            }
        }
        Ok(())
    }
}

impl Drop for FileGuard {
    fn drop(&mut self) {
        let mut open = OPEN_FILES.lock().unwrap_or_else(|p| p.into_inner());
        for k in &self.keys {
            open.remove(k);
        }
    }
}

/// Rejects paths that are mistakes rather than places: a leading `~` (the CLI expands it before calling,
/// so a library caller passing one would create a folder literally named `~`) and the stem `memory`
/// (DuckDB's own catalog name).
fn check_store_path(path: &Path) -> Result<(), MarketError> {
    let first = path.components().next();
    if let Some(std::path::Component::Normal(c)) = first {
        if c.to_string_lossy().starts_with('~') {
            return Err(MarketError::Validation(format!(
                "{}: a path starting with `~` is not expanded here; pass an absolute path",
                path.display()
            )));
        }
    }
    let stem = path.file_stem().map(|s| s.to_string_lossy().to_lowercase());
    if stem.as_deref() == Some("memory") {
        return Err(MarketError::Validation(format!(
            "{}: `memory` is DuckDB's in-memory catalog name; choose another file name",
            path.display()
        )));
    }
    Ok(())
}

pub struct MarketStore {
    conn: Connection,
    path: PathBuf,
    read_only: bool,
    /// Name of the DuckDB catalog the file is attached as (the file stem), for the console validator.
    catalog: String,
    /// The limits the console's validator runs under, too.
    options: StoreOptions,
    /// Declared last so the connection is closed before the file is released.
    _guard: FileGuard,
}

impl std::fmt::Debug for MarketStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MarketStore")
            .field("path", &self.path)
            .field("read_only", &self.read_only)
            .finish()
    }
}

fn hardened_config(mode: AccessMode, options: &StoreOptions) -> Result<Config, MarketError> {
    Ok(Config::default()
        .access_mode(mode)?
        .enable_autoload_extension(false)?
        .enable_external_access(false)?
        .with("memory_limit", &options.memory_limit)?
        .with(
            "max_temp_directory_size",
            format!("{} bytes", options.max_temp_bytes),
        )?)
}

fn schema_version(conn: &Connection) -> Result<i32, MarketError> {
    let tables: i64 = conn.query_row(
        "SELECT count(*) FROM information_schema.tables WHERE table_name = 'schema_version'",
        [],
        |r| r.get(0),
    )?;
    if tables == 0 {
        return Ok(0);
    }
    Ok(conn.query_row(
        "SELECT coalesce(max(version), 0) FROM schema_version",
        [],
        |r| r.get(0),
    )?)
}

impl MarketStore {
    /// Opens (creating the file and its parent folder if needed) and migrates the store.
    pub fn open(path: &Path) -> Result<Self, MarketError> {
        Self::open_with(path, StoreOptions::default())
    }

    /// Like [`open`](Self::open) with explicit resource limits.
    pub fn open_with(path: &Path, options: StoreOptions) -> Result<Self, MarketError> {
        check_store_path(path)?;
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        // A new file is created under this lock, held from the registry check until its inode is
        // registered; an existing file needs no serialization.
        let _creating =
            (!path.exists()).then(|| CREATE_LOCK.lock().unwrap_or_else(|p| p.into_inner()));
        // Declared before the connection so a failed open closes the connection first, then frees the file.
        let (mut guard, path) = FileGuard::acquire(path)?;
        let path = path.as_path();
        check_store_path(path)?;
        let conn =
            Connection::open_with_flags(path, hardened_config(AccessMode::ReadWrite, &options)?)?;
        guard.register_created(path)?;
        let found = schema_version(&conn)?;
        if found > SCHEMA_VERSION {
            return Err(MarketError::SchemaTooNew {
                found,
                supported: SCHEMA_VERSION,
            });
        }
        for (version, ddl) in MIGRATIONS.iter().filter(|(v, _)| *v > found) {
            let tx = conn.unchecked_transaction()?;
            tx.execute_batch(ddl)?;
            tx.execute(
                "INSERT INTO schema_version (version) VALUES (?)",
                params![*version],
            )?;
            tx.commit()?;
        }
        Self::finish(conn, path, false, guard, options)
    }

    /// Opens an existing store without the ability to write; a missing file is an error and is not created.
    pub fn open_read_only(path: &Path) -> Result<Self, MarketError> {
        check_store_path(path)?;
        let (guard, path) = FileGuard::acquire(path)?;
        let path = path.as_path();
        check_store_path(path)?;
        let conn = Connection::open_with_flags(
            path,
            hardened_config(AccessMode::ReadOnly, &StoreOptions::default())?,
        )?;
        let found = schema_version(&conn)?;
        if found == 0 {
            return Err(MarketError::Database(format!(
                "{} is not a market store (no schema_version)",
                path.display()
            )));
        }
        if found > SCHEMA_VERSION {
            return Err(MarketError::SchemaTooNew {
                found,
                supported: SCHEMA_VERSION,
            });
        }
        Self::finish(conn, path, true, guard, StoreOptions::default())
    }

    fn finish(
        conn: Connection,
        path: &Path,
        read_only: bool,
        guard: FileGuard,
        options: StoreOptions,
    ) -> Result<Self, MarketError> {
        // After this no statement on any connection of this instance can change a setting. On failure
        // the connection is closed before the file is released (parameters would drop in the other order).
        let setup = conn
            .execute_batch("SET lock_configuration = true")
            .and_then(|()| {
                conn.query_row("SELECT current_catalog()", [], |r| r.get::<_, String>(0))
            });
        match setup {
            Ok(catalog) => Ok(Self {
                conn,
                path: path.to_path_buf(),
                read_only,
                catalog,
                options,
                _guard: guard,
            }),
            Err(e) => {
                drop(conn);
                drop(guard);
                Err(e.into())
            }
        }
    }

    fn require_writable(&self) -> Result<(), MarketError> {
        if self.read_only {
            Err(MarketError::ReadOnly)
        } else {
            Ok(())
        }
    }

    fn require_security(&self, id: &str) -> Result<(), MarketError> {
        let n: i64 = self.conn.query_row(
            "SELECT count(*) FROM securities WHERE security_id = ?",
            params![id],
            |r| r.get(0),
        )?;
        if n == 0 {
            return Err(MarketError::UnknownSecurity(id.to_string()));
        }
        Ok(())
    }

    // -----------------------------------------------------------------------------------------------
    // Securities
    // -----------------------------------------------------------------------------------------------

    pub fn upsert_security(&self, s: &Security) -> Result<(), MarketError> {
        self.require_writable()?;
        if s.security_id.trim().is_empty() {
            return Err(MarketError::Validation("security_id is empty".to_string()));
        }
        self.conn.execute(
            "INSERT INTO securities (security_id, name, kind, exchange, currency, delisted, source)
             VALUES (?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT (security_id) DO UPDATE SET
                 name = excluded.name, kind = excluded.kind, exchange = excluded.exchange,
                 currency = excluded.currency, delisted = excluded.delisted, source = excluded.source",
            params![
                s.security_id,
                s.name,
                s.kind.as_str(),
                s.exchange,
                s.currency,
                s.delisted,
                s.source
            ],
        )?;
        Ok(())
    }

    pub fn securities(&self) -> Result<Vec<Security>, MarketError> {
        let mut stmt = self.conn.prepare(
            "SELECT security_id, name, kind, exchange, currency, delisted, source
             FROM securities ORDER BY security_id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, bool>(5)?,
                r.get::<_, String>(6)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (security_id, name, kind, exchange, currency, delisted, source) = row?;
            let kind = SecurityKind::parse(&kind)
                .ok_or_else(|| MarketError::Database(format!("unknown security kind {kind:?}")))?;
            out.push(Security {
                security_id,
                name,
                kind,
                exchange,
                currency,
                delisted,
                source,
            });
        }
        Ok(out)
    }

    // -----------------------------------------------------------------------------------------------
    // Writes (each call is one transaction; validation failures write nothing)
    // -----------------------------------------------------------------------------------------------

    pub fn ingest_bars(
        &self,
        id: &str,
        bars: &[RawBar],
        source: &str,
        ingest_date: NaiveDate,
    ) -> Result<IngestStats, MarketError> {
        self.require_writable()?;
        validate_bars(bars)?;
        self.require_security(id)?;
        let mut stats = IngestStats::default();
        let (Some(lo), Some(hi)) = (
            bars.iter().map(|b| b.date).min(),
            bars.iter().map(|b| b.date).max(),
        ) else {
            return Ok(stats);
        };

        let tx = self.conn.unchecked_transaction()?;
        let latest = self.latest_bar_versions(id, lo, hi)?;
        let mut inserts: Vec<(&RawBar, NaiveDate)> = Vec::new();
        {
            let mut update = self.conn.prepare(
                "UPDATE daily_bars SET open = ?, high = ?, low = ?, close = ?, volume = ?, source = ?
                 WHERE security_id = ? AND date = ? AND known_from = ?",
            )?;
            for b in bars {
                match latest.get(&b.date) {
                    None => {
                        inserts.push((b, b.date));
                        stats.inserted += 1;
                    }
                    Some((_, current)) if bar_unchanged(b, current) => stats.unchanged += 1,
                    Some((known_from, _)) => {
                        let (kf, replace) = next_known_from(b.date, ingest_date, Some(*known_from));
                        if replace {
                            update.execute(params![
                                b.open, b.high, b.low, b.close, b.volume, source, id, b.date, kf
                            ])?;
                        } else {
                            inserts.push((b, kf));
                        }
                        stats.revised += 1;
                    }
                }
            }
        }
        if !inserts.is_empty() {
            let mut app = self.conn.appender("daily_bars")?;
            for (b, kf) in inserts {
                app.append_row(params![
                    id, b.date, kf, b.open, b.high, b.low, b.close, b.volume, source
                ])?;
            }
            app.flush()?;
        }
        tx.commit()?;
        Ok(stats)
    }

    /// Latest stored version of each bar date in `[lo, hi]`, by `known_from`.
    fn latest_bar_versions(
        &self,
        id: &str,
        lo: NaiveDate,
        hi: NaiveDate,
    ) -> Result<HashMap<NaiveDate, (NaiveDate, RawBar)>, MarketError> {
        let mut stmt = self.conn.prepare(
            "SELECT date, known_from, open, high, low, close, volume FROM daily_bars
             WHERE security_id = ? AND date BETWEEN ? AND ?
             QUALIFY row_number() OVER (PARTITION BY date ORDER BY known_from DESC) = 1",
        )?;
        let rows = stmt.query_map(params![id, lo, hi], |r| {
            let date: NaiveDate = r.get(0)?;
            Ok((
                date,
                (
                    r.get::<_, NaiveDate>(1)?,
                    RawBar {
                        date,
                        open: r.get(2)?,
                        high: r.get(3)?,
                        low: r.get(4)?,
                        close: r.get(5)?,
                        volume: r.get(6)?,
                    },
                ),
            ))
        })?;
        Ok(rows.collect::<Result<HashMap<_, _>, _>>()?)
    }

    pub fn ingest_actions(
        &self,
        id: &str,
        actions: &[CorporateAction],
        source: &str,
        ingest_date: NaiveDate,
    ) -> Result<IngestStats, MarketError> {
        self.require_writable()?;
        validate_actions(actions)?;
        self.require_security(id)?;
        let mut stats = IngestStats::default();
        if actions.is_empty() {
            return Ok(stats);
        }

        let tx = self.conn.unchecked_transaction()?;
        let latest = self.latest_action_versions(id)?;
        for a in actions {
            let key = (a.ex_date, a.kind.tag());
            let value = a.kind.value();
            match latest.get(&key) {
                None => {
                    self.insert_action(id, a.ex_date, key.1, value, false, a.ex_date, source)?;
                    stats.inserted += 1;
                }
                Some(cur) if !cur.removed && approx_eq(cur.value, value) => stats.unchanged += 1,
                Some(cur) => {
                    let (kf, replace) =
                        next_known_from(a.ex_date, ingest_date, Some(cur.known_from));
                    if replace {
                        self.replace_action(id, a.ex_date, key.1, value, false, kf, source)?;
                    } else {
                        self.insert_action(id, a.ex_date, key.1, value, false, kf, source)?;
                    }
                    stats.revised += 1;
                }
            }
        }
        tx.commit()?;
        Ok(stats)
    }

    /// Writes a tombstone version for an action. The action must currently exist (not already removed).
    pub fn remove_action(
        &self,
        id: &str,
        ex_date: NaiveDate,
        tag: ActionTag,
        ingest_date: NaiveDate,
    ) -> Result<(), MarketError> {
        self.require_writable()?;
        self.require_security(id)?;
        let tx = self.conn.unchecked_transaction()?;
        let latest = self.latest_action_versions(id)?;
        let Some(cur) = latest.get(&(ex_date, tag)).filter(|c| !c.removed) else {
            return Err(MarketError::Validation(format!(
                "{id}: no {} on {ex_date} to remove",
                tag.as_str()
            )));
        };
        let (kf, replace) = next_known_from(ex_date, ingest_date, Some(cur.known_from));
        if replace {
            self.replace_action(id, ex_date, tag, cur.value, true, kf, &cur.source)?;
        } else {
            self.insert_action(id, ex_date, tag, cur.value, true, kf, &cur.source)?;
        }
        tx.commit()?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn insert_action(
        &self,
        id: &str,
        ex_date: NaiveDate,
        tag: ActionTag,
        value: f64,
        removed: bool,
        known_from: NaiveDate,
        source: &str,
    ) -> Result<(), MarketError> {
        self.conn.execute(
            "INSERT INTO corporate_actions (security_id, ex_date, kind, value, removed, known_from, source)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
            params![id, ex_date, tag.as_str(), value, removed, known_from, source],
        )?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn replace_action(
        &self,
        id: &str,
        ex_date: NaiveDate,
        tag: ActionTag,
        value: f64,
        removed: bool,
        known_from: NaiveDate,
        source: &str,
    ) -> Result<(), MarketError> {
        self.conn.execute(
            "UPDATE corporate_actions SET value = ?, removed = ?, source = ?
             WHERE security_id = ? AND ex_date = ? AND kind = ? AND known_from = ?",
            params![
                value,
                removed,
                source,
                id,
                ex_date,
                tag.as_str(),
                known_from
            ],
        )?;
        Ok(())
    }

    /// Latest version (tombstones included) of every `(ex_date, kind)` of a security.
    fn latest_action_versions(
        &self,
        id: &str,
    ) -> Result<HashMap<(NaiveDate, ActionTag), ActionVersion>, MarketError> {
        let mut stmt = self.conn.prepare(
            "SELECT ex_date, kind, known_from, value, removed, source FROM corporate_actions
             WHERE security_id = ?
             QUALIFY row_number() OVER (PARTITION BY ex_date, kind ORDER BY known_from DESC) = 1",
        )?;
        let rows = stmt.query_map(params![id], |r| {
            Ok((
                r.get::<_, NaiveDate>(0)?,
                r.get::<_, String>(1)?,
                ActionVersion {
                    known_from: r.get(2)?,
                    value: r.get(3)?,
                    removed: r.get(4)?,
                    source: r.get(5)?,
                },
            ))
        })?;
        let mut out = HashMap::new();
        for row in rows {
            let (ex, kind, version) = row?;
            out.insert((ex, parse_tag(&kind)?), version);
        }
        Ok(out)
    }

    // -----------------------------------------------------------------------------------------------
    // Point-in-time reads
    // -----------------------------------------------------------------------------------------------

    /// Bars of `id` in `[from, to]` as known on `as_of`, adjusted per `mode`.
    ///
    /// Adjustment always sees the whole history known on `as_of`, so a bar's value does not depend on the
    /// requested window (a dividend needs the close before its ex-date even when that bar is outside it).
    pub fn bars(
        &self,
        id: &str,
        from: NaiveDate,
        to: NaiveDate,
        as_of: NaiveDate,
        mode: Adjustment,
    ) -> Result<Vec<AdjustedBar>, MarketError> {
        Ok(self.bars_with_issues(id, from, to, as_of, mode)?.0)
    }

    /// Like [`bars`](Self::bars), plus the adjustment issues (skipped dividends, invalid ratios).
    pub fn bars_with_issues(
        &self,
        id: &str,
        from: NaiveDate,
        to: NaiveDate,
        as_of: NaiveDate,
        mode: Adjustment,
    ) -> Result<(Vec<AdjustedBar>, Vec<AdjustIssue>), MarketError> {
        self.require_security(id)?;
        let (from, to, as_of) = (clamp_date(from), clamp_date(to), clamp_date(as_of));
        if mode == Adjustment::Raw {
            let raw = self.load_bars(id, from, to.min(as_of), as_of)?;
            return Ok(adjust(&raw, &[], Adjustment::Raw));
        }
        let history = self.load_bars(id, min_date(), as_of, as_of)?;
        let actions = self.load_actions(id, as_of)?;
        let (mut adjusted, issues) = adjust(&history, &actions, mode);
        adjusted.retain(|b| b.date >= from && b.date <= to);
        Ok((adjusted, issues))
    }

    fn load_bars(
        &self,
        id: &str,
        from: NaiveDate,
        to: NaiveDate,
        as_of: NaiveDate,
    ) -> Result<Vec<RawBar>, MarketError> {
        let mut stmt = self.conn.prepare(
            "SELECT date, open, high, low, close, volume FROM daily_bars
             WHERE security_id = ? AND date BETWEEN ? AND ? AND known_from <= ?
             QUALIFY row_number() OVER (PARTITION BY date ORDER BY known_from DESC) = 1
             ORDER BY date",
        )?;
        let rows = stmt.query_map(params![id, from, to, as_of], |r| {
            Ok(RawBar {
                date: r.get(0)?,
                open: r.get(1)?,
                high: r.get(2)?,
                low: r.get(3)?,
                close: r.get(4)?,
                volume: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Actions of `id` known on `as_of` with `ex_date <= as_of`, tombstones filtered out.
    fn load_actions(
        &self,
        id: &str,
        as_of: NaiveDate,
    ) -> Result<Vec<CorporateAction>, MarketError> {
        let mut stmt = self.conn.prepare(
            "SELECT ex_date, kind, value FROM (
                 SELECT ex_date, kind, value, removed,
                        row_number() OVER (PARTITION BY ex_date, kind ORDER BY known_from DESC) AS rn
                 FROM corporate_actions
                 WHERE security_id = ? AND ex_date <= ? AND known_from <= ?
             ) WHERE rn = 1 AND NOT removed
             ORDER BY ex_date, kind",
        )?;
        let rows = stmt.query_map(params![id, as_of, as_of], |r| {
            Ok((
                r.get::<_, NaiveDate>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, f64>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (ex_date, kind, value) = row?;
            out.push(CorporateAction {
                ex_date,
                kind: ActionKind::from_parts(parse_tag(&kind)?, value),
            });
        }
        Ok(out)
    }

    /// The corporate actions of `id` that are known and in effect on `as_of`, ascending by ex-date.
    pub fn actions(&self, id: &str, as_of: NaiveDate) -> Result<Vec<CorporateAction>, MarketError> {
        self.require_security(id)?;
        self.load_actions(id, clamp_date(as_of))
    }

    /// One adjusted bar per security that has a bar exactly on `date` as known on `as_of` (no forward
    /// fill). Order is by security id.
    pub fn cross_section(
        &self,
        date: NaiveDate,
        as_of: NaiveDate,
        mode: Adjustment,
    ) -> Result<Vec<(String, AdjustedBar)>, MarketError> {
        let (date, as_of) = (clamp_date(date), clamp_date(as_of));
        let mut stmt = self.conn.prepare(
            "SELECT security_id, open, high, low, close, volume FROM daily_bars
             WHERE date = ? AND known_from <= ?
             QUALIFY row_number() OVER (PARTITION BY security_id ORDER BY known_from DESC) = 1
             ORDER BY security_id",
        )?;
        let rows = stmt.query_map(params![date, as_of], |r| {
            Ok((
                r.get::<_, String>(0)?,
                RawBar {
                    date,
                    open: r.get(1)?,
                    high: r.get(2)?,
                    low: r.get(3)?,
                    close: r.get(4)?,
                    volume: r.get(5)?,
                },
            ))
        })?;
        let raw = rows.collect::<Result<Vec<_>, _>>()?;
        drop(stmt);

        match mode {
            Adjustment::Raw => Ok(raw
                .into_iter()
                .filter_map(|(id, b)| adjust(&[b], &[], Adjustment::Raw).0.pop().map(|a| (id, a)))
                .collect()),
            Adjustment::Split => {
                // Only splits after `date` matter, and one query covers every security.
                let mut by_id: HashMap<String, Vec<CorporateAction>> = HashMap::new();
                let mut stmt = self.conn.prepare(
                    "SELECT security_id, ex_date, value FROM (
                         SELECT security_id, ex_date, value, removed,
                                row_number() OVER (
                                    PARTITION BY security_id, ex_date ORDER BY known_from DESC) AS rn
                         FROM corporate_actions
                         WHERE kind = 'split' AND ex_date > ? AND ex_date <= ? AND known_from <= ?
                     ) WHERE rn = 1 AND NOT removed",
                )?;
                let rows = stmt.query_map(params![date, as_of, as_of], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, NaiveDate>(1)?,
                        r.get::<_, f64>(2)?,
                    ))
                })?;
                for row in rows {
                    let (id, ex_date, ratio) = row?;
                    by_id.entry(id).or_default().push(CorporateAction {
                        ex_date,
                        kind: ActionKind::Split { ratio },
                    });
                }
                Ok(raw
                    .into_iter()
                    .filter_map(|(id, b)| {
                        let splits = by_id.get(&id).map(Vec::as_slice).unwrap_or(&[]);
                        adjust(&[b], splits, Adjustment::Split)
                            .0
                            .pop()
                            .map(|a| (id, a))
                    })
                    .collect())
            }
            Adjustment::Total => {
                // Dividends need each security's previous close, so go through the per-security path.
                let mut out = Vec::with_capacity(raw.len());
                for (id, _) in raw {
                    if let Some(b) = self.bars(&id, date, date, as_of, mode)?.pop() {
                        out.push((id, b));
                    }
                }
                Ok(out)
            }
        }
    }

    // -----------------------------------------------------------------------------------------------
    // Stats
    // -----------------------------------------------------------------------------------------------

    pub fn stats(&self) -> Result<StoreStats, MarketError> {
        let count = |sql: &str| -> Result<usize, MarketError> {
            let n: i64 = self.conn.query_row(sql, [], |r| r.get(0))?;
            Ok(usize::try_from(n).unwrap_or(0))
        };
        let (first_date, last_date) =
            self.conn
                .query_row("SELECT min(date), max(date) FROM daily_bars", [], |r| {
                    Ok((
                        r.get::<_, Option<NaiveDate>>(0)?,
                        r.get::<_, Option<NaiveDate>>(1)?,
                    ))
                })?;
        Ok(StoreStats {
            securities: count("SELECT count(*) FROM securities")?,
            bars: count(
                "SELECT count(*) FROM (SELECT DISTINCT security_id, date FROM daily_bars)",
            )?,
            versions: count("SELECT count(*) FROM daily_bars")?,
            first_date,
            last_date,
            file_bytes: std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0),
        })
    }

    // -----------------------------------------------------------------------------------------------
    // SQL console
    // -----------------------------------------------------------------------------------------------

    /// Runs one read-only `SELECT` over the store's tables. Anything else is an error, whatever its form.
    /// At most `max_rows` rows are returned; `truncated` says whether more existed. Queries running longer
    /// than [`QUERY_TIMEOUT`] are interrupted.
    pub fn query_readonly(&self, sql: &str, max_rows: usize) -> Result<QueryResult, MarketError> {
        self.query_readonly_with_timeout(sql, max_rows, QUERY_TIMEOUT)
    }

    pub fn query_readonly_with_timeout(
        &self,
        sql: &str,
        max_rows: usize,
        timeout: Duration,
    ) -> Result<QueryResult, MarketError> {
        // A separate connection: its transaction state never touches the writer's.
        let conn = self.conn.try_clone()?;
        let handle = conn.interrupt_handle();
        let watch = sqlguard::Watch::default();
        let (done_tx, done_rx) = mpsc::channel::<()>();

        let (watch_ref, handle_ref) = (&watch, &handle);
        std::thread::scope(|scope| {
            // The clock starts before validation. Best effort only: DuckDB ignores interrupts while it
            // plans a query (constant folding), so a pathological planning step is not covered.
            scope.spawn(move || {
                if let Err(RecvTimeoutError::Timeout) = done_rx.recv_timeout(timeout) {
                    // Interrupts the validator (if it is still checking) and the store connection.
                    watch_ref.fire();
                    handle_ref.interrupt();
                }
            });
            let result = (|| {
                let wrapped = wrap_with_limit(sql, max_rows);
                sqlguard::check_single_select(
                    &sqlguard::Candidate {
                        raw: sql,
                        wrapped: &wrapped,
                    },
                    &full_schema_ddl(),
                    &self.catalog,
                    &sqlguard::Limits {
                        memory_limit: &self.options.memory_limit,
                        max_temp_bytes: self.options.max_temp_bytes,
                    },
                    &watch,
                )
                .map_err(|e| {
                    if watch.fired() {
                        MarketError::Timeout(timeout.as_secs())
                    } else {
                        e
                    }
                })?;
                if watch.fired() {
                    return Err(MarketError::Timeout(timeout.as_secs()));
                }
                run_select(&conn, &wrapped, max_rows).map_err(|e| {
                    if watch.fired() {
                        MarketError::Timeout(timeout.as_secs())
                    } else {
                        MarketError::Query(sqlguard::user_facing(&e.to_string()))
                    }
                })
            })();
            drop(done_tx);
            result
        })
    }
}

/// The text the console runs: every column cast to text, and the row limit inside the query so a huge
/// result is never built. Only trailing whitespace and `;` are dropped. Comments are left alone: the
/// `\n` before the closing parenthesis ends a trailing `--` comment, and cutting comments by hand would
/// have to agree with DuckDB on where they end (`\r` counts), which is how text could slip past a check.
/// The limit is clamped to `i64::MAX`, which is "no practical cap".
fn wrap_with_limit(sql: &str, max_rows: usize) -> String {
    let body = sql.trim_end_matches(|c: char| c.is_whitespace() || c == ';');
    let limit = max_rows.saturating_add(1).min(i64::MAX as usize);
    format!("SELECT COLUMNS(*)::VARCHAR FROM ({body}\n) LIMIT {limit}")
}

struct ActionVersion {
    known_from: NaiveDate,
    value: f64,
    removed: bool,
    source: String,
}

fn parse_tag(s: &str) -> Result<ActionTag, MarketError> {
    match s {
        "split" => Ok(ActionTag::Split),
        "dividend" => Ok(ActionTag::Dividend),
        other => Err(MarketError::Database(format!(
            "unknown action kind {other:?}"
        ))),
    }
}

/// Runs the (already validated and wrapped) text. At most `max_rows` rows are kept; one more means
/// `truncated`.
fn run_select(
    conn: &Connection,
    wrapped: &str,
    max_rows: usize,
) -> Result<QueryResult, duckdb::Error> {
    conn.execute_batch("START TRANSACTION READ ONLY")?;
    let result = (|| {
        let mut stmt = conn.prepare(wrapped)?;
        let mut rows = stmt.query([])?;
        let mut cells: Vec<Vec<Option<String>>> = Vec::new();
        let mut truncated = false;
        while let Some(row) = rows.next()? {
            if cells.len() >= max_rows {
                truncated = true;
                break;
            }
            let width = row.as_ref().column_count();
            cells.push(
                (0..width)
                    .map(|i| {
                        row.get_ref(i)
                            .map(render)
                            .unwrap_or_else(|e| Some(format!("<{e}>")))
                    })
                    .collect(),
            );
        }
        let columns = rows.as_ref().map(|s| s.column_names()).unwrap_or_default();
        Ok(QueryResult {
            columns,
            rows: cells,
            truncated,
        })
    })();
    // The transaction is read-only; rolling back just releases it.
    let _ = conn.execute_batch("ROLLBACK");
    result
}

/// One result cell. Every column was cast to VARCHAR by the wrapper, so this is text or NULL; anything
/// else (which would be a bug) falls back to its debug form instead of panicking.
fn render(v: ValueRef<'_>) -> Option<String> {
    match v {
        ValueRef::Null => None,
        ValueRef::Text(b) => Some(String::from_utf8_lossy(b).into_owned()),
        other => Some(format!("{other:?}")),
    }
}
