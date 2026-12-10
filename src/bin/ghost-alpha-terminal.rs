//! `ghost-alpha-terminal`: the local daily market store (Terminal T1).
//!
//! ```text
//! ghost-alpha-terminal store init | stats
//! ghost-alpha-terminal bars <TICKER> [--from D] [--to D] [--as-of D] [--adjust raw|split|total] [--format table|json|csv]
//! ghost-alpha-terminal sql "<SELECT ...>" [--max-rows N] [--format table|json|csv]
//! ```
//!
//! Data folder: `GHOST_ALPHA_MARKET_DIR`, else `[terminal] data_dir` in `config.toml`, else the platform
//! data folder plus `ghost-alpha/market`. The store is `<folder>/market.duckdb`.

use anyhow::{anyhow, bail, Context, Result};
use chrono::NaiveDate;
use clap::{Parser, Subcommand, ValueEnum};
use ghost_alpha::market::paths::{resolve_data_dir, DB_FILE};
use ghost_alpha::market::{AdjustedBar, Adjustment, MarketStore, QueryResult};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

#[derive(Parser)]
#[command(
    name = "ghost-alpha-terminal",
    about = "GhostAlpha terminal: local daily market store",
    version
)]
struct Cli {
    /// Path to a TOML file whose `[terminal] data_dir` names the data folder (default `./config.toml`,
    /// which may be absent; a path given here must exist). Ignored when GHOST_ALPHA_MARKET_DIR is set
    #[arg(short, long, global = true)]
    config: Option<String>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Create or inspect the store
    Store {
        #[command(subcommand)]
        action: StoreAction,
    },
    /// Print daily bars of a ticker as known on a date
    Bars {
        ticker: String,
        /// First bar date (inclusive), default unbounded
        #[arg(long, value_parser = parse_date)]
        from: Option<NaiveDate>,
        /// Last bar date (inclusive), default unbounded
        #[arg(long, value_parser = parse_date)]
        to: Option<NaiveDate>,
        /// Point-in-time date, default today
        #[arg(long, value_parser = parse_date)]
        as_of: Option<NaiveDate>,
        #[arg(long, value_enum, default_value_t = AdjustArg::Split)]
        adjust: AdjustArg,
        #[arg(long, value_enum, default_value_t = Format::Table)]
        format: Format,
    },
    /// Run one read-only SELECT over the store
    Sql {
        query: String,
        #[arg(long, default_value_t = 1000)]
        max_rows: usize,
        #[arg(long, value_enum, default_value_t = Format::Table)]
        format: Format,
    },
}

#[derive(Subcommand)]
enum StoreAction {
    /// Create the data folder and database (idempotent)
    Init,
    /// Print counts and the date range
    Stats,
}

#[derive(Clone, Copy, ValueEnum)]
enum AdjustArg {
    Raw,
    Split,
    Total,
}

impl From<AdjustArg> for Adjustment {
    fn from(a: AdjustArg) -> Self {
        match a {
            AdjustArg::Raw => Adjustment::Raw,
            AdjustArg::Split => Adjustment::Split,
            AdjustArg::Total => Adjustment::Total,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum Format {
    Table,
    Json,
    Csv,
}

fn parse_date(s: &str) -> Result<NaiveDate, String> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|e| format!("expected YYYY-MM-DD: {e}"))
}

/// `~` and `~/...` mean the home folder.
fn expand_tilde(dir: &str, home: Option<&Path>) -> Result<PathBuf> {
    match dir.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            let home =
                home.ok_or_else(|| anyhow!("data_dir starts with `~` but HOME is not set"))?;
            Ok(home.join(rest.trim_start_matches('/')))
        }
        _ => Ok(PathBuf::from(dir)),
    }
}

/// Reads `[terminal] data_dir` from the settings file. `explicit` is the `-c` path; without it the
/// implicit `./config.toml` is used when present. A relative `data_dir` is resolved against the folder
/// of the file that names it, and a value that is not a string is an error rather than a silent default.
fn config_data_dir(explicit: Option<&str>, home: Option<&Path>) -> Result<Option<PathBuf>> {
    let path = explicit.unwrap_or("config.toml");
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && explicit.is_none() => {
            return Ok(None)
        }
        Err(e) => return Err(e).with_context(|| format!("cannot read config {path}")),
    };
    let value: toml::Value =
        toml::from_str(&text).with_context(|| format!("invalid TOML in {path}"))?;
    let Some(terminal) = value.get("terminal") else {
        return Ok(None);
    };
    let Some(data_dir) = terminal.get("data_dir") else {
        return Ok(None);
    };
    let dir = data_dir
        .as_str()
        .ok_or_else(|| anyhow!("{path}: [terminal] data_dir must be a string, got {data_dir}"))?;
    let dir = expand_tilde(dir, home)?;
    if dir.is_absolute() {
        return Ok(Some(dir));
    }
    let base = Path::new(path).parent().unwrap_or_else(|| Path::new(""));
    Ok(Some(base.join(dir)))
}

