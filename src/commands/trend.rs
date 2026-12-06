//! `trend` command: single-exchange, multi-symbol report of how liquidity,
//! slippage, open interest, and volume evolve over a time range, bucketed
//! into fixed intervals (median per bucket), plus a whole-range volatility
//! summary.
//!
//! Unlike `report` (which aggregates a whole range into one row per
//! symbol x exchange), every section here is a time series: one row per
//! (bucket, symbol).

use crate::commands::volatility::{
    calculate_volatility, fetch_remote_klines, parse_methods, periods_per_year, VolatilityMethod,
};
use anyhow::{Context, Result};
use chrono::{DateTime, Duration, NaiveDate, Utc};
use clap::Args;
use perps_exchanges::factory;
use prettytable::{format, Cell, Row, Table};
use serde::Serialize;
use sqlx::PgPool;
use std::path::Path;

/// Liquidity depth bps levels: (display label, bid column, ask column).
const BPS_LEVELS: [(&str, &str, &str); 5] = [
    ("1bps", "bid_1bps", "ask_1bps"),
    ("2.5bps", "bid_2_5bps", "ask_2_5bps"),
    ("5bps", "bid_5bps", "ask_5bps"),
    ("10bps", "bid_10bps", "ask_10bps"),
    ("20bps", "bid_20bps", "ask_20bps"),
];

#[derive(Args)]
pub struct TrendArgs {
    /// Exchange name (single exchange only, e.g. risex).
    #[arg(short, long)]
    pub exchange: String,

    /// Comma-separated global symbols (e.g. BTC,ETH). Defaults to all symbols
    /// seen for this exchange in the DB.
    #[arg(short, long)]
    pub symbols: Option<String>,

    /// Start datetime (YYYY-MM-DD or RFC3339).
    #[arg(long)]
    pub from_time: Option<String>,

    /// End datetime (YYYY-MM-DD or RFC3339). Defaults to now.
    #[arg(long)]
    pub to_time: Option<String>,

    /// Shorthand duration: 1m, 30m, 1h, 4h, 12h, 1d, 7d, 90d. Used to derive
    /// whichever of --from-time/--to-time is missing. Ignored if both are given.
    #[arg(long, default_value = "1d")]
    pub range: String,

    /// Bucket width grouping each metric's data points, same shorthand
    /// grammar as --range (e.g. 12h, 1d).
    #[arg(long, default_value = "24h")]
    pub interval: String,

    /// Output format (table, json, csv)
    #[arg(short, long, default_value = "table")]
    pub format: String,

    /// Output directory
    #[arg(long, default_value = "out")]
    pub output_dir: String,

    /// Output file name. Defaults to trend_YYYYMMDD_hhmmss.<ext>, extension
    /// matching --format (table -> md, json -> json, csv -> csv).
    #[arg(short, long)]
    pub output: Option<String>,

    /// Database URL (required)
    #[arg(long, env = "DATABASE_URL")]
    pub database_url: Option<String>,

    /// Kline interval used for the volatility summary (independent of --interval).
    #[arg(long, default_value = "1h")]
    pub vol_interval: String,
}

// ─── Row types ──────────────────────────────────────────────────────────────

#[derive(Debug, sqlx::FromRow, Serialize)]
struct SummaryBucketRow {
    bucket_ts: DateTime<Utc>,
    symbol: String,
    median_volume: Option<f64>,
    median_oi: Option<f64>,
}

/// One row per (bucket, symbol), all 5 BPS_LEVELS pivoted, plus a `total`
/// column. The DB only captures depth out to 20bps, so `total` is the
/// combined bid+ask depth at that widest level (not an unbounded book total).
#[derive(Debug, sqlx::FromRow, Serialize)]
struct LiquidityBucketRow {
    bucket_ts: DateTime<Utc>,
    symbol: String,
    total_1bps: Option<f64>,
    total_2_5bps: Option<f64>,
    total_5bps: Option<f64>,
    total_10bps: Option<f64>,
    total_20bps: Option<f64>,
}

#[derive(Debug, sqlx::FromRow, Serialize)]
struct SlippageBucketRow {
    bucket_ts: DateTime<Utc>,
    symbol: String,
    trade_amount: i64,
    buy_median_bps: Option<f64>,
    sell_median_bps: Option<f64>,
}

