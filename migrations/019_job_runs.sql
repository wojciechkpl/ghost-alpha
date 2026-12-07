-- Jobs runner (S1): one row per `ghost-alpha jobs run` invocation.
CREATE TABLE IF NOT EXISTS job_runs (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    job          TEXT NOT NULL,
    started_at   TEXT NOT NULL,            -- RFC 3339 UTC
    finished_at  TEXT,                     -- NULL while running
    status       TEXT NOT NULL,            -- running|ok|failed|partial|blocked|timeout|paused|locked
    exit_code    INTEGER,
    attempts     INTEGER NOT NULL DEFAULT 1,
    rows_touched INTEGER,
    error        TEXT,                     -- at most 2 KB
    host         TEXT
);
CREATE INDEX IF NOT EXISTS idx_job_runs_job_started ON job_runs (job, started_at);
