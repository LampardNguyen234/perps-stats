//! Continuous collection of closed klines and settled funding rates for the `start` command.
//!
//! Unlike tickers and orderbooks, both can be fetched after the fact. Each task therefore asks
//! for everything since the last stored row, which also repairs failed calls and downtime.
//! With `--enable-backfill`, further tasks load older history, from the newest to the oldest.

use anyhow::Result;
use chrono::{DateTime, Duration, Utc};
use perps_core::{FundingRate, IPerps, Kline};
use perps_database::{PostgresRepository, Repository};
use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::RwLock;
use tokio::task::JoinHandle;

use super::backfill::get_interval_duration_ms;
use super::start::with_call_timeout;

/// How far back the first collection of a symbol reaches, and the longest downtime repaired.
pub const LOOKBACK: Duration = Duration::days(7);

/// How far back `--enable-backfill` loads history, and the longest downtime repaired with it.
pub const BACKFILL_LOOKBACK: Duration = Duration::days(365);

/// Beyond their oldest data, exchanges return nothing. A shorter stretch without data can also be a
/// closed market.
const BACKFILL_MAX_GAP: Duration = Duration::days(30);

/// Failed symbols are tried again this often, an hour apart. After that, a restart continues.
const BACKFILL_PASSES: u32 = 3;

/// Candles per request. Every exchange returns this many for a window of this size.
const KLINES_PER_REQUEST: u32 = 500;

/// Funding rates are requested in windows of this length, which hold at most 480 settlements.
const FUNDING_WINDOW: Duration = Duration::days(20);
const FUNDING_RATES_PER_REQUEST: u32 = 500;

/// Exchanges need a moment to publish a candle or a settlement. Measured (2026-12-25): bulk
/// publishes a candle 20 to 40s after it closed, aster corrects one for 20 to 40s.
const KLINE_DELAY: Duration = Duration::seconds(45);
const FUNDING_DELAY: Duration = Duration::minutes(2);

/// Pause after each call. Tickers and orderbooks share the exchange's rate limit and are lost if
/// late, while history can wait: a cycle of 60 symbols still fits well into 5 minutes.
const PAUSE: Duration = Duration::seconds(1);

/// Exchanges that publish no candles.
const WITHOUT_KLINES: &[&str] = &["01"];

/// Exchanges that publish only the current funding rate, not past settlements. It is read every
/// `FUNDING_POLL` and stored under the coming settlement time, so the last value read before the
/// settlement stays.
const WITHOUT_FUNDING_HISTORY: &[&str] = &["nado", "txflow"];
const FUNDING_POLL: Duration = Duration::minutes(5);

type Client = Box<dyn IPerps + Send + Sync>;

#[derive(Clone)]
pub struct Collector {
    pub clients: Arc<HashMap<String, Client>>,
    /// Re-read every cycle, because the recheck task adds newly listed symbols.
    pub exchange_symbols: Arc<RwLock<HashMap<String, Vec<String>>>>,
    pub repository: Arc<PostgresRepository>,
    pub shutdown: Arc<AtomicBool>,
}

struct Timeframe {
    name: String,
    length: Duration,
}