#[derive(Debug, Serialize)]
struct VolatilityRow {
    symbol: String,
    bars: usize,
    realized_pct: Option<f64>,
    parkinson_pct: Option<f64>,
    garman_klass_pct: Option<f64>,
}

struct TrendData {
    exchange: String,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    interval_label: String,
    summary_rows: Vec<SummaryBucketRow>,
    liquidity_rows: Vec<LiquidityBucketRow>,
    slippage_rows: Vec<SlippageBucketRow>,
    volatility_rows: Vec<VolatilityRow>,
}

// ─── Entry point ────────────────────────────────────────────────────────────

pub async fn execute(args: TrendArgs) -> Result<()> {
    let db_url = args.database_url.clone().ok_or_else(|| {
        anyhow::anyhow!(
            "DATABASE_URL is required. Set via --database-url flag or DATABASE_URL environment variable"
        )
    })?;

    let pool = PgPool::connect(&db_url)
        .await
        .context("Failed to connect to database")?;

    let exchange_id = get_exchange_id(&pool, &args.exchange).await?;

    let symbols: Vec<String> = match args.symbols {
        Some(ref s) => s
            .split(',')
            .map(|v| v.trim().to_uppercase())
            .filter(|v| !v.is_empty())
            .collect(),
        None => get_symbol_names(&pool, exchange_id).await?,
    };
    if symbols.is_empty() {
        anyhow::bail!("No symbols found for exchange '{}'", args.exchange);
    }

    let (from, to) = resolve_time_range(args.from_time.clone(), args.to_time.clone(), &args.range)?;
    let bucket_secs = parse_duration(&args.interval)?.num_seconds();
    if bucket_secs <= 0 {
        anyhow::bail!("--interval must be positive, got '{}'", args.interval);
    }

    let summary_rows =
        fetch_summary_buckets(&pool, exchange_id, &symbols, from, to, bucket_secs).await?;
    let liquidity_rows =
        fetch_liquidity_buckets(&pool, exchange_id, &symbols, from, to, bucket_secs).await?;
    let slippage_rows =
        fetch_slippage_buckets(&pool, exchange_id, &symbols, from, to, bucket_secs).await?;
    let volatility_rows = fetch_volatility(&symbols, &args.vol_interval, from, to).await;

    let data = TrendData {
        exchange: args.exchange.clone(),
        from,
        to,
        interval_label: args.interval.clone(),
        summary_rows,
        liquidity_rows,
        slippage_rows,
        volatility_rows,
    };

    let format = args.format.to_lowercase();
    let content = match format.as_str() {
        "json" => render_json(&data)?,
        "csv" => render_csv(&data),
        _ => render_table(&data),
    };

    let path = resolve_output_path(&args.output_dir, args.output.as_deref(), &format)?;
    std::fs::write(&path, content)
        .with_context(|| format!("Failed to write {}", path.display()))?;
    println!("Wrote {}", path.display());
    Ok(())
}

fn resolve_output_path(
    output_dir: &str,
    filename: Option<&str>,
    format: &str,
) -> Result<std::path::PathBuf> {
    std::fs::create_dir_all(output_dir)
        .with_context(|| format!("Failed to create output directory {}", output_dir))?;
    let ext = match format {
        "json" => "json",
        "csv" => "csv",
        _ => "md",
    };
    let name = match filename {
        Some(f) => f.to_string(),
        None => format!("trend_{}.{}", Utc::now().format("%Y%m%d_%H%M%S"), ext),
    };
    Ok(Path::new(output_dir).join(name))
}

// ─── Time range / duration parsing (same shorthand grammar as `report`) ────

fn parse_duration(value: &str) -> Result<Duration> {
    let value = value.trim();
    if value.len() < 2 {
        anyhow::bail!(
            "Invalid duration '{}'. Expected e.g. 1h, 12h, 1d, 7d",
            value
        );
    }
    let (num_str, unit) = value.split_at(value.len() - 1);
    let n: i64 = num_str
        .parse()
        .with_context(|| format!("Invalid numeric prefix in '{}'", value))?;
    match unit {
        "m" => Ok(Duration::minutes(n)),
        "h" => Ok(Duration::hours(n)),
        "d" => Ok(Duration::days(n)),
        "w" => Ok(Duration::weeks(n)),
        other => anyhow::bail!(
            "Unknown duration unit '{}' in '{}'. Supported: m, h, d, w",
            other,
            value
        ),
    }
}

