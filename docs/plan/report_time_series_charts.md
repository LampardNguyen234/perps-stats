# Time-Series Charts for `report` Command

## 1. Summary

- **Feature name:** `report --time-series`
- **Objective & motivation:** `cargo run -- report` currently only emits whole-range aggregates (one row per symbol×exchange over the entire `--from`/`--to` window — mean/median/stddev/percentiles). There is no visibility into how volume, OI, spread, liquidity depth, or slippage trended *within* that window. This adds an opt-in `--time-series` flag that buckets the same underlying data over time and renders PNG line charts (one per symbol+metric, all exchanges overlaid as separate lines), embedded in the markdown report.
- **Complexity:** L
- **Affected crates/paths:** `src/commands/report.rs` (bulk of the diff), new `src/commands/report_charts.rs`, `src/commands/mod.rs` (module registration). No changes to `crates/*` — this is CLI/reporting-layer only, reads from existing tables (`tickers`, `liquidity_depth`, `orderbooks`, `slippage`) with no schema changes.
- **Potential breaking changes:** None. Feature is additive and opt-in (`--time-series` defaults off). Existing aggregate-only output must be byte-for-byte unchanged when the flag is not passed — enforced by using entirely new structs/functions rather than modifying the existing 4 fetch paths.

## 2. Requirements

### Functional
- New flags on `ReportArgs` (report.rs:44): `--time-series` (bool, opt-in) and `--bucket` (string, default `auto`; explicit values `1m/5m/15m/1h/4h/1d/1w`).
- When `--time-series` is set, bucket each of the 4 existing sections (Summary, Liquidity, Spread, Slippage) over time using the same symbol/exchange/range scoping already resolved by the command (no new scoping flags — reuses whatever `--symbols`/`--exchanges`/`--range` the user passed).
- Auto-bucket sizing: target ~150 data points regardless of `--range`, snapped to the nearest supported interval — not hardcoded date-range breakpoints.
- Render one PNG line chart per symbol × metric (12 metrics: volume, OI, spread mean, 5× liquidity bid-median levels, 5× slippage buy-mean amounts), with each exchange as a separate overlaid line on that chart — not one file per exchange (avoids thousands of files for a full 32-symbol/10-exchange run).
- Legend is a summary table below the chart (color swatch + Min/Mean/Median/95th %/Max/StdDev per exchange), not an inline legend box — see samples in Section 3.
- Markdown output (`--format table`, the default): embed charts via relative image links (`![...](charts/<symbol>_<metric>.png)`) in a new `## Time Series` section per symbol.
- JSON/CSV output: emit the raw bucketed rows (bucket_ts, symbol, exchange, metric, value) instead of image references — those formats are data, not documents, and can't embed images.
- Inputs → outputs: same DB connection/time-range/symbol/exchange inputs as today; additional output is a `charts/` subdirectory of PNGs next to the report file, plus expanded markdown/json/csv content.
- Integration points: reuses existing `chunk_symbols`/`merge_chunks` fan-out, `parse_range` duration parsing, and the `plotters` crate (already a dependency, already used in `stats.rs`).

