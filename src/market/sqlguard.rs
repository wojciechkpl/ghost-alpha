//! The statement-level guard of the SQL console.
//!
//! `duckdb-rs` executes every statement of a multi-statement string except the last one while preparing,
//! so a string like `SELECT 1; DROP TABLE x` must be rejected BEFORE it reaches the real connection, and
//! keyword matching is not a defence. Instead this module asks DuckDB's own parser: the text is parsed
//! and bound in a throw-away in-memory instance (same schema, same catalog name, no external access) and
//! accepted only when it is exactly one statement whose statement type is `SELECT`.
//!
//! Everything is decided on the text that actually executes (the console's wrapped query), in a throw-away
//! instance, before it reaches the store:
//! 1. the raw text parses as exactly one statement, and so does the wrapped text (a statement that is
//!    not a plain query, such as `PRAGMA` or `DELETE`, cannot sit inside the wrapper's subselect);
//! 2. the parse tree (`json_serialize_sql` of the wrapped text) is walked, and every table function it
//!    names, however deeply nested, must be on [`ALLOWED_TABLE_FUNCTIONS`]. A tree that cannot be
//!    serialized or read is rejected. This catches functions chosen at run time, such as
//!    `query(<computed text>)`, which DuckDB expands while binding and which therefore never show in a plan;
//! 3. one `EXPLAIN (FORMAT JSON)` of the wrapped text must succeed and its plan may name only allowlisted
//!    functions too (a second layer, for what the parse tree does not spell out).
//!
//! Some table functions are `SELECT`s that nevertheless write or reach outside (a checkpoint rewrites the
//! database file); an allowlist survives new ones.
//!
//! Layers: this pre-check is the FIRST layer, a best-effort filter. The hard boundary is the engine: the
//! query then runs in a `START TRANSACTION READ ONLY` on a connection whose configuration is locked with
//! external access off, so even a statement the pre-check misjudged cannot write, read files, or load
//! extensions. The validator runs under the store's memory limit and is interrupted by the same watchdog
//! as the query, but DuckDB ignores interrupts in some planning steps, so the timeout stays best effort.

use super::MarketError;
use duckdb::ffi;
use std::ffi::{c_char, CStr, CString};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

/// The table functions a console query may call (matched case-insensitively against the `Function`
/// entries of the EXPLAIN plan; a table scan of a store table needs none). Checked against DuckDB
/// 2.0.1's `duckdb_functions()` list of table functions. Everything else is refused, notably
/// `checkpoint`, `force_checkpoint` and `truncate_duckdb_logs` (they write), the `*_external_resource`
/// functions (they can run those by name), every `read_*`/`*_scan`/`glob`/`sniff_csv` (files), and the
/// `duckdb_*` functions that expose paths, settings, secrets or other sessions' state.
///
/// - Generators and shapers, pure computation: `range`, `generate_series`, `unnest`, `repeat`,
///   `repeat_row`, `test_all_types`.
/// - `summary`: SUMMARIZE. (`query` and `query_table` are refused: they run text computed at run time.)
/// - Read-only catalog metadata about the store's own objects: `duckdb_columns`, `duckdb_constraints`,
///   `duckdb_functions`, `duckdb_indexes`, `duckdb_keywords`, `duckdb_schemas`, `duckdb_sequences`,
///   `duckdb_tables`, `duckdb_types`, `duckdb_views`, `pragma_collations`, `pragma_database_size`,
///   `pragma_metadata_info`, `pragma_show` (DESCRIBE), `pragma_storage_info`, `pragma_table_info`,
///   `pragma_version`.
pub(super) const ALLOWED_TABLE_FUNCTIONS: &[&str] = &[
    "range",
    "generate_series",
    "unnest",
    "repeat",
    "repeat_row",
    "test_all_types",
    "summary",
    "duckdb_columns",
    "duckdb_constraints",
    "duckdb_functions",
    "duckdb_indexes",
    "duckdb_keywords",
    "duckdb_schemas",
    "duckdb_sequences",
    "duckdb_tables",
    "duckdb_types",
    "duckdb_views",
    "pragma_collations",
    "pragma_database_size",
    "pragma_metadata_info",
    "pragma_show",
    "pragma_storage_info",
    "pragma_table_info",
    "pragma_version",
];