fn parse_datetime(s: &str) -> Result<DateTime<Utc>> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Ok(dt.with_timezone(&Utc));
    }
    if let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        let naive = d
            .and_hms_opt(0, 0, 0)
            .context("Failed to construct midnight timestamp")?;
        return Ok(DateTime::from_naive_utc_and_offset(naive, Utc));
    }
    anyhow::bail!("Invalid datetime '{}'. Expected YYYY-MM-DD or RFC3339", s)
}

/// Resolves (from, to): both given -> used directly, --range ignored; only
/// one given -> the other derived via --range; neither given -> to = now,
/// from = now - range.
fn resolve_time_range(
    from: Option<String>,
    to: Option<String>,
    range: &str,
) -> Result<(DateTime<Utc>, DateTime<Utc>)> {
    match (from, to) {
        (Some(f), Some(t)) => Ok((parse_datetime(&f)?, parse_datetime(&t)?)),
        (Some(f), None) => {
            let f = parse_datetime(&f)?;
            let dur = parse_duration(range)?;
            Ok((f, f + dur))
        }
        (None, Some(t)) => {
            let t = parse_datetime(&t)?;
            let dur = parse_duration(range)?;
            Ok((t - dur, t))
        }
        (None, None) => {
            let t = Utc::now();
            let dur = parse_duration(range)?;
            Ok((t - dur, t))
        }
    }
}

// ─── DB helpers ─────────────────────────────────────────────────────────────

async fn get_exchange_id(pool: &PgPool, exchange: &str) -> Result<i32> {
    sqlx::query_scalar::<_, i32>("SELECT id FROM exchanges WHERE LOWER(name) = LOWER($1)")
        .bind(exchange)
        .fetch_optional(pool)
        .await
        .context("Failed to look up exchange")?
        .ok_or_else(|| anyhow::anyhow!("Unknown exchange '{}'", exchange))
}

async fn get_symbol_names(pool: &PgPool, exchange_id: i32) -> Result<Vec<String>> {
    sqlx::query_scalar::<_, String>(
        "SELECT DISTINCT symbol FROM tickers WHERE exchange_id = $1 ORDER BY symbol",
    )
    .bind(exchange_id)
    .fetch_all(pool)
    .await
    .context("Failed to fetch symbol names")
}

fn in_placeholders(start: usize, count: usize) -> Vec<String> {
    (start..start + count).map(|i| format!("${}", i)).collect()
}

async fn fetch_summary_buckets(
    pool: &PgPool,
    exchange_id: i32,
    symbols: &[String],
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    bucket_secs: i64,
) -> Result<Vec<SummaryBucketRow>> {
    let symbol_ph = in_placeholders(4, symbols.len());
    let bucket_idx = 4 + symbols.len();
    let query = format!(
        r#"
        SELECT
            to_timestamp(floor(extract(epoch from t.ts) / ${bucket_idx}) * ${bucket_idx}) AS bucket_ts,
            t.symbol AS symbol,
            PERCENTILE_CONT(0.5) WITHIN GROUP (ORDER BY t.turnover_24h)::DOUBLE PRECISION AS median_volume,
            PERCENTILE_CONT(0.5) WITHIN GROUP (ORDER BY t.open_interest_notional)::DOUBLE PRECISION AS median_oi
        FROM tickers t
        WHERE t.exchange_id = $1
            AND t.ts >= $2 AND t.ts < $3
            AND t.symbol IN ({symbol_ph})
        GROUP BY bucket_ts, t.symbol
        ORDER BY bucket_ts, t.symbol
        "#,
        bucket_idx = bucket_idx,
        symbol_ph = symbol_ph.join(", "),
    );

    let mut qb = sqlx::query_as::<_, SummaryBucketRow>(&query)
        .bind(exchange_id)
        .bind(from)
        .bind(to);
    for s in symbols {
        qb = qb.bind(s);
    }
    qb = qb.bind(bucket_secs as f64);
    qb.fetch_all(pool)
        .await
        .context("Failed to fetch summary trend buckets")
}

