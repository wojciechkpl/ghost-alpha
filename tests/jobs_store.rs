//! S1 jobs runner: the `job_runs` table (migration 019) and the `JobStore` functions.
//! API contract is documented in tests/jobs_runner.rs; the table layout is spec section 2.4.

#[path = "jobs_support/mod.rs"]
mod support;

use ghost_alpha::jobs::{JobRun, RunStatus};
use ghost_alpha::storage::db::SqliteRepository;
use support::*;

// ------------------------------------------------------------------ migration

#[test]
fn test_migration_019_when_applied_should_create_job_runs_with_spec_columns() {
    let repo = SqliteRepository::open_in_memory().unwrap();
    let conn = repo.connection().unwrap();
    let mut stmt = conn.prepare("PRAGMA table_info(job_runs)").unwrap();
    // (name, type, notnull)
    let cols: Vec<(String, String, i64)> = stmt
        .query_map([], |r| Ok((r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    let names: Vec<&str> = cols.iter().map(|c| c.0.as_str()).collect();
    assert_eq!(
        names,
        [
            "id",
            "job",
            "started_at",
            "finished_at",
            "status",
            "exit_code",
            "attempts",
            "rows_touched",
            "error",
            "host"
        ]
    );
    let notnull = |n: &str| cols.iter().find(|c| c.0 == n).unwrap().2 == 1;
    assert!(notnull("job"));
    assert!(notnull("status"));
    assert!(notnull("attempts"));
}

#[test]
fn test_migration_019_when_row_inserted_without_attempts_should_default_to_1() {
    let repo = SqliteRepository::open_in_memory().unwrap();
    let conn = repo.connection().unwrap();
    conn.execute(
        "INSERT INTO job_runs (job, started_at, status) VALUES ('x', '2026-12-06T00:00:00Z', 'running')",
        [],
    )
    .unwrap();
    let attempts: i64 = conn
        .query_row("SELECT attempts FROM job_runs", [], |r| r.get(0))
        .unwrap();
    assert_eq!(attempts, 1);
}

#[test]
fn test_migration_019_when_inspected_should_index_job_and_started_at() {
    let repo = SqliteRepository::open_in_memory().unwrap();
    let conn = repo.connection().unwrap();
    let sqls: Vec<String> = conn
        .prepare("SELECT sql FROM sqlite_master WHERE type='index' AND tbl_name='job_runs' AND sql IS NOT NULL")
        .unwrap()
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert!(
        sqls.iter()
            .any(|s| s.contains("job") && s.contains("started_at")),
        "no (job, started_at) index in {sqls:?}"
    );
}

#[test]
fn test_migration_019_when_recorded_should_be_schema_version_19() {
    let repo = SqliteRepository::open_in_memory().unwrap();
    let conn = repo.connection().unwrap();
    let v: i64 = conn
        .query_row("SELECT MAX(version) FROM schema_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(v, 19);
}

// ------------------------------------------------------------------ store

#[test]
fn test_store_when_row_inserted_should_round_trip_every_field() {
    let sb = Sandbox::new();
    let st = sb.store();
    let row = JobRun {
        id: 0,
        job: "demo".into(),
        started_at: ts("2026-12-06T10:00:00Z"),
        finished_at: Some(ts("2026-12-06T10:00:07Z")),
        status: RunStatus::Partial,
        exit_code: Some(3),
        attempts: 2,
        rows_touched: Some(42),
        error: Some("some stderr".into()),
        host: Some("wk-test".into()),
    };

    let id = st.insert_run(&row).unwrap();
    let got = st.last_run("demo").unwrap().unwrap();

    assert_eq!(got.id, id);
    assert_eq!(got.job, "demo");
    assert_eq!(got.started_at, row.started_at);
    assert_eq!(got.finished_at, row.finished_at);
    assert_eq!(got.status, RunStatus::Partial);
    assert_eq!(got.exit_code, Some(3));
    assert_eq!(got.attempts, 2);
    assert_eq!(got.rows_touched, Some(42));
    assert_eq!(got.error.as_deref(), Some("some stderr"));
    assert_eq!(got.host.as_deref(), Some("wk-test"));
}

#[test]
fn test_store_when_running_row_inserted_should_have_null_finished_at() {
    let sb = Sandbox::new();
    let st = sb.store();
    st.insert_run(&run_row("demo", "2026-12-06T10:00:00Z", RunStatus::Running))
        .unwrap();
    let got = st.last_run("demo").unwrap().unwrap();
    assert_eq!(got.status, RunStatus::Running);
    assert!(got.finished_at.is_none());
}

#[test]
fn test_store_runs_when_filtered_should_return_job_rows_ordered_by_start_time() {
    let sb = Sandbox::new();
    let st = sb.store();
    st.insert_run(&run_row("a", "2026-12-06T12:00:00Z", RunStatus::Ok))
        .unwrap();
    st.insert_run(&run_row("b", "2026-12-06T11:00:00Z", RunStatus::Failed))
        .unwrap();
    st.insert_run(&run_row("a", "2026-12-06T09:00:00Z", RunStatus::Failed))
        .unwrap();

    let a = st.runs(Some("a")).unwrap();
    assert_eq!(a.len(), 2);
    assert_eq!(a[0].status, RunStatus::Failed);
    assert_eq!(a[1].status, RunStatus::Ok);
    assert_eq!(st.runs(None).unwrap().len(), 3);
    assert!(st.runs(Some("zzz")).unwrap().is_empty());
}

#[test]
fn test_store_last_run_when_several_rows_should_return_latest_started_at() {
    let sb = Sandbox::new();
    let st = sb.store();
    st.insert_run(&run_row("a", "2026-12-06T12:00:00Z", RunStatus::Ok))
        .unwrap();
    st.insert_run(&run_row("a", "2026-12-06T09:00:00Z", RunStatus::Failed))
        .unwrap();
    assert_eq!(
        st.last_run("a").unwrap().unwrap().started_at,
        ts("2026-12-06T12:00:00Z")
    );
}

#[test]
fn test_store_last_run_when_job_has_no_rows_should_be_none() {
    let sb = Sandbox::new();
    assert!(sb.store().last_run("a").unwrap().is_none());
}

#[test]
fn test_store_open_when_reopened_should_keep_rows() {
    let sb = Sandbox::new();
    sb.store()
        .insert_run(&run_row("a", "2026-12-06T12:00:00Z", RunStatus::Ok))
        .unwrap();
    assert_eq!(sb.store().runs(None).unwrap().len(), 1);
}

// ------------------------------------------------------------------ N1: open_existing
//
// API added: `JobStore::open_existing(&Path) -> Result<JobStore, JobError>`: never creates the
// file or its parent directory; if the DB exists it applies pending migrations (019 included).

#[test]
fn test_store_open_existing_when_path_missing_should_error_and_create_nothing() {
    let sb = Sandbox::new();
    let path = sb.root().join("sub").join("missing.db");
    let err = ghost_alpha::jobs::JobStore::open_existing(&path);
    assert!(err.is_err());
    assert!(!path.exists());
    assert!(
        !sb.root().join("sub").exists(),
        "parent dir must not be created"
    );
}

#[test]
fn test_store_open_existing_when_db_exists_should_work_and_add_missing_019_tables() {
    let sb = Sandbox::new();
    let path = sb.db_path();
    drop(SqliteRepository::open(path.to_str().unwrap()).unwrap());
    {
        let c = rusqlite::Connection::open(&path).unwrap();
        c.execute_batch("DROP TABLE job_runs; DELETE FROM schema_version WHERE version = 19;")
            .unwrap();
    }

    let st = ghost_alpha::jobs::JobStore::open_existing(&path).expect("existing DB opens");

    st.insert_run(&run_row("demo", "2026-12-06T10:00:00Z", RunStatus::Ok))
        .unwrap();
    assert_eq!(st.runs(None).unwrap().len(), 1);
}

#[test]
fn test_store_open_existing_when_db_already_migrated_should_keep_rows() {
    let sb = Sandbox::new();
    sb.store()
        .insert_run(&run_row("demo", "2026-12-06T10:00:00Z", RunStatus::Ok))
        .unwrap();
    let st = ghost_alpha::jobs::JobStore::open_existing(&sb.db_path()).unwrap();
    assert_eq!(st.runs(None).unwrap().len(), 1);
}

// ------------------------------------------------------------------ round 4: never re-create the DB
//
// `open_existing` must not be the only guard: every later connection (insert_run, runs, last_run,
// the backup built-in) must also refuse to create a file that has vanished or moved.

fn leftovers(db: &std::path::Path) -> Vec<String> {
    ["", "-journal", "-wal", "-shm"]
        .iter()
        .map(|suf| format!("{}{suf}", db.display()))
        .filter(|p| std::path::Path::new(p).exists())
        .collect()
}

#[test]
fn test_store_when_db_deleted_or_moved_after_open_existing_should_error_and_not_recreate_it() {
    for how in ["delete", "move"] {
        let sb = Sandbox::new();
        let db = sb.db_path();
        sb.store(); // creates and migrates
        let st = ghost_alpha::jobs::JobStore::open_existing(&db).unwrap();
        match how {
            "delete" => std::fs::remove_file(&db).unwrap(),
            _ => std::fs::rename(&db, sb.root().join("moved.db")).unwrap(),
        }

        assert!(
            st.insert_run(&run_row("demo", "2026-12-06T10:00:00Z", RunStatus::Ok))
                .is_err(),
            "{how}: insert_run must fail"
        );
        assert!(st.runs(None).is_err(), "{how}: runs must fail");
        assert!(st.last_run("demo").is_err(), "{how}: last_run must fail");
        assert_eq!(
            leftovers(&db),
            Vec::<String>::new(),
            "{how}: no DB, journal or wal file may be created"
        );
    }
}

#[test]
fn test_backup_when_db_vanished_after_open_existing_should_error_and_not_recreate_it() {
    let sb = Sandbox::new();
    let db = sb.db_path();
    sb.store();
    let st = ghost_alpha::jobs::JobStore::open_existing(&db).unwrap();
    std::fs::remove_file(&db).unwrap();

    let res = ghost_alpha::jobs::run_backup(
        &st,
        &sb.backup_dir(),
        14,
        "America/Los_Angeles",
        ts("2026-12-06T20:00:00Z"),
    );

    assert!(res.is_err(), "backing up a vanished DB must not report ok");
    assert_eq!(leftovers(&db), Vec::<String>::new());
    let backups: Vec<_> = std::fs::read_dir(sb.backup_dir())
        .map(|d| d.map(|e| e.unwrap().file_name()).collect())
        .unwrap_or_default();
    assert!(
        backups.is_empty(),
        "no backup file from a recreated empty DB: {backups:?}"
    );
}
