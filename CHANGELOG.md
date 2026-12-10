# Changelog

All notable changes to GhostAlpha are documented in this file.

## [Unreleased] — v2.0

### Terminal T1: local daily market store
- **New:** cargo feature `terminal` (optional bundled `duckdb` 1.x, built without default features) and the binary `ghost-alpha-terminal` (`required-features = ["terminal"]`, about 45 MB; `ghost-alpha` stays about 10 MB): `store init|stats`, `bars <TICKER> [--from --to --as-of --adjust raw|split|total --format table|json|csv]`, `sql "<SELECT>" [--max-rows --format]`. The data folder is `GHOST_ALPHA_MARKET_DIR` (then the settings file is not read), else `[terminal] data_dir` in the `-c` file (default `./config.toml`, which may be absent; an explicit `-c` file must exist, `data_dir` must be a string, `~` is expanded, a relative path is relative to that file), else the platform data folder plus `ghost-alpha/market`. A closed stdout (`| head`) exits 0 for every subcommand. The default build does not link DuckDB
- **New:** `ghost_alpha::market`. Always built and DuckDB-free: `RawBar`, `CorporateAction`, `adjust` (raw, split, total return; sorts its input, adds same-day dividends, reports skipped actions and overflows as `AdjustIssue`), `unadjust_split_basis` (vendor split-adjusted series back to raw) and the versioning rules. With the feature: `MarketStore` (`market.duckdb`: `securities`, `daily_bars`, `corporate_actions`, `schema_version`, forward-only migrations; `open`, `open_with(path, StoreOptions)`, `open_read_only`). Prices are stored unadjusted and adjusted on read. Each bar and action has `known_from`, so reads are point in time (`as_of`); a changed value adds a version, an equal one writes nothing, and a same-day correction replaces the latest version in place. Removing an action writes a tombstone (`remove_action`). Every write call is one transaction and invalid input writes nothing; split ratios must lie in [1e-6, 1e6]
- **New:** one open per file per process (`MarketError::AlreadyOpen`), decided by device and inode (hard links, symlinks and case variants collide); paths starting with `~` and the file stem `memory` are rejected
- **New:** the SQL console (`MarketStore::query_readonly`) runs one `SELECT` wrapped as `SELECT COLUMNS(*)::VARCHAR FROM (...) LIMIT n+1`, so the row cap is part of the query and every cell is text or NULL (`None`; JSON `null` in the CLI, columns keep query order). Text after a `;` is refused (a `;` inside a string literal is data). It is layered. First, a best-effort pre-check in a throw-away DuckDB instance (same schema, the store's memory limit, interrupted by the same watchdog): exactly one statement, and every table function in the parse tree (`json_serialize_sql`, so functions chosen at run time are seen) and in the plan must be on an allowlist (`range`, `generate_series`, `unnest`, `summary`, read-only catalog metadata, ...); `query`, `query_table`, `checkpoint()`, `read_*` and `*_external_resource` are refused, and a query too deep to read is refused as too complex. The hard boundary is the engine: a read-only transaction on an instance with external access, extension autoload and autoinstall off, a 2 GB memory limit with no spill (`StoreOptions`) and a locked configuration. The timeout (30 s) is best effort: DuckDB ignores interrupts in some planning steps. A dynamic `PIVOT` is rejected ("the query cannot be checked"): `PIVOT` needs an explicit `IN (...)` list. The scalar function `json_serialize_plan` is refused by name. The store's tables are also visible as `market.<table>`. The duckdb `json` feature is enabled for the parse-tree check
- **Note:** backfilled history is known from each bar's own date (the vendor's view), so point-in-time purity holds for live ingestion only. A dev-profile override compiles the bundled DuckDB with `opt-level = 2` (only with the feature); CI has a "Terminal (DuckDB)" job. The lockfile also bumps `rustix` and `typenum`