/// Scalar functions that plan or run SQL while the query executes, refused by name wherever they appear
/// in the parse tree (scalar calls always do). `json_serialize_plan` binds arbitrary SQL, and with
/// `optimize := true` constant-folds it outside the memory limit and the timeout. Kept next to
/// [`ALLOWED_TABLE_FUNCTIONS`]; a denylist is enough because, unlike table functions, a scalar call can
/// only appear under its own name.
pub(super) const DENIED_SCALAR_FUNCTIONS: &[&str] = &["json_serialize_plan"];

const NOT_A_SELECT: &str = "only a single SELECT statement is allowed";

/// An error message for the user: DuckDB appends the offending SQL (`LINE 1: ...`), which would show
/// the console's wrapper, so only the part before it is kept.
pub(super) fn user_facing(msg: &str) -> String {
    msg.split("\n\nLINE")
        .next()
        .unwrap_or(msg)
        .trim()
        .to_string()
}

fn rejected(msg: impl Into<String>) -> MarketError {
    MarketError::Rejected(msg.into())
}

/// Copies a possibly-null C string owned by DuckDB.
///
/// # Safety
/// `p` must be null or point to a NUL-terminated string that stays valid for this call.
unsafe fn copy_c_str(p: *const c_char) -> Option<String> {
    if p.is_null() {
        None
    } else {
        // SAFETY: `p` is non-null and NUL-terminated per the caller's contract.
        Some(unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
    }
}

/// The resource limits the validator instance runs under (the store's own).
pub(super) struct Limits<'a> {
    pub memory_limit: &'a str,
    pub max_temp_bytes: u64,
}

/// Lets the timeout watchdog reach the validator's connection, and remembers that it fired.
#[derive(Default)]
pub(super) struct Watch {
    fired: AtomicBool,
    /// The validator's connection pointer while it is live, 0 otherwise. Guarded by the mutex so a
    /// connection is never interrupted after it has been disconnected.
    con: Mutex<usize>,
}

impl Watch {
    pub(super) fn fired(&self) -> bool {
        self.fired.load(Ordering::SeqCst)
    }

    /// Called by the watchdog: marks the timeout and interrupts the validator if it is running.
    pub(super) fn fire(&self) {
        self.fired.store(true, Ordering::SeqCst);
        let con = self.con.lock().unwrap_or_else(|p| p.into_inner());
        if *con != 0 {
            // SAFETY: the pointer was stored by `set` from a live connection and is cleared (under this
            // same lock) before that connection is disconnected, so it is live here.
            unsafe { ffi::duckdb_interrupt(*con as ffi::duckdb_connection) };
        }
    }

    /// Registers the live connection; false if the timeout already fired.
    fn set(&self, con: ffi::duckdb_connection) -> bool {
        let mut slot = self.con.lock().unwrap_or_else(|p| p.into_inner());
        *slot = con as usize;
        !self.fired()
    }

    fn clear(&self) {
        *self.con.lock().unwrap_or_else(|p| p.into_inner()) = 0;
    }
}

/// What to validate: the text as the user wrote it, and the text that will actually run.
pub(super) struct Candidate<'a> {
    pub raw: &'a str,
    pub wrapped: &'a str,
}

