use anyhow::{Context, Result};
use chrono::{DateTime, Duration, Utc};
use clap::Args;
use futures::{stream, StreamExt};
use perps_core::{FundingRate, IPerps};
use perps_exchanges::factory;
use prettytable::{format, Cell, Row, Table};
use rust_decimal::prelude::ToPrimitive;
use serde::Serialize;
use std::collections::BTreeMap;
use std::sync::Arc;

use crate::commands::volatility::{parse_list, resolve_date_range};

const MAX_CONCURRENT_REQUESTS: usize = 8;

const PAGE_LIMIT: u32 = 1000;
const DEFAULT_LOOKBACK_DAYS: i64 = 7;

#[derive(Args)]
pub struct FundingHistoryArgs {
    /// Exchange name (e.g., binance)
    #[arg(short, long)]
    pub exchange: String,

    /// Symbol (e.g., BTC)
    #[arg(short, long)]
    pub symbol: String,

    /// Inclusive start date (YYYY-MM-DD)
    #[arg(long, conflicts_with = "range")]
    pub start_date: Option<String>,

    /// Inclusive end date (YYYY-MM-DD). Defaults to now.
    #[arg(long)]
    pub end_date: Option<String>,

    /// Lookback range ending at --end-date or now (e.g., 24h, 7d, 4w). Defaults to 7d.
    #[arg(long, conflicts_with = "start_date")]
    pub range: Option<String>,

    /// Output format (table, json)
    #[arg(short, long, default_value = "table")]
    pub format: String,
}

#[derive(Debug, Serialize)]
struct FundingRow {
    symbol: String,
    exchange: String,
    funding_time: DateTime<Utc>,
    funding_rate_pct: f64,
    predicted_rate_pct: f64,
    funding_interval_hours: i32,
}

pub async fn execute(args: FundingHistoryArgs) -> Result<()> {
    validate_format(&args.format)?;

    let symbol = args.symbol.trim().to_ascii_uppercase();
    if symbol.is_empty() {
        anyhow::bail!("--symbol is required");
    }
    let exchange = args.exchange.trim().to_ascii_lowercase();
    if exchange.is_empty() {
        anyhow::bail!("--exchange is required");
    }

    let (start_date, end_date) = resolve_date_range(
        args.start_date.as_deref(),
        args.end_date.as_deref(),
        args.range.as_deref(),
        Utc::now(),
    )?;

    let client = factory::get_exchange(&exchange)
        .await
        .with_context(|| format!("Failed to initialize exchange client for {}", exchange))?;

    let rates = fetch_funding_history(client.as_ref(), &symbol, start_date, end_date).await?;

    if rates.is_empty() {
        anyhow::bail!(
            "No funding rate history returned for {} on {} in the requested range",
            symbol,
            exchange
        );
    }

    let rows: Vec<FundingRow> = rates
        .into_iter()
        .map(|rate| FundingRow {
            symbol: symbol.clone(),
            exchange: exchange.clone(),
            funding_time: rate.funding_time,
            funding_rate_pct: rate.funding_rate.to_f64().unwrap_or(0.0) * 100.0,
            predicted_rate_pct: rate.predicted_rate.to_f64().unwrap_or(0.0) * 100.0,
            funding_interval_hours: rate.funding_interval,
        })
        .collect();

    render(&rows, &args.format)
}

/// Pages through `get_funding_rate_history` in fixed-size time windows, deduping
/// by exact funding_time (an exchange may re-return the window's last candle on
/// the next page). The 1-hour-per-entry page width is a conservative upper bound
/// on funding frequency (shortest known interval across supported exchanges);
/// it just controls page count, not correctness.
async fn fetch_funding_history(
    client: &(dyn IPerps + Send + Sync),
    symbol: &str,
    start_date: Option<DateTime<Utc>>,
    end_date: Option<DateTime<Utc>>,
) -> Result<Vec<FundingRate>> {
    let end = end_date.unwrap_or_else(Utc::now);
    let start = match start_date {
        Some(start) => start,
        None => end - Duration::days(DEFAULT_LOOKBACK_DAYS),
    };

    if start >= end {
        anyhow::bail!("Funding history start time must be before end time");
    }

    let page_duration = Duration::hours(1) * PAGE_LIMIT as i32;
    let mut rates = BTreeMap::new();
    let mut cursor = start;
    while cursor < end {
        let request_end = (cursor + page_duration).min(end);
        let batch = client
            .get_funding_rate_history(symbol, Some(cursor), Some(request_end), Some(PAGE_LIMIT))
            .await
            .with_context(|| {
                format!(
                    "Funding rate history request failed for {} on {}",
                    symbol,
                    client.get_name()
                )
            })?;

        let latest_time = batch.iter().map(|rate| rate.funding_time).max();
        for rate in batch {
            if rate.funding_time < start || rate.funding_time >= end {
                continue;
            }
            rates.insert(rate.funding_time, rate);
        }

        cursor = match latest_time {
            Some(latest) if latest >= cursor && latest < request_end => {
                (latest + Duration::seconds(1)).min(request_end)
            }
            _ => request_end,
        };
    }

    Ok(rates.into_values().collect())
}