/// Spawn one klines task and one funding task per exchange, and with `backfill` one more that loads
/// older history. Within a task, calls run one after the other.
pub fn spawn_tasks(
    collector: Collector,
    timeframes: &[String],
    backfill: bool,
) -> Result<Vec<JoinHandle<Result<()>>>> {
    let timeframes = timeframes
        .iter()
        .map(|name| {
            Ok(Timeframe {
                name: name.clone(),
                length: Duration::milliseconds(get_interval_duration_ms(name)?),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let timeframes = Arc::new(timeframes);
    let max_downtime = if backfill {
        BACKFILL_LOOKBACK
    } else {
        LOOKBACK
    };

    let mut tasks = Vec::new();
    for exchange in collector.clients.keys() {
        if !timeframes.is_empty() && !WITHOUT_KLINES.contains(&exchange.as_str()) {
            let (collector, exchange) = (collector.clone(), exchange.clone());
            let timeframes = timeframes.clone();
            tasks.push(tokio::spawn(async move {
                collector
                    .run_klines(&exchange, &timeframes, max_downtime)
                    .await;
                Ok(())
            }));
        }
        if backfill {
            let (collector, exchange) = (collector.clone(), exchange.clone());
            let timeframes = timeframes.clone();
            tasks.push(tokio::spawn(async move {
                collector.run_backfill(&exchange, &timeframes).await;
                Ok(())
            }));
        }
        let (collector, exchange) = (collector.clone(), exchange.clone());
        tasks.push(tokio::spawn(async move {
            collector.run_funding(&exchange, max_downtime).await;
            Ok(())
        }));
    }
    Ok(tasks)
}

/// Sleep until `time`. Returns false as soon as shutdown is requested.
pub async fn sleep_until(time: DateTime<Utc>, shutdown: &AtomicBool) -> bool {
    while !shutdown.load(Ordering::Relaxed) {
        let Ok(left) = (time - Utc::now()).to_std() else {
            return true;
        };
        tokio::time::sleep(left.min(std::time::Duration::from_millis(100))).await;
    }
    false
}

/// The first multiple of `step` after `time`
fn next_boundary(time: DateTime<Utc>, step: Duration) -> DateTime<Utc> {
    let step = step.num_seconds();
    let seconds = (time.timestamp().div_euclid(step) + 1) * step;
    DateTime::from_timestamp(seconds, 0).expect("close to the current time")
}

/// Whether a candle is final. One still in progress must not be stored: its partial values would
/// never be corrected. `close_time` cannot tell, because some exchanges report the current time in
/// it for the candle in progress.
pub fn is_closed(kline: &Kline, length: Duration, now: DateTime<Utc>) -> bool {
    kline.open_time + length <= now
}

impl Collector {
    async fn symbols(&self, exchange: &str) -> Vec<String> {
        self.exchange_symbols
            .read()
            .await
            .get(exchange)
            .cloned()
            .unwrap_or_default()
    }

    /// Await an exchange call, then pause. Gives up on shutdown, because a call that is retried
    /// after hitting a rate limit can take minutes.
    async fn call<T>(&self, call: impl Future<Output = Result<T>>) -> Result<T> {
        let result = tokio::select! {
            result = with_call_timeout(call) => result,
            _ = sleep_until(DateTime::<Utc>::MAX_UTC, &self.shutdown) => {
                Err(anyhow::anyhow!("shutting down"))
            }
        };
        sleep_until(Utc::now() + PAUSE, &self.shutdown).await;
        result
    }

    fn stopping(&self) -> bool {
        self.shutdown.load(Ordering::Relaxed)
    }

    async fn run_klines(&self, exchange: &str, timeframes: &[Timeframe], max_downtime: Duration) {
        let client = &self.clients[exchange];
        // Where to continue, per timeframe and symbol
        let mut next_open: Vec<HashMap<String, DateTime<Utc>>> =
            timeframes.iter().map(|_| HashMap::new()).collect();
        let mut due: Vec<DateTime<Utc>> = vec![Utc::now(); timeframes.len()];

        while let Some(wake) = due.iter().min().copied() {
            if !sleep_until(wake, &self.shutdown).await {
                break;
            }
            for (i, timeframe) in timeframes.iter().enumerate() {
                let started = Utc::now();
                if started < due[i] {
                    continue;
                }
                let (mut stored, mut failed) = (0, 0);
                for symbol in self.symbols(exchange).await {
                    if self.stopping() {
                        return;
                    }
                    let progress = &mut next_open[i];
                    match self
                        .collect_klines(
                            exchange,
                            client,
                            &symbol,
                            timeframe,
                            max_downtime,
                            progress,
                        )
                        .await
                    {
                        Ok(n) => stored += n,
                        Err(error) => {
                            failed += 1;
                            tracing::warn!(
                                exchange, %symbol, timeframe = %timeframe.name,
                                error = format!("{error:#}"),
                                "Failed to collect klines; retrying next cycle"
                            );
                        }
                    }
                }
                due[i] = next_boundary(started, timeframe.length) + KLINE_DELAY;
                tracing::info!(
                    exchange, timeframe = %timeframe.name, stored, failed,
                    seconds = (Utc::now() - started).num_seconds(),
                    "Completed klines cycle"
                );
            }
        }
    }

    /// Store the closed candles from the last stored one on. That one is read again, because some
    /// exchanges (seen on aster and bulk) still correct a candle after it closed. Returns how many
    /// were received.
    async fn collect_klines(
        &self,
        exchange: &str,
        client: &Client,
        symbol: &str,
        timeframe: &Timeframe,
        max_downtime: Duration,
        progress: &mut HashMap<String, DateTime<Utc>>,
    ) -> Result<usize> {
        let now = Utc::now();
        let length = timeframe.length;
        let start = match progress.get(symbol) {
            Some(from) => *from,
            None => match self
                .repository
                .get_latest_kline(exchange, symbol, &timeframe.name)
                .await?
            {
                Some(latest) => latest.open_time.max(now - max_downtime),
                None => next_boundary(now - LOOKBACK, length),
            },
        };

        let mut from = start;
        let mut last_open = None;
        let mut received = 0;
        // Done once no candle opened since `from` can have closed
        while from + length <= now && !self.stopping() {
            let end = (from + length * KLINES_PER_REQUEST as i32).min(now);
            let klines = self
                .load_klines(exchange, client, symbol, timeframe, from, end)
                .await?;
            received += klines.len();
            last_open = klines.iter().map(|k| k.open_time).max().max(last_open);
            // Only now is everything before `end` stored, or known not to exist
            from = end;
            progress.insert(symbol.to_string(), from);
        }

        // The newest candles may not be published yet, so continue from the last one received.
        // A market without trades has none; then recheck one day, not an ever longer range.
        let next = last_open.unwrap_or(start);
        progress.insert(symbol.to_string(), next.max(now - Duration::days(1)));
        Ok(received)
    }

    /// Fetch and store the closed candles that opened from `from` until before `end`, at most
    /// `KLINES_PER_REQUEST`. Returns them.
    async fn load_klines(
        &self,
        exchange: &str,
        client: &Client,
        symbol: &str,
        timeframe: &Timeframe,
        from: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<Vec<Kline>> {
        let now = Utc::now();
        // Stop just before `end`: where the end is inclusive, the window would hold one more
        // candle than the limit, and some exchanges then drop the oldest.
        let mut klines = self
            .call(client.get_klines(
                symbol,
                &timeframe.name,
                Some(from),
                Some(end - Duration::seconds(1)),
                Some(KLINES_PER_REQUEST),
            ))
            .await?;

        // Some exchanges (hyperliquid) ignore the end and return newer candles as well
        klines.retain(|k| {
            k.open_time >= from && k.open_time < end && is_closed(k, timeframe.length, now)
        });
        for kline in &mut klines {
            kline.symbol = symbol.to_string();
        }
        self.repository
            .store_klines_with_exchange(exchange, &klines)
            .await?;
        Ok(klines)
    }

    /// Load the history before the oldest stored row, for all symbols: funding rates first, then
    /// klines from the longest timeframe, which needs the fewest calls, to the shortest.
    async fn run_backfill(&self, exchange: &str, timeframes: &[Timeframe]) {
        let client = &self.clients[exchange];
        let mut timeframes: Vec<&Timeframe> = if WITHOUT_KLINES.contains(&exchange) {
            Vec::new()
        } else {
            timeframes.iter().collect()
        };
        timeframes.sort_by_key(|t| std::cmp::Reverse(t.length));
        let mut sources: Vec<Option<&Timeframe>> = Vec::new();
        if !WITHOUT_FUNDING_HISTORY.contains(&exchange) {
            sources.push(None);
        }
        sources.extend(timeframes.into_iter().map(Some));

        for pass in 1..=BACKFILL_PASSES {
            let mut all_failed = 0;
            for source in &sources {
                let started = Utc::now();
                let data = source.map_or("funding", |t| t.name.as_str());
                let (mut stored, mut failed) = (0, 0);
                for symbol in self.symbols(exchange).await {
                    if self.stopping() {
                        return;
                    }
                    let result = match source {
                        None => self.backfill_funding(exchange, client, &symbol).await,
                        Some(t) => self.backfill_klines(exchange, client, &symbol, t).await,
                    };
                    match result {
                        Ok(n) => stored += n,
                        Err(error) => {
                            failed += 1;
                            tracing::warn!(
                                exchange, %symbol, data, error = format!("{error:#}"),
                                "Failed to backfill; continuing there in the next pass"
                            );
                        }
                    }
                }
                all_failed += failed;
                tracing::info!(
                    exchange,
                    data,
                    pass,
                    stored,
                    failed,
                    minutes = (Utc::now() - started).num_minutes(),
                    "Completed backfill"
                );
            }
            if all_failed == 0
                || pass == BACKFILL_PASSES
                || !sleep_until(Utc::now() + Duration::hours(1), &self.shutdown).await
            {
                return;
            }
        }
    }

    async fn backfill_klines(
        &self,
        exchange: &str,
        client: &Client,
        symbol: &str,
        timeframe: &Timeframe,
    ) -> Result<usize> {
        let end = self
            .repository
            .get_earliest_kline_time(exchange, symbol, &timeframe.name)
            .await?
            // Nothing stored yet: `run_klines` is about to load what is newer
            .unwrap_or_else(|| next_boundary(Utc::now() - LOOKBACK, timeframe.length));
        self.walk_back(
            end,
            timeframe.length * KLINES_PER_REQUEST as i32,
            |from, end| async move {
                let klines = self
                    .load_klines(exchange, client, symbol, timeframe, from, end)
                    .await?;
                Ok(klines.len())
            },
        )
        .await
    }

    async fn backfill_funding(
        &self,
        exchange: &str,
        client: &Client,
        symbol: &str,
    ) -> Result<usize> {
        let end = self
            .repository
            .get_earliest_funding_time(exchange, symbol)
            .await?
            .unwrap_or_else(|| Utc::now() - LOOKBACK);
        self.walk_back(end, FUNDING_WINDOW, |from, end| async move {
            let rates = self
                .load_funding(exchange, client, symbol, from, end)
                .await?;
            Ok(rates.len())
        })
        .await
    }

    /// Call `load(from, end)` for one window after the other, back in time from `end`, until
    /// `BACKFILL_LOOKBACK` or the oldest available data. Stops at the first error: skipping a window
    /// would leave a hole, because the next run continues before the oldest stored row.
    async fn walk_back<F>(
        &self,
        mut end: DateTime<Utc>,
        window: Duration,
        load: impl Fn(DateTime<Utc>, DateTime<Utc>) -> F,
    ) -> Result<usize>
    where
        F: Future<Output = Result<usize>>,
    {
        let oldest = Utc::now() - BACKFILL_LOOKBACK;
        // After a restart, less than one candle may remain. Exchanges can reject such a window.
        let stop = oldest + Duration::hours(1);
        let mut oldest_data = end;
        let mut received = 0;
        while end > stop && oldest_data - end < BACKFILL_MAX_GAP && !self.stopping() {
            let from = (end - window).max(oldest);
            let n = load(from, end).await?;
            if n > 0 {
                oldest_data = from;
            }
            received += n;
            end = from;
        }
        Ok(received)
    }

    async fn run_funding(&self, exchange: &str, max_downtime: Duration) {
        let client = &self.clients[exchange];
        let has_history = !WITHOUT_FUNDING_HISTORY.contains(&exchange);
        let mut next_from: HashMap<String, DateTime<Utc>> = HashMap::new();
        let mut due = Utc::now();

        while sleep_until(due, &self.shutdown).await {
            let started = Utc::now();
            let (mut stored, mut failed) = (0, 0);
            for symbol in self.symbols(exchange).await {
                if self.stopping() {
                    return;
                }
                let result = if has_history {
                    self.collect_settled(exchange, client, &symbol, max_downtime, &mut next_from)
                        .await
                } else {
                    self.collect_current(exchange, client, &symbol).await
                };
                match result {
                    Ok(n) => stored += n,
                    Err(error) => {
                        failed += 1;
                        tracing::warn!(
                            exchange, %symbol, error = format!("{error:#}"),
                            "Failed to collect funding rates; retrying next cycle"
                        );
                    }
                }
            }
            due = if has_history {
                next_boundary(started, Duration::hours(1)) + FUNDING_DELAY
            } else {
                next_boundary(started, FUNDING_POLL)
            };
            tracing::info!(
                exchange,
                stored,
                failed,
                seconds = (Utc::now() - started).num_seconds(),
                "Completed funding cycle"
            );
        }
    }

    /// Store the settlements since the last stored one. Returns how many were received.
    async fn collect_settled(
        &self,
        exchange: &str,
        client: &Client,
        symbol: &str,
        max_downtime: Duration,
        next_from: &mut HashMap<String, DateTime<Utc>>,
    ) -> Result<usize> {
        let now = Utc::now();
        let start = match next_from.get(symbol) {
            Some(from) => *from,
            None => self
                .repository
                .get_latest_funding_rate(exchange, symbol)
                .await?
                .map_or(now - LOOKBACK, |latest| {
                    after_settlement(latest.funding_time).max(now - max_downtime)
                }),
        };
        let mut from = start;
        let mut latest = None;
        let mut received = 0;
        // No window at all if restarted soon after a settlement
        while from < now && !self.stopping() {
            let end = (from + FUNDING_WINDOW).min(now);
            let rates = self
                .load_funding(exchange, client, symbol, from, end)
                .await?;
            received += rates.len();
            latest = rates.iter().map(|r| r.funding_time).max().max(latest);
            from = end;
        }
        next_from.insert(symbol.to_string(), latest.map_or(start, after_settlement));
        Ok(received)
    }

    /// Fetch and store the settlements from `from` until before `end`, at most
    /// `FUNDING_RATES_PER_REQUEST`. Returns them.
    async fn load_funding(
        &self,
        exchange: &str,
        client: &Client,
        symbol: &str,
        from: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<Vec<FundingRate>> {
        let mut rates = self
            .call(client.get_funding_rate_history(
                symbol,
                Some(from),
                Some(end),
                Some(FUNDING_RATES_PER_REQUEST),
            ))
            .await?;
        rates.retain(|r| r.funding_time >= from && r.funding_time < end);
        for rate in &mut rates {
            // Some clients repeat the settled rate here; a past settlement has no prediction.
            rate.predicted_rate = Default::default();
        }
        self.store_funding(exchange, symbol, &mut rates).await?;
        Ok(rates)
    }

    /// Store the current rate under the settlement time it is heading for.
    async fn collect_current(
        &self,
        exchange: &str,
        client: &Client,
        symbol: &str,
    ) -> Result<usize> {
        let mut rate = self.call(client.get_funding_rate(symbol)).await?;
        rate.funding_time = rate.next_funding_time;
        rate.predicted_rate = Default::default();
        self.store_funding(exchange, symbol, &mut [rate]).await?;
        Ok(1)
    }

    async fn store_funding(
        &self,
        exchange: &str,
        symbol: &str,
        rates: &mut [FundingRate],
    ) -> Result<()> {
        for rate in rates.iter_mut() {
            rate.symbol = symbol.to_string();
        }
        self.repository
            .store_funding_rates_with_exchange(exchange, rates)
            .await
    }
}

/// A time safely between a settlement and the next one. A few seconds would not do: settlement
/// timestamps are inexact and stored rounded to the minute. The next one can follow within half an
/// hour (gravity, when it switches an equity to hourly funding).
pub fn after_settlement(time: DateTime<Utc>) -> DateTime<Utc> {
    time + Duration::minutes(5)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::Decimal;

    fn at(minutes: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(minutes * 60, 0).unwrap()
    }

    fn kline(open_minute: i64) -> Kline {
        Kline {
            symbol: "BTC".into(),
            interval: "5m".into(),
            open_time: at(open_minute),
            close_time: at(open_minute),
            open: Decimal::ONE,
            high: Decimal::ONE,
            low: Decimal::ONE,
            close: Decimal::ONE,
            volume: Decimal::ONE,
            turnover: Decimal::ONE,
        }
    }

    #[test]
    fn a_candle_is_closed_once_its_length_has_passed() {
        let length = Duration::minutes(5);
        assert!(!is_closed(&kline(5), length, at(9)));
        assert!(is_closed(&kline(5), length, at(10)));
    }

    #[test]
    fn next_boundary_is_strictly_later() {
        let step = Duration::minutes(5);
        assert_eq!(next_boundary(at(10), step), at(15));
        assert_eq!(next_boundary(at(12), step), at(15));
    }
}