/// Accepts the candidate only if DuckDB parses both texts as exactly one statement, the wrapped text
/// plans, and the plan calls only allowlisted table functions. `schema_ddl` is run in the scratch
/// instance (inside a catalog named `catalog`) first, so table references bind exactly as in the store.
pub(super) fn check_single_select(
    candidate: &Candidate<'_>,
    schema_ddl: &str,
    catalog: &str,
    limits: &Limits<'_>,
    watch: &Watch,
) -> Result<(), MarketError> {
    let to_c = |s: &str| CString::new(s).map_err(|_| rejected("the statement contains a NUL byte"));
    let raw = to_c(candidate.raw)?;
    let wrapped = to_c(candidate.wrapped)?;
    let explain = to_c(&format!("EXPLAIN (FORMAT JSON) {}", candidate.wrapped))?;
    let json_sql = to_c(&format!(
        "SELECT json_serialize_sql('{}')",
        candidate.wrapped.replace('\'', "''")
    ))?;
    let setup = to_c(&format!(
        "ATTACH ':memory:' AS {q}; USE {q};\n{schema_ddl}",
        q = quote_ident(catalog)
    ))?;

    let memory = to_c(limits.memory_limit)?;
    let temp = to_c(&format!("{} bytes", limits.max_temp_bytes))?;

    // SAFETY: every handle below is created by DuckDB, used only within this block, and
    // released exactly once (config after open, connection before database) on every path out of it.
    unsafe {
        let mut config: ffi::duckdb_config = ptr::null_mut();
        if ffi::duckdb_create_config(&mut config) != ffi::DuckDBSuccess {
            return Err(rejected("could not create the validation config"));
        }
        let mut config_ok = true;
        for (k, v) in [
            (c"autoinstall_known_extensions", c"false"),
            (c"autoload_known_extensions", c"false"),
            (c"memory_limit", memory.as_c_str()),
            (c"max_temp_directory_size", temp.as_c_str()),
        ] {
            config_ok &=
                ffi::duckdb_set_config(config, k.as_ptr(), v.as_ptr()) == ffi::DuckDBSuccess;
        }
        if !config_ok {
            ffi::duckdb_destroy_config(&mut config);
            return Err(rejected("could not configure the validator"));
        }
        let mut db: ffi::duckdb_database = ptr::null_mut();
        let mut open_err: *mut c_char = ptr::null_mut();
        let st = ffi::duckdb_open_ext(ptr::null(), &mut db, config, &mut open_err);
        ffi::duckdb_destroy_config(&mut config);
        if st != ffi::DuckDBSuccess {
            let msg = copy_c_str(open_err).unwrap_or_default();
            if !open_err.is_null() {
                ffi::duckdb_free(open_err.cast());
            }
            return Err(rejected(format!("could not start the validator: {msg}")));
        }
        let mut con: ffi::duckdb_connection = ptr::null_mut();
        let result = if ffi::duckdb_connect(db, &mut con) != ffi::DuckDBSuccess {
            Err(rejected("could not connect the validator"))
        } else {
            if watch.set(con) {
                inspect(con, &setup, &raw, &wrapped, &explain, &json_sql)
            } else {
                Err(MarketError::Query("interrupted".to_string()))
            }
        };
        watch.clear();
        if !con.is_null() {
            ffi::duckdb_disconnect(&mut con);
        }
        ffi::duckdb_close(&mut db);
        result
    }
}

fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// Runs `sql` and returns every cell of its result as text, one per line.
///
/// # Safety
/// `con` must be a live connection.
unsafe fn run(con: ffi::duckdb_connection, sql: &CStr) -> Result<String, String> {
    // SAFETY: `con` is live per the caller's contract; the result is destroyed before returning and every
    // string copied out of it is freed with `duckdb_free`.
    unsafe {
        let mut res: ffi::duckdb_result = std::mem::zeroed();
        let st = ffi::duckdb_query(con, sql.as_ptr(), &mut res);
        let outcome = if st != ffi::DuckDBSuccess {
            Err(copy_c_str(ffi::duckdb_result_error(&mut res))
                .unwrap_or_else(|| "query failed".into()))
        } else {
            let (cols, rows) = (
                ffi::duckdb_column_count(&mut res),
                ffi::duckdb_row_count(&mut res),
            );
            let mut text = String::new();
            for r in 0..rows {
                for c in 0..cols {
                    let p = ffi::duckdb_value_varchar(&mut res, c, r);
                    if let Some(s) = copy_c_str(p) {
                        text.push_str(&s);
                        text.push('\n');
                    }
                    if !p.is_null() {
                        ffi::duckdb_free(p.cast());
                    }
                }
            }
            Ok(text)
        };
        ffi::duckdb_destroy_result(&mut res);
        outcome
    }
}