async fn fetch_liquidity_buckets(
    pool: &PgPool,
    exchange_id: i32,
    symbols: &[String],
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    bucket_secs: i64,
) -> Result<Vec<LiquidityBucketRow>> {
    let symbol_ph = in_placeholders(4, symbols.len());
    let bucket_idx = 4 + symbols.len();

    let level_columns: Vec<String> = BPS_LEVELS
        .iter()
        .map(|(label, bid_col, ask_col)| {
            let total_label = label.replace('.', "_");
            format!(
                "PERCENTILE_CONT(0.5) WITHIN GROUP (ORDER BY (l.{bid_col} + l.{ask_col}))::DOUBLE PRECISION AS total_{total_label}",
                bid_col = bid_col,
                ask_col = ask_col,
                total_label = total_label,
            )
        })
        .collect();

    let query = format!(
        r#"
        SELECT
            to_timestamp(floor(extract(epoch from l.ts) / ${bucket_idx}) * ${bucket_idx}) AS bucket_ts,
            l.symbol AS symbol,
            {level_columns}
        FROM liquidity_depth l
        WHERE l.exchange_id = $1
            AND l.ts >= $2 AND l.ts < $3
            AND l.symbol IN ({symbol_ph})
        GROUP BY bucket_ts, l.symbol
        ORDER BY bucket_ts, l.symbol
        "#,
        bucket_idx = bucket_idx,
        level_columns = level_columns.join(",\n            "),
        symbol_ph = symbol_ph.join(", "),
    );

    let mut qb = sqlx::query_as::<_, LiquidityBucketRow>(&query)
        .bind(exchange_id)
        .bind(from)
        .bind(to);
    for s in symbols {
        qb = qb.bind(s);
    }
    qb = qb.bind(bucket_secs as f64);
    qb.fetch_all(pool)
        .await
        .context("Failed to fetch liquidity trend buckets")
}

async fn fetch_slippage_buckets(
    pool: &PgPool,
    exchange_id: i32,
    symbols: &[String],
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    bucket_secs: i64,
) -> Result<Vec<SlippageBucketRow>> {
    let symbol_ph = in_placeholders(4, symbols.len());
    let bucket_idx = 4 + symbols.len();

    // No fixed amount list: groups by whatever trade_amount values were
    // actually recorded for this exchange/symbol/range (DB-driven, not the
    // aggregator's fixed TRADE_AMOUNTS list).
    let query = format!(
        r#"
        SELECT
            to_timestamp(floor(extract(epoch from s.ts) / ${bucket_idx}) * ${bucket_idx}) AS bucket_ts,
            s.symbol AS symbol,
            s.trade_amount::BIGINT AS trade_amount,
            PERCENTILE_CONT(0.5) WITHIN GROUP (ORDER BY s.buy_slippage_bps)::DOUBLE PRECISION AS buy_median_bps,
            PERCENTILE_CONT(0.5) WITHIN GROUP (ORDER BY s.sell_slippage_bps)::DOUBLE PRECISION AS sell_median_bps
        FROM slippage s
        WHERE s.exchange_id = $1
            AND s.ts >= $2 AND s.ts < $3
            AND s.symbol IN ({symbol_ph})
        GROUP BY bucket_ts, s.symbol, s.trade_amount
        ORDER BY bucket_ts, s.symbol, s.trade_amount
        "#,
        bucket_idx = bucket_idx,
        symbol_ph = symbol_ph.join(", "),
    );

    let mut qb = sqlx::query_as::<_, SlippageBucketRow>(&query)
        .bind(exchange_id)
        .bind(from)
        .bind(to);
    for s in symbols {
        qb = qb.bind(s);
    }
    qb = qb.bind(bucket_secs as f64);
    qb.fetch_all(pool)
        .await
        .context("Failed to fetch slippage trend buckets")
}