### Concept normalizer (F1a)
- **New:** `ghost-alpha edgar normalize <TICKER> [--as-of DATE] [--annual|--quarterly] [--format table|json] [--facts-file PATH]` and the `ghost_alpha::fundamentals` module (`LineItem`, `ConceptTable`, `normalize`, `coverage`). It maps raw XBRL company facts onto 33 standard line items per fiscal year and quarter, point in time (amendments win, later filings are invisible). Each item takes the first alias in its chain that has a value for that exact period, so a company that switched concepts resolves correctly in every year; every value records its concept, form, filing date and accession number. `--facts-file` reads a saved `companyfacts` JSON offline, with no User-Agent, cache or config
- **New:** the built-in `concepts.toml` (alias chains, units, signs, optional `components` fallbacks) is embedded in the binary; custom tables load from a string and are validated (every item once, unique aliases and components, units USD/shares/USD per share, optional `components` slots and `difference`). Revenue prefers `Revenues`, then the contract-revenue concept; total equity prefers parent `StockholdersEquity`. Long-term debt never reads `LongTermDebt` directly (it includes current maturities): it uses the noncurrent concepts, else `LongTermDebt - LongTermDebtCurrent`; each operand of the difference resolves independently (latest filing wins), so long-term and short-term debt share the same current-maturities fact. Short-term debt is `DebtCurrent`, else two slots summed: short-term borrowings (else commercial paper, else other short-term borrowings) plus current maturities of long-term debt, so a total and its parts are never double counted (provenance lists the concepts used)
- **New:** fiscal years are labelled from the period end date (a year ending in the first 7 days of January belongs to the previous year); quarters are numbered by their position inside their fiscal year, not by the filing's `fp`, and take that year's label (extrapolated forward or backward when the year is not filed). When nothing anchors a quarter (no fiscal year and no year-to-date span) it is labelled by its implied fiscal-year end. Spans of one period whose starts or ends differ by up to 7 days, and quarters landing on the same fiscal year and quarter, form one row; the highest filing precedence across all of them wins, so a recast filed under a shifted start replaces the original. Quarter ends may deviate 35 days from an even quarter (16/12/12/12 and 12/12/12/16 retail calendars). With no filed fiscal year covering a year-to-date span, its start defines a provisional fiscal year. After a fiscal-year-end change a conflicting transition period is not emitted, and two FY rows can share a label (key on `end`); a year whose ends straddle Jan 7/8 may be labelled by the end with more facts. Reported cash-out items (capex, dividends, buybacks, interest) are stored as positive amounts; a derived one keeps the direction of its total input so quarters sum to the year; acquisitions stay as reported
- **New:** what is derived: gross profit and total liabilities only when not reported; quarters from 10-Q year-to-date cash flow (Q2 = 6M - Q1, Q3 = 9M - 6M) when there is no 3-month fact; Q4 as FY - (Q1 + Q2 + Q3), or FY - 9M for year-to-date items, unless a 10-K reports a 3-month Q4 fact (which wins). Never for balance-sheet items, EPS or share counts. Each subtraction needs its inputs inside the minuend's span (starts within 7 days, ends before it), otherwise the item is missing; when 10-Qs and the 10-K report an outflow with opposite signs the inputs are made absolute first. Every subtraction uses raw values from one concept (the highest-priority concept all inputs share); if there is none the item is missing, never a mix. A derived value has no concept, form or accession, and its filing date is the latest among its inputs, so derived values move when a restatement is filed (a Q4 when the year or any quarter is restated; Q2 and Q3 plugs when an earlier quarter or the year-to-date total is restated)
- **New:** missing values are absent, never 0. `non_usd` is set when a USD item has no USD value but a fact for the exact span in another unit (for example EUR), even if share counts resolved