#[derive(Args)]
pub struct FundingCompareArgs {
    /// Symbol (e.g., BTC)
    #[arg(short, long)]
    pub symbol: String,

    /// Comma-separated list of exchanges (e.g., binance,bybit)
    #[arg(short, long)]
    pub exchange: String,

    /// Comma-separated list of lookback windows ending now (e.g., 1h,8h,1d,30d,90d)
    #[arg(long)]
    pub interval: String,

    /// Inclusive end date (YYYY-MM-DD). Defaults to now.
    #[arg(long)]
    pub end_date: Option<String>,

    /// Output format (table, json)
    #[arg(short, long, default_value = "table")]
    pub format: String,
}

#[derive(Debug, Serialize)]
struct CumulativeFundingRow {
    symbol: String,
    exchange: String,
    interval: String,
    cumulative_funding_rate_pct: f64,
    samples: usize,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
}

pub async fn execute_compare(args: FundingCompareArgs) -> Result<()> {
    validate_format(&args.format)?;

    let symbol = args.symbol.trim().to_ascii_uppercase();
    if symbol.is_empty() {
        anyhow::bail!("--symbol is required");
    }

    let exchanges = parse_list(&args.exchange, false);
    if exchanges.is_empty() {
        anyhow::bail!("--exchange must list at least one exchange");
    }

    let mut intervals = Vec::new();
    for raw in args.interval.split(',') {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let duration = crate::commands::volatility::parse_range(raw)?;
        intervals.push((raw.to_string(), duration));
    }
    if intervals.is_empty() {
        anyhow::bail!("--interval must list at least one lookback window (e.g., 1h,1d,30d)");
    }

    let end = match args.end_date.as_deref() {
        Some(_) => resolve_date_range(None, args.end_date.as_deref(), None, Utc::now())?
            .1
            .expect("end date resolves when --end-date is set"),
        None => Utc::now(),
    };
    let max_duration = intervals
        .iter()
        .map(|(_, duration)| *duration)
        .max()
        .expect("intervals is non-empty");
    let history_start = end
        .checked_sub_signed(max_duration)
        .context("--interval produces a start time outside the supported date range")?;

    let mut clients = Vec::with_capacity(exchanges.len());
    for exchange in &exchanges {
        match factory::get_exchange(exchange).await {
            Ok(client) => clients.push((exchange.clone(), Arc::from(client) as Arc<dyn IPerps + Send + Sync>)),
            Err(error) => {
                tracing::warn!(exchange, %error, "Failed to initialize exchange client");
            }
        }
    }
    if clients.is_empty() {
        anyhow::bail!("Failed to initialize any requested exchange clients");
    }

    let symbol_ref = symbol.clone();
    let fetched = stream::iter(clients.into_iter().map(|(exchange, client)| {
        let symbol = symbol_ref.clone();
        async move {
            let result =
                fetch_funding_history(client.as_ref(), &symbol, Some(history_start), Some(end))
                    .await;
            (exchange, result)
        }
    }))
    .buffer_unordered(MAX_CONCURRENT_REQUESTS)
    .collect::<Vec<_>>()
    .await;

    let mut rows = Vec::new();
    for (exchange, result) in fetched {
        let rates = match result {
            Ok(rates) if !rates.is_empty() => rates,
            Ok(_) => {
                tracing::warn!(exchange, symbol, "No funding rate history returned");
                continue;
            }
            Err(error) => {
                tracing::warn!(exchange, symbol, %error, "Failed to fetch funding rate history");
                continue;
            }
        };

        for (label, duration) in &intervals {
            let window_start = end - *duration;
            let in_window: Vec<&FundingRate> = rates
                .iter()
                .filter(|rate| rate.funding_time >= window_start && rate.funding_time < end)
                .collect();
            if in_window.is_empty() {
                continue;
            }
            let cumulative: f64 = in_window
                .iter()
                .map(|rate| rate.funding_rate.to_f64().unwrap_or(0.0) * 100.0)
                .sum();
            rows.push(CumulativeFundingRow {
                symbol: symbol.clone(),
                exchange: exchange.clone(),
                interval: label.clone(),
                cumulative_funding_rate_pct: cumulative,
                samples: in_window.len(),
                start: window_start,
                end,
            });
        }
    }

    if rows.is_empty() {
        anyhow::bail!(
            "No funding rate history returned for {} on any of the requested exchanges",
            symbol
        );
    }

    let interval_order: Vec<String> = intervals.into_iter().map(|(label, _)| label).collect();
    rows.sort_by(|left, right| {
        left.exchange.cmp(&right.exchange).then_with(|| {
            let left_idx = interval_order
                .iter()
                .position(|label| label == &left.interval)
                .unwrap_or(usize::MAX);
            let right_idx = interval_order
                .iter()
                .position(|label| label == &right.interval)
                .unwrap_or(usize::MAX);
            left_idx.cmp(&right_idx)
        })
    });

    render_compare(&rows, &interval_order, &args.format)
}