fn db_path(config: Option<&str>) -> Result<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let xdg = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from);
    // The environment decides alone: the settings file is not even read.
    let env_dir = std::env::var("GHOST_ALPHA_MARKET_DIR")
        .ok()
        .filter(|d| !d.trim().is_empty());
    let explicit_dir = match env_dir {
        Some(d) => Some(expand_tilde(&d, home.as_deref())?),
        None => config_data_dir(config, home.as_deref())?,
    };
    let dir = match explicit_dir {
        Some(d) => d,
        None => resolve_data_dir(
            None,
            None,
            home.as_deref(),
            xdg.as_deref(),
            cfg!(target_os = "macos"),
        )
        .ok_or_else(|| {
            anyhow!("cannot determine the data folder: set GHOST_ALPHA_MARKET_DIR or [terminal] data_dir")
        })?,
    };
    Ok(dir.join(DB_FILE))
}

fn open_existing(path: &Path) -> Result<MarketStore> {
    if !path.exists() {
        bail!(
            "no market store at {} (run `ghost-alpha-terminal store init`)",
            path.display()
        );
    }
    MarketStore::open_read_only(path).with_context(|| format!("cannot open {}", path.display()))
}

fn main() {
    if let Err(e) = run() {
        // A reader that went away (`| head`) is not a failure.
        if is_broken_pipe(&e) {
            return;
        }
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

fn is_broken_pipe(e: &anyhow::Error) -> bool {
    e.chain().any(|c| {
        c.downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == std::io::ErrorKind::BrokenPipe)
    })
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    let path = db_path(cli.config.as_deref())?;
    match cli.command {
        Command::Store {
            action: StoreAction::Init,
        } => {
            MarketStore::open(&path).with_context(|| format!("cannot open {}", path.display()))?;
            let mut out = BufWriter::new(io::stdout().lock());
            writeln!(out, "market store ready at {}", path.display())?;
            out.flush()?;
        }
        Command::Store {
            action: StoreAction::Stats,
        } => {
            let s = open_existing(&path)?.stats()?;
            let date = |d: Option<NaiveDate>| d.map_or("-".to_string(), |d| d.to_string());
            let mut out = BufWriter::new(io::stdout().lock());
            writeln!(out, "store:       {}", path.display())?;
            writeln!(out, "securities:  {}", s.securities)?;
            writeln!(out, "bars:        {} (distinct security-dates)", s.bars)?;
            writeln!(
                out,
                "versions:    {} (stored bar rows, all versions)",
                s.versions
            )?;
            writeln!(out, "first date:  {}", date(s.first_date))?;
            writeln!(out, "last date:   {}", date(s.last_date))?;
            writeln!(out, "file size:   {} bytes", s.file_bytes)?;
            out.flush()?;
        }
        Command::Bars {
            ticker,
            from,
            to,
            as_of,
            adjust,
            format,
        } => {
            let store = open_existing(&path)?;
            let as_of = as_of.unwrap_or_else(|| chrono::Local::now().date_naive());
            let (bars, issues) = store.bars_with_issues(
                &ticker,
                from.unwrap_or(NaiveDate::MIN),
                to.unwrap_or(NaiveDate::MAX),
                as_of,
                adjust.into(),
            )?;
            for i in &issues {
                eprintln!("warning: {}: {}", i.ex_date, i.reason);
            }
            print_bars(&bars, format)?;
        }
        Command::Sql {
            query,
            max_rows,
            format,
        } => {
            let store = open_existing(&path)?;
            let result = store.query_readonly(&query, max_rows)?;
            print_query(&result, format)?;
            if result.truncated {
                eprintln!("note: output truncated at {max_rows} rows");
            }
        }
    }
    Ok(())
}

fn json_str(s: &str) -> String {
    serde_json::Value::String(s.to_string()).to_string()
}

fn csv_field(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn write_csv(
    out: &mut impl Write,
    header: &[String],
    rows: &[Vec<Option<String>>],
) -> io::Result<()> {
    let line = |cells: Vec<String>| cells.join(",");
    writeln!(
        out,
        "{}",
        line(header.iter().map(|h| csv_field(h)).collect())
    )?;
    for r in rows {
        let cells = r
            .iter()
            .map(|c| c.as_deref().map_or(String::new(), csv_field))
            .collect();
        writeln!(out, "{}", line(cells))?;
    }
    Ok(())
}

fn write_table(
    out: &mut impl Write,
    header: &[String],
    rows: &[Vec<Option<String>>],
) -> io::Result<()> {
    let text = |c: &Option<String>| c.clone().unwrap_or_else(|| "NULL".to_string());
    let mut widths: Vec<usize> = header.iter().map(|h| h.chars().count()).collect();
    for r in rows {
        for (i, c) in r.iter().enumerate() {
            if let Some(w) = widths.get_mut(i) {
                *w = (*w).max(text(c).chars().count());
            }
        }
    }
    let line = |cells: &[String]| {
        cells
            .iter()
            .zip(&widths)
            .map(|(c, w)| format!("{c:<w$}", w = *w))
            .collect::<Vec<_>>()
            .join("  ")
            .trim_end()
            .to_string()
    };
    writeln!(out, "{}", line(header))?;
    writeln!(
        out,
        "{}",
        widths
            .iter()
            .map(|w| "-".repeat(*w))
            .collect::<Vec<_>>()
            .join("  ")
    )?;
    for r in rows {
        writeln!(out, "{}", line(&r.iter().map(text).collect::<Vec<_>>()))?;
    }
    Ok(())
}

/// JSON array of objects, written by hand so keys keep the column order and NULL is `null`.
fn write_json(
    out: &mut impl Write,
    header: &[String],
    rows: &[Vec<Option<String>>],
) -> io::Result<()> {
    out.write_all(b"[")?;
    for (n, row) in rows.iter().enumerate() {
        if n > 0 {
            out.write_all(b",")?;
        }
        out.write_all(b"{")?;
        let mut seen: Vec<String> = Vec::with_capacity(row.len());
        for (i, cell) in row.iter().enumerate() {
            // Duplicate column names would collide in one object; keep them apart.
            let base = header
                .get(i)
                .map_or_else(|| format!("col{i}"), Clone::clone);
            let mut key = base.clone();
            let mut k = 1;
            while seen.contains(&key) {
                k += 1;
                key = format!("{base}_{k}");
            }
            if i > 0 {
                out.write_all(b",")?;
            }
            let value = cell.as_deref().map_or_else(|| "null".to_string(), json_str);
            write!(out, "{}:{}", json_str(&key), value)?;
            seen.push(key);
        }
        out.write_all(b"}")?;
    }
    out.write_all(b"]\n")
}

fn write_rows(
    out: &mut impl Write,
    header: &[String],
    rows: &[Vec<Option<String>>],
    format: Format,
) -> io::Result<()> {
    match format {
        Format::Json => write_json(out, header, rows),
        Format::Csv => write_csv(out, header, rows),
        Format::Table => write_table(out, header, rows),
    }
}

fn print_bars(bars: &[AdjustedBar], format: Format) -> Result<()> {
    let header = ["date", "open", "high", "low", "close", "volume"].map(String::from);
    let rows: Vec<Vec<Option<String>>> = bars
        .iter()
        .map(|b| {
            [
                b.date.to_string(),
                b.open.to_string(),
                b.high.to_string(),
                b.low.to_string(),
                b.close.to_string(),
                b.volume.to_string(),
            ]
            .map(Some)
            .to_vec()
        })
        .collect();
    let mut out = BufWriter::new(io::stdout().lock());
    if let Format::Json = format {
        // Numbers, not strings.
        out.write_all(b"[")?;
        for (n, b) in bars.iter().enumerate() {
            if n > 0 {
                out.write_all(b",")?;
            }
            write!(
                out,
                "{{\"date\":{},\"open\":{},\"high\":{},\"low\":{},\"close\":{},\"volume\":{}}}",
                json_str(&b.date.to_string()),
                b.open,
                b.high,
                b.low,
                b.close,
                b.volume
            )?;
        }
        out.write_all(b"]\n")?;
    } else {
        write_rows(&mut out, &header, &rows, format)?;
    }
    out.flush()?;
    Ok(())
}

fn print_query(r: &QueryResult, format: Format) -> Result<()> {
    let mut out = BufWriter::new(io::stdout().lock());
    write_rows(&mut out, &r.columns, &r.rows, format)?;
    out.flush()?;
    Ok(())
}