### Jobs runner
- **New:** `ghost-alpha jobs list|run|status|install-systemd|install-launchd` and the `ghost_alpha::jobs` module: a job registry with three jobs (`momentum-eod` weekdays 13:30, `health` daily 14:45, `backup` daily 23:00, all in `[jobs] timezone`). `jobs run` takes a runner-wide lock (`std::fs::File::try_lock`), honours a pause file (`GHOST_ALPHA_PAUSE_FILE`, `[jobs] pause_file`, else `~/.config/ghost-alpha/pause`), applies one timeout to the whole run including retries (a timed-out child and its process group are killed; the built-ins `health` and `backup` run in-process and are not subject to the timeout), retries failures with backoff, and exits 0 ok/paused, 1 failed, 2 blocked, 3 partial, 4 timeout, 5 locked, 64 unknown job. Child output is appended to `<log_dir>/<job>-YYYY-MM-DD.log`
- **New:** migration `019_job_runs.sql` (schema version 19) records every run; `jobs status` reports the last run, counts by status, the pause and lock state, and `running (stale)` for crashed runs
- **New:** `health` flags jobs that missed a scheduled run in the last 26 hours (DST-correct, via `chrono-tz`) or whose latest run failed, timed out or was blocked; `backup` writes `ghost_alpha-YYYY-MM-DD.db` with `VACUUM INTO` and keeps the newest `backup_keep` files
- **New:** `jobs install-systemd` and `jobs install-launchd` render units and plists (`--dry-run` prints them; write mode skips identical files and refuses to overwrite different ones without `--force`). They never run `systemctl`, `loginctl` or `launchctl`; the commands to run next are printed. Nothing is installed or enabled automatically
- **New:** a busy runner lock is polled for up to `[jobs] lock_wait_secs` (default 2400, the wait does not count against the job timeout; paused runs never wait) before the run is recorded `locked`. `SIGINT`, `SIGTERM` and `SIGHUP` kill the child's process group, finish the row `failed` ("interrupted by signal") and exit 130. The default lock directory is `$XDG_RUNTIME_DIR/ghost-alpha`, else `~/.local/state/ghost-alpha`. `jobs` reads only `[jobs]` and `[storage]`, so it works without a Finnhub key
- **Note:** `jobs` needs the config file and an existing database (create it once with `ghost-alpha migrate`); a missing one exits 64 and creates nothing. The config loader reads the `.env` file like every other command. Log output over the cap (16 MiB per stream) keeps its head and tail around an `[... N bytes omitted ...]` marker; the pause file is rechecked after the lock wait. `catch_unwind` around the built-ins is a debug/test-only safety net: the release profile uses `panic = "abort"`, so a panicking built-in leaves a `running` row that `jobs status` marks stale
- **New:** `jobs::redact_secrets` masks `token=`, `apikey=`, `api_key=`, `key=` and `Authorization: Bearer` values in stored errors and in the job logs; Finnhub, Yahoo, Telegram, Discord and webhook (host only) request errors no longer include the request URL. Backup pruning only touches exact `ghost_alpha-YYYY-MM-DD.db` names and the copy is fsynced before the rename; `SqliteRepository::open` sets a 5 s busy timeout. The install commands print the resolved database, log, backup and lock paths and warn when the database file is missing
- **New:** optional `[jobs]` config section (`AppConfig.jobs`, defaults when absent, unknown keys and invalid time zones rejected); new dependencies `chrono-tz` and `libc`

### MCP server: notifications
- **Fixed:** the MCP server (`ghost-alpha mcp` and the `ghost-alpha-mcp` binary) no longer answers or executes JSON-RPC notifications (messages without an `id` member), such as `notifications/initialized`. These used to get a -32601 error with `id: null`, which clients that match replies by order read as the answer to their next request. A message with an explicit `"id": null` is still treated as a request and answered. An id-less `shutdown` no longer stops the server: send it with an id, or close stdin

### Quality-value sleeve: price bands
- **New:** `ghost-alpha qv bands` computes buy-below, a three-step buy ladder, trim-above and sell-above prices from bear/base/bull intrinsic value and a quality tier, and optionally classifies a current price into a zone. Offline; table or JSON output; errors exit non-zero on stderr
- **New:** `[quality_value]` config section (`AppConfig.quality_value`, defaults when absent, validated) and the `ghost_alpha::strategy` module (`SleeveId`, `Sleeve`, `SleeveRegistry`, `StrategyError`) with the `quality_value` sleeve. The momentum screeners and composite score are unchanged
- **Changed:** an invalid value or unknown key in `[quality_value]` now fails config loading for every command that reads `config.toml`