/// Whole-range annualized volatility per symbol, from Binance candles
/// (same approach as `report`'s Summary section / `stats volatility`).
/// Failures are logged and omitted rather than failing the whole command.
async fn fetch_volatility(
    symbols: &[String],
    vol_interval: &str,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Vec<VolatilityRow> {
    let methods = match parse_methods("all") {
        Ok(m) => m,
        Err(_) => return Vec::new(),
    };
    let periods_per_year = match periods_per_year(vol_interval) {
        Ok(p) => p,
        Err(error) => {
            tracing::warn!(%error, "Invalid --vol-interval; omitting volatility section");
            return Vec::new();
        }
    };

    let client = match factory::get_exchange("binance").await {
        Ok(c) => c,
        Err(error) => {
            tracing::warn!(%error, "Failed to initialize binance client; omitting volatility section");
            return Vec::new();
        }
    };

    let mut rows = Vec::with_capacity(symbols.len());
    for symbol in symbols {
        let prices = match fetch_remote_klines(
            client.as_ref(),
            symbol,
            vol_interval,
            Some(from),
            Some(to),
        )
        .await
        {
            Ok(p) if !p.is_empty() => p,
            Ok(_) => continue,
            Err(error) => {
                tracing::warn!(symbol, %error, "Failed to fetch klines for volatility; skipping symbol");
                continue;
            }
        };

        let mut row = VolatilityRow {
            symbol: symbol.clone(),
            bars: prices.len(),
            realized_pct: None,
            parkinson_pct: None,
            garman_klass_pct: None,
        };
        for &method in &methods {
            let (value, _) = calculate_volatility(&prices, method, periods_per_year);
            let value_pct = value.map(|v| v * 100.0);
            match method {
                VolatilityMethod::Realized => row.realized_pct = value_pct,
                VolatilityMethod::Parkinson => row.parkinson_pct = value_pct,
                VolatilityMethod::GarmanKlass => row.garman_klass_pct = value_pct,
            }
        }
        rows.push(row);
    }
    rows
}

// ─── Rendering ──────────────────────────────────────────────────────────────

fn render_table(data: &TrendData) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "# Trend Report — {} ({} to {}, interval {})\n\n",
        data.exchange, data.from, data.to, data.interval_label
    ));

    out.push_str("## Summary (median volume / OI per interval)\n\n");
    out.push_str(&table_to_string(|t| {
        t.set_titles(Row::new(vec![
            Cell::new("BUCKET"),
            Cell::new("SYM"),
            Cell::new("MEDIAN VOLUME"),
            Cell::new("MEDIAN OI"),
        ]));
        for r in &data.summary_rows {
            t.add_row(Row::new(vec![
                Cell::new(&r.bucket_ts.to_rfc3339()),
                Cell::new(&r.symbol),
                Cell::new(&fmt_opt(r.median_volume)),
                Cell::new(&fmt_opt(r.median_oi)),
            ]));
        }
    }));

    out.push_str("\n## Liquidity Depth (median bid+ask notional per interval; DB captures depth out to 20bps, so `20bps / TOTAL` is the widest/total measured depth)\n\n");
    out.push_str(&table_to_string(|t| {
        t.set_titles(Row::new(vec![
            Cell::new("BUCKET"),
            Cell::new("SYM"),
            Cell::new("1bps"),
            Cell::new("2.5bps"),
            Cell::new("5bps"),
            Cell::new("10bps"),
            Cell::new("20bps / TOTAL"),
        ]));
        for r in &data.liquidity_rows {
            t.add_row(Row::new(vec![
                Cell::new(&r.bucket_ts.to_rfc3339()),
                Cell::new(&r.symbol),
                Cell::new(&fmt_opt(r.total_1bps)),
                Cell::new(&fmt_opt(r.total_2_5bps)),
                Cell::new(&fmt_opt(r.total_5bps)),
                Cell::new(&fmt_opt(r.total_10bps)),
                Cell::new(&fmt_opt(r.total_20bps)),
            ]));
        }
    }));

    out.push_str("\n## Slippage (median bps per interval, by trade size)\n\n");
    out.push_str(&table_to_string(|t| {
        t.set_titles(Row::new(vec![
            Cell::new("BUCKET"),
            Cell::new("SYM"),
            Cell::new("AMOUNT"),
            Cell::new("BUY MEDIAN BPS"),
            Cell::new("SELL MEDIAN BPS"),
        ]));
        for r in &data.slippage_rows {
            t.add_row(Row::new(vec![
                Cell::new(&r.bucket_ts.to_rfc3339()),
                Cell::new(&r.symbol),
                Cell::new(&r.trade_amount.to_string()),
                Cell::new(&fmt_opt(r.buy_median_bps)),
                Cell::new(&fmt_opt(r.sell_median_bps)),
            ]));
        }
    }));

    out.push_str("\n## Volatility (annualized, whole range)\n\n");
    out.push_str(&table_to_string(|t| {
        t.set_titles(Row::new(vec![
            Cell::new("SYM"),
            Cell::new("BARS"),
            Cell::new("REALIZED"),
            Cell::new("PARKINSON"),
            Cell::new("GARMAN-KLASS"),
        ]));
        for r in &data.volatility_rows {
            t.add_row(Row::new(vec![
                Cell::new(&r.symbol),
                Cell::new(&r.bars.to_string()),
                Cell::new(&fmt_opt(r.realized_pct)),
                Cell::new(&fmt_opt(r.parkinson_pct)),
                Cell::new(&fmt_opt(r.garman_klass_pct)),
            ]));
        }
    }));

    out
}