fn render_compare(rows: &[CumulativeFundingRow], interval_order: &[String], format: &str) -> Result<()> {
    match format.to_ascii_lowercase().as_str() {
        "json" => {
            println!("{}", serde_json::to_string_pretty(rows)?);
        }
        _ => {
            let mut table = Table::new();
            table.set_format(*format::consts::FORMAT_BOX_CHARS);
            let mut titles = vec![Cell::new("EXCHANGE")];
            for label in interval_order {
                titles.push(Cell::new(&label.to_ascii_uppercase()));
            }
            table.set_titles(Row::new(titles));

            let mut exchanges: Vec<&str> = rows.iter().map(|row| row.exchange.as_str()).collect();
            exchanges.sort();
            exchanges.dedup();

            for exchange in exchanges {
                let mut cells = vec![Cell::new(exchange)];
                for label in interval_order {
                    let value = rows
                        .iter()
                        .find(|row| row.exchange == exchange && &row.interval == label)
                        .map(|row| format!("{:.6}%", row.cumulative_funding_rate_pct))
                        .unwrap_or_else(|| "n/a".to_string());
                    cells.push(Cell::new(&value));
                }
                table.add_row(Row::new(cells));
            }
            table.printstd();
        }
    }
    Ok(())
}

fn validate_format(value: &str) -> Result<()> {
    match value.to_ascii_lowercase().as_str() {
        "table" | "json" => Ok(()),
        other => anyhow::bail!(
            "Unknown output format '{}'. Supported values: table, json",
            other
        ),
    }
}

fn render(rows: &[FundingRow], format: &str) -> Result<()> {
    match format.to_ascii_lowercase().as_str() {
        "json" => {
            println!("{}", serde_json::to_string_pretty(rows)?);
        }
        _ => {
            let mut table = Table::new();
            table.set_format(*format::consts::FORMAT_BOX_CHARS);
            table.set_titles(Row::new(vec![
                Cell::new("SYMBOL"),
                Cell::new("EXCHANGE"),
                Cell::new("FUNDING TIME"),
                Cell::new("FUNDING RATE"),
                Cell::new("PREDICTED RATE"),
                Cell::new("INTERVAL (H)"),
            ]));
            for row in rows {
                table.add_row(Row::new(vec![
                    Cell::new(&row.symbol),
                    Cell::new(&row.exchange),
                    Cell::new(&row.funding_time.format("%Y-%m-%d %H:%M:%S UTC").to_string()),
                    Cell::new(&format!("{:.6}%", row.funding_rate_pct)),
                    Cell::new(&format!("{:.6}%", row.predicted_rate_pct)),
                    Cell::new(&row.funding_interval_hours.to_string()),
                ]));
            }
            table.printstd();
        }
    }
    Ok(())
}