### Concentration hub: spread comparison
- **New:** the unwind panel gains a "Compare spreads" section that puts selling over 1, 2, 3, 4 and 5 years side by side: calendar years taxed, total tax, average tax rate on the gain, tax saved versus a 1-year sale, after-tax proceeds and year-5 p10/p50 portfolio value, next to a hold row labelled "before tax" (its tax shown as deferred). It uses the controls' cadence, growth, mu and vol, every spread shares the same random draws, and the `years` control picks the current row; the other spread labels link to the page with that `years`. "Saved vs 1 year" is signed and applies the 1-year spread's tax rate on the gain to each spread's gain and shows a leading "+" when positive, so a different price path is not counted as tax saved. With a supported `[profile]` state the tax columns appear, the spread with the lowest tax rate on the gain (not dollars; rates within 0.05 points tie toward the shorter spread) is labelled "Lowest tax rate", and a stacked bar chart shows each spread's federal, state and NIIT tax. New pure API in `portfolio::unwind`: `compare_spreads`, `sell_fractions`, `effective_tax_rate`, `SPREAD_MAX_YEARS`, plus `SpreadRow.gain`, `SpreadRow.gain_tax_rate` and `SpreadRow.saved_vs_1y`; no new query parameters

### Concentration hub: what-if controls and tax by year
- **New:** a what-if controls form on `/portfolio/concentration` (years, cadence, growth, mu, vol) re-runs the unwind panel through htmx (debounced; without JavaScript the form reloads the page) and keeps the address bar in sync with `HX-Replace-Url`; `symbol`, `limit`, `candidates` and `buy` are preserved. Only validated, normalised values are reflected in the form and the URL
- **New:** with a supported `[profile]` state, the unwind panel adds a "Tax by calendar year" stacked bar chart (federal, state, NIIT) and table view with the tax as a share of proceeds; `build_schedule` exposes the per-year totals as `UnwindSchedule.years`

### Concentration hub: unwind schedule and projection
- **New:** `/portfolio/concentration` gains a lazily loaded unwind panel (`/partials/unwind`): how selling the concentrated position over 1-10 years (quarterly or annual, `years`, `cadence`) plays out per period: shares, proceeds, tax, net and the stock's weight afterwards. Lots are sold highest-cost first and Tax is computed per calendar year, not per lot: short- and long-term gains net within the year, long-term gains stack on other income plus net short-term gain, NIIT applies to the part above the threshold, and each period is charged the change in the year's total tax. Long versus short term is judged at each sale date. The panel states the bracket year (2024) and filing status; married filing separately, head of household and unrecognised values use the single schedule Without a state in the profile the tax column is left out and the panel points to `ghost-alpha setup --section profile`
- **New:** a seeded Monte Carlo fan chart (2,000 paths, two correlated lognormal assets: the stock with `mu`/`vol`, the rest of the portfolio at 6% and 15%, correlation 0.6) compares holding with following the schedule, with a dashed hold-median line, a table view and p10 downside KPIs. The same inputs always give the same chart. Illustrative assumptions are listed in the panel; not tax or investment advice
- **Changed (CLI results):** `StateTaxRate` gains `long_term_only`, true for Washington: its capital-gains excise tax now applies to long-term gains only, so `sell-plan`, `sell-compare` and the other tax commands no longer charge Washington tax on short-term lots (or use the deduction on them)
- **Changed (CLI results):** `sell-plan`, `sell-compare` and the diversification report now tax each calendar year as a whole (shared `tax::year::year_tax`, the same as the unwind panel) instead of lot by lot: losses net against gains within the year, brackets stack across lots and entries, and NIIT applies only to `min(net gain, excess over the threshold)`. Washington long-term gain is no longer zeroed by short-term losses. Totals change, and the `sell-compare` optimum can move to a longer spread
- **Changed:** `fan_chart_svg` delegates to the new `fan_chart_svg_with_overlay` (optional dashed overlay; year 0 is labelled "Start"); `tax::brackets::parse_filing_status` and `FederalCapGainsBrackets::for_filing` are shared with the CLI