/// Every `Function` entry of an EXPLAIN (FORMAT JSON) plan, wherever it sits in the tree.
fn plan_functions(v: &serde_json::Value, out: &mut Vec<String>) {
    match v {
        serde_json::Value::Object(map) => {
            // An in-out table function (`unnest`, `pragma_*` over a column, ...) names itself `Name`.
            if map.get("name").and_then(|n| n.as_str()) == Some("INOUT_FUNCTION") {
                if let Some(n) = map
                    .get("extra_info")
                    .and_then(|e| e.get("Name"))
                    .and_then(|n| n.as_str())
                {
                    out.push(n.to_string());
                }
            }
            for (k, child) in map {
                match (k.as_str(), child) {
                    ("Function", serde_json::Value::String(f)) => out.push(f.clone()),
                    _ => plan_functions(child, out),
                }
            }
        }
        serde_json::Value::Array(items) => items.iter().for_each(|i| plan_functions(i, out)),
        _ => {}
    }
}

/// Every table function a serialized parse tree references, anywhere in it (subqueries, CTEs, joins,
/// set operations, lateral references, PIVOT sources, function arguments).
fn tree_functions(v: &serde_json::Value, out: &mut Vec<String>, denied: &mut Vec<String>) {
    match v {
        serde_json::Value::Object(map) => {
            if map
                .get("class")
                .and_then(|c| c.as_str())
                .is_some_and(|c| c.eq_ignore_ascii_case("FUNCTION"))
            {
                if let Some(name) = map.get("function_name").and_then(|n| n.as_str()) {
                    if DENIED_SCALAR_FUNCTIONS
                        .iter()
                        .any(|d| d.eq_ignore_ascii_case(name))
                    {
                        denied.push(name.to_lowercase());
                    }
                }
            }
            if map.get("type").and_then(|t| t.as_str()) == Some("TABLE_FUNCTION") {
                match map
                    .get("function")
                    .and_then(|f| f.get("function_name"))
                    .and_then(|n| n.as_str())
                {
                    Some(name) => out.push(name.to_string()),
                    // A table function whose name cannot be read is not allowed.
                    None => out.push("<unnamed>".to_string()),
                }
            }
            map.values().for_each(|c| tree_functions(c, out, denied));
        }
        serde_json::Value::Array(items) => {
            items.iter().for_each(|i| tree_functions(i, out, denied))
        }
        _ => {}
    }
}

const TOO_COMPLEX: &str = "query is too complex to check";

fn check_allowed(functions: Vec<String>) -> Result<(), MarketError> {
    for f in functions {
        if !ALLOWED_TABLE_FUNCTIONS
            .iter()
            .any(|a| a.eq_ignore_ascii_case(&f))
        {
            return Err(rejected(format!(
                "table function {} is not allowed",
                f.to_lowercase()
            )));
        }
    }
    Ok(())
}

/// Parses JSON the validator produced; a nesting deeper than serde_json's limit is "too complex".
fn parse_json(text: &str, what: &str) -> Result<serde_json::Value, MarketError> {
    let start = text.find(['[', '{']).unwrap_or(0);
    serde_json::from_str(text[start..].trim()).map_err(|e| {
        if e.to_string().contains("recursion limit") {
            rejected(TOO_COMPLEX)
        } else {
            rejected(format!("could not read the {what}"))
        }
    })
}