fn table_to_string(build: impl FnOnce(&mut Table)) -> String {
    let mut table = Table::new();
    table.set_format(*format::consts::FORMAT_NO_LINESEP_WITH_TITLE);
    build(&mut table);
    table.to_string()
}

fn fmt_opt(value: Option<f64>) -> String {
    value
        .map(|v| format!("{:.4}", v))
        .unwrap_or_else(|| "N/A".to_string())
}

fn render_json(data: &TrendData) -> Result<String> {
    let payload = serde_json::json!({
        "exchange": data.exchange,
        "from": data.from,
        "to": data.to,
        "interval": data.interval_label,
        "summary": data.summary_rows,
        "liquidity": data.liquidity_rows,
        "slippage": data.slippage_rows,
        "volatility": data.volatility_rows,
    });
    Ok(serde_json::to_string_pretty(&payload)?)
}

fn render_csv(data: &TrendData) -> String {
    let mut out = String::new();
    out.push_str("section,bucket_ts,symbol,trade_amount,metric,value\n");
    for r in &data.summary_rows {
        if let Some(v) = r.median_volume {
            out.push_str(&format!(
                "summary,{},{},,median_volume,{}\n",
                r.bucket_ts.to_rfc3339(),
                r.symbol,
                v
            ));
        }
        if let Some(v) = r.median_oi {
            out.push_str(&format!(
                "summary,{},{},,median_oi,{}\n",
                r.bucket_ts.to_rfc3339(),
                r.symbol,
                v
            ));
        }
    }
    for r in &data.liquidity_rows {
        let levels: [(&str, Option<f64>); 5] = [
            ("1bps", r.total_1bps),
            ("2.5bps", r.total_2_5bps),
            ("5bps", r.total_5bps),
            ("10bps", r.total_10bps),
            ("20bps", r.total_20bps),
        ];
        for (label, value) in levels {
            if let Some(v) = value {
                out.push_str(&format!(
                    "liquidity,{},{},,total_{},{}\n",
                    r.bucket_ts.to_rfc3339(),
                    r.symbol,
                    label,
                    v
                ));
            }
        }
    }
    for r in &data.slippage_rows {
        if let Some(v) = r.buy_median_bps {
            out.push_str(&format!(
                "slippage,{},{},{},buy_median_bps,{}\n",
                r.bucket_ts.to_rfc3339(),
                r.symbol,
                r.trade_amount,
                v
            ));
        }
        if let Some(v) = r.sell_median_bps {
            out.push_str(&format!(
                "slippage,{},{},{},sell_median_bps,{}\n",
                r.bucket_ts.to_rfc3339(),
                r.symbol,
                r.trade_amount,
                v
            ));
        }
    }
    for r in &data.volatility_rows {
        if let Some(v) = r.realized_pct {
            out.push_str(&format!(
                "volatility,{},{},,realized_pct,{}\n",
                data.from.to_rfc3339(),
                r.symbol,
                v
            ));
        }
        if let Some(v) = r.parkinson_pct {
            out.push_str(&format!(
                "volatility,{},{},,parkinson_pct,{}\n",
                data.from.to_rfc3339(),
                r.symbol,
                v
            ));
        }
        if let Some(v) = r.garman_klass_pct {
            out.push_str(&format!(
                "volatility,{},{},,garman_klass_pct,{}\n",
                data.from.to_rfc3339(),
                r.symbol,
                v
            ));
        }
    }
    out
}