### Concentration hub: ETF overlap
- **New:** `/portfolio/concentration` (Portfolio menu): donut and positions table valued at the latest close (cost basis flagged "at cost" when a ticker has no candles), top-1 limit status in text, effective number of positions, and a lazily loaded ETF overlap panel (`/partials/etf-overlap`)
- **New:** the panel looks through the funds you hold using SEC N-PORT filings and ranks candidate ETFs (`candidates`, default `VTI,VXUS,QQQ,SCHD`) by the concentrated stock's look-through weight after buying `buy` dollars of each. One ETF failing shows a status row, and a failed, timed-out or skipped held fund (the 15 largest are evaluated; each ETF is bounded to 20 s) adds a "partial" badge. Ticker maps load once per request, and EDGAR cache reads and parsing no longer block the async runtime. Positions without a close and without a positive cost are shown as "no price" and excluded; closes more than 7 days older than the newest are marked stale; `buy` is capped at 1e12
- **Changed:** `AppState` carries a shared EDGAR client built by `ghost-alpha serve` with the same User-Agent, cache and base-URL resolution as `ghost-alpha edgar`; without a User-Agent the dashboard still starts and the panel shows the setup hint. `cli::edgar::build_client` is now public

### Guided setup wizard
- **New:** `ghost-alpha setup` reads the existing `config.toml` and `.env`, pre-fills every prompt from them, and edits both in place: comments, ordering and unknown keys survive, and unrelated `.env` lines are kept. Secrets are asked with masked input and only ever go to `.env` (mode 0600)
- **New:** nothing is written before a review that shows each file as new, changed (with a diff in which every `.env` value is masked) or unchanged; changed files are backed up to `*.bak` and written atomically. `--yes` skips only that final confirmation
- **New:** `setup --section <data|edgar|profile|alerts|storage|portfolio>` re-runs one step. Steps now cover the EDGAR User-Agent, a `[profile]` tax profile (state, filing, other income), the FRED key (`GHOST_ALPHA_FRED_API_KEY`, now read by the config loader), and an optional portfolio import that validates your positions and vesting CSVs with the same loaders as `plan`, copies them into a data folder and writes `plan.toml`
- **Changed:** `sell-plan` and `sell-compare` no longer require `--state`: `--state`, `--filing` and `--other-income` fall back to `[profile]` in the config file (a stderr note names what came from it), and `--state` is an explicit error naming `setup --section profile` when neither is set
- **Changed:** `.gitignore` ignores `data/` and `*.bak`; the wizard warns when the chosen data folder is inside a git work tree and not ignored

### Web dashboard: shared shell, accessibility and hardening
- **Changed:** every page renders through one shell (`web::shell`) with a single navigation grouped into Portfolio, Markets, Research, Tools and System; `/concentration-decay` is now reachable from the nav; the menu collapses on small screens
- **New:** `tokens.css` light/dark colour tokens (also driving Pico), with WCAG contrast checked in tests; status badges pair colour with an icon
- **Changed:** accessibility: skip link, landmarks, one `<h1>` per page without skipped heading levels, informative table captions with `scope` on headers, 24px minimum targets, screen-reader announcements only for user-triggered updates
- **Changed:** security and caching: Content-Security-Policy, `nosniff` and `Referrer-Policy` on every response, gzip compression, permissive CORS removed, content-hashed static URLs (`?v=`) served immutable, weak ETags with 304s
- **Fixed:** the home screen's 60-second refresh no longer resets a chosen past date