/// # Safety
/// `con` must be a live connection.
unsafe fn inspect(
    con: ffi::duckdb_connection,
    setup: &CStr,
    raw: &CStr,
    wrapped: &CStr,
    explain: &CStr,
    json_sql: &CStr,
) -> Result<(), MarketError> {
    // SAFETY (whole body): `con` is live per the caller's contract.
    unsafe {
        run(con, setup).map_err(|e| {
            rejected(format!(
                "internal: could not build the validation schema: {e}"
            ))
        })?;
        // Lock the validator down only after the schema exists; each result is checked. The optimizer is
        // off so the plan lists every function the text calls: with it on, `... WHERE false` drops the
        // scan from the plan, and the allowlist would never see the function.
        for sql in [
            c"PRAGMA disable_optimizer",
            c"SET enable_external_access = false",
            c"SET lock_configuration = true",
        ] {
            run(con, sql).map_err(|e| rejected(format!("could not lock the validator: {e}")))?;
        }

        // The raw text only needs to be one statement (its own syntax errors are the user's to read).
        let (raw_n, raw_err) = statement_count(con, raw);
        match raw_n {
            1 => {}
            0 => {
                return Err(rejected(raw_err.map_or_else(
                    || "empty statement".to_string(),
                    |e| user_facing(&e),
                )))
            }
            _ => return Err(rejected(NOT_A_SELECT)),
        }
        if statement_count(con, wrapped).0 != 1 {
            // The raw text is one statement but the wrapped one is not: either text follows a `;`, or the
            // statement is not a plain query and cannot sit in a subselect.
            return Err(rejected(if is_select(con, raw) {
                "remove the text after `;`"
            } else {
                NOT_A_SELECT
            }));
        }

        // Layer 1a: the parse tree. Cheap (no binding), and sees functions chosen at run time.
        let tree = run(con, json_sql).map_err(|e| rejected(user_facing(&e)))?;
        let tree = parse_json(&tree, "query tree")?;
        if tree.get("error") != Some(&serde_json::Value::Bool(false)) {
            return Err(rejected(
                "the query cannot be checked; rewrite it more simply",
            ));
        }
        let (mut functions, mut denied) = (Vec::new(), Vec::new());
        tree_functions(&tree, &mut functions, &mut denied);
        if let Some(f) = denied.first() {
            return Err(rejected(format!("function {f} is not allowed")));
        }
        check_allowed(functions)?;

        // Layer 1b: the plan.
        let plan = match run(con, explain) {
            Ok(p) => p,
            // A statement that is not a plain query cannot be a subselect: it fails to parse there.
            Err(e) if e.starts_with("Parser Error") => return Err(rejected(NOT_A_SELECT)),
            Err(e) => return Err(rejected(user_facing(&e))),
        };
        let parsed = parse_json(&plan, "query plan")?;
        let mut functions = Vec::new();
        plan_functions(&parsed, &mut functions);
        check_allowed(functions)
    }
}

/// Whether `sql` (one statement) is a plain query: `json_serialize_sql` only serializes `SELECT`s.
///
/// # Safety
/// `con` must be a live connection.
unsafe fn is_select(con: ffi::duckdb_connection, sql: &CStr) -> bool {
    let literal = sql.to_string_lossy().replace('\'', "''");
    let Ok(probe) = CString::new(format!("SELECT json_serialize_sql('{literal}')")) else {
        return false;
    };
    // SAFETY: `con` is live per the caller's contract.
    let Ok(out) = (unsafe { run(con, &probe) }) else {
        return false;
    };
    serde_json::from_str::<serde_json::Value>(&out)
        .ok()
        .is_some_and(|v| v.get("error") == Some(&serde_json::Value::Bool(false)))
}

/// The number of statements in `sql` (0 for a syntax error, with DuckDB's message).
///
/// # Safety
/// `con` must be a live connection.
unsafe fn statement_count(con: ffi::duckdb_connection, sql: &CStr) -> (usize, Option<String>) {
    // SAFETY: `con` is live per the caller's contract; the extracted-statements handle is destroyed
    // before returning.
    unsafe {
        let mut extracted: ffi::duckdb_extracted_statements = ptr::null_mut();
        let n = ffi::duckdb_extract_statements(con, sql.as_ptr(), &mut extracted);
        let err = if n == 0 {
            copy_c_str(ffi::duckdb_extract_statements_error(extracted))
        } else {
            None
        };
        ffi::duckdb_destroy_extracted(&mut extracted);
        (n as usize, err)
    }
}