### Non-Functional
- **Error handling:** a failed chart render for one symbol/metric must not fail the whole report — log via `tracing::warn!` and skip that chart, matching the existing best-effort pattern used for the Binance volatility overview (report.rs:428-436).
- **Performance:** query count for the new time-series fetches must stay bounded — 4 additional queries per symbol-chunk (one per section), not per-bucket. Chart generation is CPU-bound (plotters) and must run via `tokio::task::spawn_blocking` with a concurrency bound so a ~384-chart run (32 symbols × 12 metrics) doesn't spawn hundreds of OS threads at once.
- **Monitoring:** `tracing::info!` per-section timing for the new time-series fetches (mirroring `merge_chunks`'s existing per-section logs) and for total chart-generation time; `tracing::warn!` if the resolved bucket count exceeds ~2000 (row-volume/chart-density guard when a user passes an aggressive explicit `--bucket`).

## 3. Technical Design

This feature touches only the `binary/src` layer — no changes needed in `core`, `exchanges`, `database`, or `aggregator`.

### binary/src (`src/commands/report.rs`, `src/commands/report_charts.rs`)

**New CLI flags** (`ReportArgs`, report.rs:44):
```rust
/// Generate time-series data + PNG charts (bucketed over --range) in addition
/// to the whole-range aggregates. Off by default (no query/perf change).
#[arg(long)]
pub time_series: bool,

/// Bucket width for --time-series: "auto" (~150 points, sized to --range) or
/// an explicit shorthand: 1m, 5m, 15m, 1h, 4h, 1d, 1w.
#[arg(long, default_value = "auto")]
pub bucket: String,
```

**Bucket resolution** — new `fn resolve_bucket(range: Duration, requested: &str) -> Result<Duration>`:
- `"auto"` → `range.num_seconds() / 150`, snapped to the nearest of `[60, 300, 900, 3600, 14400, 86400, 604800]` (1m/5m/15m/1h/4h/1d/1w).
- Explicit value → reuse the existing `parse_range()` (report.rs:518), which already parses this exact shorthand grammar.
- `tracing::warn!` (not a hard error) if `range / bucket` exceeds ~2000 buckets.

**SQL bucket expression** — works uniformly for any bucket width, unlike `date_trunc` (fixed units only):
```sql
to_timestamp(floor(extract(epoch from <ts_col>) / $N) * $N)  -- $N = bucket width in seconds
```
Aliased `bucket_ts` in every new query; first column in `GROUP BY`/`ORDER BY`.

**New row structs** (mirror the 4 existing ones, add `bucket_ts`):
- `SummaryTsRow` (bucket_ts, symbol, exchange, median_volume, mean_volume, median_oi, mean_oi)
- `LiquidityTsRow` (bucket_ts, symbol, exchange, level label, bid_median, ask_median) — one row per (bucket, symbol, exchange, level); trimmed vs. the aggregate `LiquidityAllLevelsRow` since charts only need the median line (mean/max/stddev stay in the whole-range aggregate table, not duplicated per-bucket).
- `SpreadTsRow` (bucket_ts, symbol, exchange, mean_bps)
- `SlippageTsRow` (bucket_ts, symbol, exchange, trade_amount, buy_mean, sell_mean)

**New fetch functions**, same file, one per section: `fetch_summary_timeseries`, `fetch_liquidity_all_levels_timeseries`, `fetch_spread_timeseries`, `fetch_slippage_all_amounts_timeseries`. Each is a direct copy of its non-timeseries counterpart (report.rs:680/729/790/840) with the bucket expression added to SELECT/GROUP BY/ORDER BY and a `bucket_secs: i64` parameter. Driven through the existing generic `merge_chunks()` (report.rs:639) exactly like the current 4 calls in `execute()` — same chunking, same concurrency bound, same per-section logging for free.

**New module `src/commands/report_charts.rs`:**
- `fn plot_metric_chart(output_path: &Path, title: &str, y_label: &str, series: &[(String, Vec<(DateTime<Utc>, f64)>)]) -> Result<()>` — multi-line PNG plotter (BitMapBackend, canvas height grows with series count — see legend table below), one `LineSeries` per exchange, ported from the existing pattern in `stats.rs::plot_value_timeseries` (stats.rs:1435).
- **Legend as a summary table, not an inline box** (per user request, mirroring Grafana's legend-table panels): no legend drawn inside the plot area. Instead, the canvas is split into two `plotters` drawing areas via `split_vertically(chart_px_height)` — top area is the line chart (no legend), bottom area is a table with one row per exchange: a color swatch (small colored `Rectangle`) + name, then **Min / Mean / Median / 95th % / Max / StdDev** columns, computed by `plot_metric_chart` itself from the same `Vec<(DateTime<Utc>, f64)>` already passed in for that series (no extra query — these are stats over the plotted bucket points, not the raw ticks, so they read as "stats of the bucketed line" not the whole-range aggregate table above it; call this out in the `## Time Series` markdown intro so it isn't mistaken for the same numbers).
  - Canvas height: fixed chart height (800px) + `28px × (num_series + 1 header row)` for the table region, width fixed at 1200px.
  - Row rendering: swatch drawn via `Rectangle` filled with `get_color_for_label(exchange)` (same color as that exchange's line — visual tie-back replaces the old inline legend), then 7 `Text` elements (name + 6 stat columns) at fixed x-offsets, right-aligned for the numeric columns.
  - Percentile (95th) computed the same way the existing aggregate queries already do it elsewhere in this file (linear-interpolation percentile over the sorted bucket values) — no new percentile logic, just applied client-side to the already-fetched series instead of in SQL.
- `fn get_color_for_label(label: &str) -> RGBColor` — local copy of `stats.rs::get_color_for_label` (stats.rs:1199); its hash-based fallback already covers exchange names outside its hardcoded list (e.g. "risex", "01", "tradexyz"). Not worth exporting from `stats.rs` for a single caller — this is a ~15-line pure function, duplication here is cheap and keeps the two commands decoupled.
- Chart output path: `<output_dir>/charts/<symbol>_<metric>.png`; directory created via `fs::create_dir_all` before generation.

**Sample chart mockups** (synthetic data, illustrating target layout only — real charts come from `plotters`, not matplotlib; these preview the axis/title conventions plus the bottom legend-table layout the user asked for):

![BTC Volume sample](samples/BTC_volume.png)

![BTC Liquidity Depth @ 5bps sample](samples/BTC_liquidity_5bps.png)

**Wiring in `execute()` (report.rs:303),** after the existing 4 aggregate fetches:
```rust
let time_series = if args.time_series {
    let bucket = resolve_bucket(to - from, &args.bucket)?;
    // 4x merge_chunks calls mirroring the aggregate ones (using bucket.num_seconds()),
    // grouped into per-(symbol, metric) series maps, plotted via spawn_blocking
    // with a bounded fan-out, collecting (symbol, metric_label, relative_path)
    // plus the raw rows for CSV/JSON.
    Some(TimeSeriesData { charts: ..., raw_rows: ... })
} else {
    None
};
```
`ReportData` (report.rs:499) gains `time_series: Option<TimeSeriesData>`.

**Rendering:**
- `render_table` (report.rs:1199): per active symbol, if `time_series.is_some()`, append `## Time Series` with one `### <Metric>` subsection per metric embedding `![<Symbol> <Metric>](charts/<symbol>_<metric>.png)`.
- `render_json`/`render_csv` (report.rs:1560/1657): if `time_series.is_some()`, add the raw bucketed rows instead of image links.
- All existing sections/functions untouched — verified by not modifying any existing struct or fetch function.

## 4. Database (If Needed)

No schema changes. Reads existing tables (`tickers`, `liquidity_depth`, `orderbooks`, `slippage`) with the same WHERE/JOIN shape as the existing 4 aggregate queries, just adding a `GROUP BY` bucket expression. No migrations, no new indexes required — queries still filter on `ts`/`symbol`/`exchange_id`, which are already the indexed/partitioned dimensions used by the existing aggregate queries.

**Performance concern:** row volume for the new queries scales with bucket count (≈150 rows/symbol/exchange for auto-bucketing, more if a user passes an aggressive explicit `--bucket`). Query *count* stays fixed (4 extra queries per symbol-chunk, same chunking as today) — only row volume grows, and auto-bucketing bounds that by design.

## 5. Implementation Phases

- **Phase 1 — foundation & core logic:** `resolve_bucket`, new row structs, new fetch functions, bucket SQL expression. Verify with a manual `psql`/`sqlx` query against a real bucket width before wiring into `execute()`.
- **Phase 2 — CLI/integration:** new flags, `execute()` wiring, `report_charts.rs` plotting module, `ReportData`/render changes (markdown embed + JSON/CSV raw rows).
- **Phase 3 — tests:** unit tests for `resolve_bucket` snapping logic; unit test for the bucket SQL expression string; manual end-to-end run against a real DB (charts render, files exist, markdown embeds resolve).
- **Phase 4 — polishing:** `cargo fmt`, `cargo clippy`, confirm default (`--time-series` unset) output is byte-for-byte unchanged, tracing log review.

## 6. Work Breakdown (WBS)

1. **Core changes:** none (CLI-layer feature only).
2. **DB/migrations:** none — new queries only, no schema change.
3. **Exchange/API clients:** none.
4. **Aggregator logic:** none — bucketing done in SQL + simple Rust grouping, no new statistical algorithms beyond what `fetch_*` already compute (AVG/PERCENTILE_CONT, same as today).
5. **CLI (`src/commands/report.rs`, `src/commands/report_charts.rs`, `src/commands/mod.rs`):**
   - Add `--time-series`/`--bucket` flags.
   - Implement `resolve_bucket`.
   - Implement 4 new row structs + 4 new fetch functions.
   - Implement `report_charts.rs` (plot fn + color fn).
   - Wire into `execute()`, extend `ReportData`.
   - Extend `render_table`/`render_json`/`render_csv`.
   - Register `pub mod report_charts;` in `src/commands/mod.rs`.
6. **Tests:** `resolve_bucket` unit tests; manual DB-backed verification run (see Testing Strategy).

## 7. Dependencies

- `plotters` crate — already a workspace dependency (`Cargo.toml:56`), already used in `src/commands/stats.rs`. No new external dependency.
- No new external API dependency — all data comes from the existing Postgres/TimescaleDB tables.
- No DB version requirement change — uses standard SQL (`extract`, `floor`, `to_timestamp`), no TimescaleDB-specific bucketing function needed (deliberately avoids `time_bucket()` to keep the bucket-width parameter fully dynamic via a bound value rather than a compile-time interval literal).
- Depends on the existing `chunk_symbols`/`merge_chunks`/`parse_range` infra already in `report.rs` (from the prior query-consolidation work).

## 8. Risks & Mitigations

1. **Row/chart-count explosion on aggressive explicit `--bucket`.** A user passing `--bucket 1m` over a 30d range with 32 symbols × 10 exchanges could generate very large result sets. *Mitigation:* `tracing::warn!` when bucket count exceeds ~2000; auto mode is immune by design (always ~150 points).
2. **Chart-generation wall-clock cost.** ~384 PNGs for a full 32-symbol run, each a synchronous `plotters` render. *Mitigation:* `tokio::task::spawn_blocking` per chart with a bounded concurrency (reuse the existing `MAX_CONCURRENT_CHUNKS`-style constant) so it doesn't serialize on one thread nor spawn hundreds at once.
3. **Markdown/chart portability.** The `.md` file references `charts/*.png` by relative path — moving the `.md` without its `charts/` subfolder breaks the images. *Mitigation:* keep them under the same `output_dir`, document this in the `## Time Series` section header or command help text; no code fix needed, just a known constraint (same as any markdown-with-relative-assets setup).
4. **Divergence between the aggregate and time-series code paths causing subtle inconsistencies** (e.g. different filter conditions producing different symbol coverage). *Mitigation:* each new `fetch_*_timeseries` is a near-literal copy of its aggregate counterpart's WHERE/JOIN clause — no independent logic to drift.
5. **Regression risk to the existing default report.** *Mitigation:* all new code is additive (new structs/functions/flags); nothing in the existing 4 fetch functions, `ReportData` fields used today, or default rendering branches is modified. Verify with a diff-based before/after run using identical args minus `--time-series`.

## 9. Testing Strategy

- **Unit:** `resolve_bucket()` against a table of `(range, requested) → expected bucket` cases, including the auto-snap boundaries and explicit overrides; a focused test on the bucket SQL expression builder (string equality on the generated fragment).
- **Integration:** none required against a live exchange (no exchange-client code touched); a DB-backed test (matching the existing `tests/` pattern with `DATABASE_URL`) inserting synthetic ticker/orderbook/liquidity/slippage rows across a few buckets and asserting the fetch functions return one row per expected bucket.
- **Manual (primary validation given this is a reporting/visual feature):**
  - `cargo run --release -- report --symbols BTC,ETH --range 7d --time-series` → confirm `out/charts/*.png` exist and are non-trivial (open a couple in an image viewer).
  - Open the generated `.md` in a markdown viewer that resolves relative image links (e.g. VS Code preview) and confirm charts render.
  - `--format json` and `--format csv` with `--time-series` → confirm raw bucketed rows appear, no image paths leak into data formats.
  - `cargo run --release -- report --symbols BTC --range 1d` (no `--time-series`) → confirm output is unchanged from before this feature (regression check).
- **Performance:** time a full 32-symbol/10-exchange/`--time-series` run once, confirm chart-generation phase timing is logged and reasonable (not the dominant cost vs. the DB fetch phase).

## 10. Success Criteria

- `cargo check` / `cargo clippy --bin perps-stats` / `cargo fmt --check` clean.
- No migrations needed, none introduced.
- `report --time-series` produces valid PNGs + working markdown embeds on a real database.
- Default `report` (no `--time-series`) output is byte-for-byte identical to pre-change behavior.
- Query count for the new sections stays at 4-per-chunk (mirroring the existing 4 aggregate sections), not per-bucket.
- `tracing` logs show per-section timing for the new fetches and total chart-generation time, consistent with existing `merge_chunks` logging conventions.