### Web dashboard: freshness, honesty and chart accessibility
- **New:** a freshness chip in every page header shows the newest screen run, a state word (Fresh, Aging, Stale, No data) and its age in trading days (weekdays; exchange holidays are not modelled)
- **New:** pages driven by built-in sample inputs (`/rotation`, `/sizing`, `/optimize`, and `/concentration-decay` without `shares` and `price`) carry an "Illustrative inputs" banner linking to the import instructions
- **New:** sortable column headers and a filter box on the screening, watchlist and alert tables (`table.js`, keyboard accessible, kept across 60-second refreshes); ticker cells link to `/valuation?ticker=SYM`
- **New:** every chart has a title and description for screen readers, a "Table view" with the plotted numbers, axis titles with units, and labels of at least 11px; decorative in-cell graphics are hidden from assistive technology
- **Changed:** chart and inline colours come from the theme tokens (`var(--ga-*)`), so charts follow light and dark mode; the concentration-decay chart starts at "Start" instead of "Q0"
- **Changed:** `nav.js` loads synchronously to avoid a flash of the open menu on small screens; `status.js` announces user-triggered updates ("Updated 14:03:21") in the page's status region

### SEC EDGAR client
- **New:** `ghost-alpha edgar facts <TICKER>`: point-in-time XBRL company facts. Annual (335-395 day) and quarterly (61-121 day) series; restatements and amendments appear only from their filing date (`--as-of`, inclusive); START and FILING FY/FP columns; stderr hints for unknown concepts or units, stale concepts (with active alternatives) and series emptied by form filtering (e.g. 20-F filers)
- **New:** `ghost-alpha edgar filings <TICKER>`: filings filtered by `--form`, 8-K `--item` and `--since` (follows older paginated submission pages, skipping a failing page with a warning); `--format table|json`
- **New:** `ghost_alpha::data::edgar`: ticker→CIK (normalises `BRK.B` → `BRK-B`), `companyfacts`/`submissions` parsers, `Period`-based `value_as_of`, `filings_report` (filings plus warnings; validated page names, one submissions fetch per call), one deterministic winner order (latest filing, same-day amendment over original, higher accession, later start)
- **New:** SEC fair-access client: 8 req/s limiter, retry with `Retry-After` and jittered backoff, actionable 403 message (never retried), 24h on-disk cache namespaced per host with stale-if-error fallback
- **New:** SEC requires a User-Agent with a contact email: set `GHOST_ALPHA_EDGAR_USER_AGENT` or `[edgar] user_agent` in config.toml. No API key, Finnhub key or other config needed; an unreadable config.toml only produces a warning

### Tax CLI defaults
- **Changed:** `sell-plan`, `sell-compare` and `div-report` no longer assume a state: `--state` is now required. `--filing` defaults to `single` (was `mfj` for `sell-compare` and `div-report`)

### Bring-your-own-data for `ghost-alpha plan`
- **New:** `ghost-alpha init-data <DIR>` writes editable templates (positions, vesting, symbol map, plan.toml)
- **New:** `plan --data-dir` / `GHOST_ALPHA_DATA_DIR` discovers `positions/*.csv`, `vesting.csv`, `symbol_map.toml`, `plan.toml`
- **New:** positions auto-detect — Fidelity export or simple `symbol,quantity,price[,cost_basis][,account]` CSV
- **New:** minimal vesting CSV (`symbol,vesting_date,quantity`)
- **New:** user `symbol_map.toml` merged over a generic built-in map, with optional `default_class` fallback
- **New:** any concentrated ticker (`--symbol`, inferred if omitted); unwind parameters are inputs (`--ltcg-rate`, `--floor-pct`, `--cost-basis`, `--unwind`)
- **Changed:** `--withhold-rate` default 0.37 → 0.22; output columns `amzn_*` → `concentrated_*`
- **Changed:** test fixtures are fully synthetic

### Phase 7: Portfolio Plan Pipeline
- **New:** `ghost-alpha plan` command — end-to-end forward-NAV projection pipeline
- **New:** 11 gaps shipped (~30 SP, 282 new tests across lib + 4 integration suites)
- **New:** `src/projection/monte_carlo.rs` — Lognormal MC with 5000 paths, block-correlation Σ (PSD-enforced)
- **New:** `src/projection/asset_class_library.rs` — TOML-loaded per-asset μ/σ library (19 asset classes)
- **New:** `src/projection/scenario.rs` — ScenarioPath + walk_price (Hold/SellReinvest/OptionBUnwind)
- **New:** `src/projection/portfolio_nav.rs` — project_path for multi-year MC simulation
- **New:** `src/projection/output.rs` — CSV + audit JSON emitters
- **New:** `src/portfolio/symbol_map.rs` — Ticker → AssetClass lookup (23 tickers)
- **New:** `src/portfolio/vesting.rs` — VestingEvent + DistributionSchedule (unified vesting ETL)
- **New:** `src/portfolio/concentration.rs` — compute_k_max single-name floor solver (concentration-aware unwind)
- **New:** `src/portfolio/sequencer.rs` — route_cash (Greedy + ProRata allocation)
- **New:** `src/portfolio/import.rs` extensions — Fidelity Portfolio_Positions ETL (BOM + disclaimer + FCASH** sleeve handling)
- **New:** `src/plans/rule_10b5_1.rs` — SEC Rule 10b5-1(c)(1) plan generator with cooling-off + execution dates + share sizing
- **New:** `src/output/plan_10b5_1_md.rs` — Markdown rendering for Plan10b5_1
- **New:** `src/cli/plan.rs` — run_plan_pipeline orchestrator (composes projection stack)
- **New:** `src/output/mermaid.rs` — quote_label_if_needed for strict Mermaid renderers
- **New:** `config/asset_classes.toml` — canonical per-class μ/σ assumptions (19 classes, hand-curated)
- **New:** `tests/forward_nav_matches_python.rs` — cross-language validation (within 1% year-5 NAV)
- **New:** `tests/mc_returns_match_python.rs` — lognormal MC path validation
- **New:** `tests/monte_carlo_smoke.rs` — MC engine smoke tests
- **New:** `tests/output_csv_round_trip.rs` — CSV round-trip validation
- **New:** `benches/projection_mc.rs` — Criterion bench (11.2 ms / 5000 paths)
- **New:** `tests/fixtures/fidelity/`, `tests/fixtures/python_mc/`, `tests/fixtures/vesting/` — test data fixtures
- Cross-validated against an independent Python reference implementation: within 1% on year-5 NAV for all three treatments
- Output artifacts: `nav_projection.csv` (percentile bands), `nav_mc_paths.csv` (raw paths), `audit.json` (reproducibility receipt)

### Phase 8: Broker Integration
- **New:** `ghost-alpha execute` command with Alpaca API (dry-run, paper, live modes)
- **New:** `src/broker/alpaca.rs` — AlpacaClient with get_account, get_positions, submit_order
- Dry-run mode works without credentials for safe previewing

### Phase 6: Adaptive Engine
- **New:** `src/analysis/microstructure.rs` — Vol/Corr/Liquidity regime classification
- **New:** `src/analysis/multi_horizon.rs` — Swing/Position/Trend scoring with softmax weights
- **New:** `src/analysis/adaptive.rs` — Strategy weight selection (affinity x regime x vol)
- **New:** `src/analysis/param_tuner.rs` — Coordinate descent calibration with guardrails
- **New:** `src/analysis/bayesian_weights.rs` — Beta distribution strategy beliefs with decay
- **New:** `src/analysis/attribution.rs` — Brinson-Fachler performance decomposition
- **New:** `ghost-alpha attribution` command — performance breakdown by selection/timing/sizing/strategy
- **New:** `ghost-alpha calibrate` command — adaptive parameter tuning with --dry-run and --reset

### Phase 5.5: Capital Rotation
- **New:** `src/portfolio/rotation.rs` — SPS (sell pressure), CDS (deployment), US (upgrade) scores
- **New:** `ghost-alpha rotate` command — 8-position sell pressure analysis with CDS
- Anti-churn safeguards: 10-session hold, 2 swaps/week max, 20-session cooldown
- Tier-adjusted thresholds: A+ wider room (SPS 55), B shorter leash (SPS 40)

### Phase 5: Quantitative Rigor
- **Fixed:** Volume score bias — z=0 now scores 0, not 15 (was inflating all composites by ~15%)
- **Fixed:** Screener conditions normalization — all 4 screeners now score to 100% of their criteria
- **Fixed:** Sentiment weight redistribution — dead weight (article_count=0) redirected to tech/volume
- **Fixed:** Sharpe ratio methodology — uses horizon-adjusted annualization for overlapping returns
- **Fixed:** Selling programme pace cap — combined multiplier clamped to [0.25, 4.0]
- **New:** `src/portfolio/sizing.rs` — 4 methods (VolatilityTarget, EqualWeight, HalfKelly, FixedFractional)
- **New:** `src/tax/wash_sale.rs` — 30-day wash sale detection (buy + sell side)
- **New:** `src/analysis/ensemble.rs` — Multi-strategy consensus scoring
- **New:** `ghost-alpha size` command — position sizing recommendations
- Added liquidity-adjusted slippage model (1x-5x by LiquidityClass)
- Added data quality validation (>50% daily move detection, split heuristic)
- Added regime transition hysteresis (3-day confirmation before regime change)
- Transaction costs now deducted from backtest forward returns

### Phase 8: Institutional Techniques (Wave 1)
- **New:** `src/portfolio/vol_target.rs` — Portfolio-level volatility targeting
- **New:** `ghost-alpha vol-target` command — exposure scaling recommendations

### Improvements
- **Fixed:** Stored XSS vulnerability in watchlist notes (now html_escape'd)
- **Fixed:** AlpacaClient headers panic on invalid API key characters (returns Result)
- **Fixed:** MCP server serde_json unwrap in write_response (returns io::Error)
- **Fixed:** param_tuner get/set no longer panic on out-of-bounds index
- **Fixed:** All clippy warnings resolved across lib + test targets
- **New:** `--fixed-weights` global CLI flag to disable adaptive engine
- **New:** Rotation and sizing dashboard tabs in web UI
- **New:** `[adaptive]` and `[broker]` sections in config.example.toml
- **Updated:** ARCHITECTURE.md — complete rewrite with Mermaid diagrams for 102 source files
- **New:** docs/TUTORIAL.md — 13-section tutorial covering all commands
- **New:** CHANGELOG.md — this file
- Added .venv to .gitignore
- Wired size/rotate CLI to read from SQLite when available (demo fallback)

## [1.2] — 2026-03

### Phase 4: Validation & Polish
- Walk-forward backtesting with Monte Carlo confidence intervals
- HTML backtest reports
- MCP server for AI agent integration (JSON-RPC 2.0 over stdio)
- Plugin registry (BYOA providers, screeners, channels)
- Discord webhook alerts
- Performance optimization (LTO, stripped binary ~6MB)

### Phase 3: Sentiment
- ONNX Runtime + FinBERT integration (feature-gated)
- News fetcher with time-decay aggregation
- Sentiment -> composite pipeline

### Phase 2.5: Signal Quality
- Weighted multi-timeframe RS (40/20/20/20)
- Regime-adaptive scoring weights (55/30/15 Bull, 60/20/20 Sideways, 70/10/20 Bear)
- ATR, risk-reward ratio, liquidity classification
- VCP detection, base pattern analysis
- Macro risk indicators (VIX, credit spreads, yield curve via FRED)
- Correlation alerting, conviction decay monitoring

### Phase 2: Alerts & Persistence
- SQLite storage (7 migrations)
- Telegram bot integration
- Alert engine with dedup (7-day cooldown)
- Exit signals (Stage 2 breakdown, RS deterioration, MA death cross)
- Flagged stock watchlist

### Phase 1: Core Engine
- Minervini 8-point trend template
- Volume Z-score anomaly detection
- Relative strength percentile ranking
- ADX trend strength
- Composite scoring (0-100)
- CLI interface (screen, regime, alerts)
- TOML configuration
- Finnhub + Yahoo data providers
- Sample data provider (50 bundled tickers)
