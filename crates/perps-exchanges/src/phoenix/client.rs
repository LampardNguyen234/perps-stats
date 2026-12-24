use super::conversions::*;
use super::types::*;
use super::ws_client::PhoenixWsClient;
use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use perps_core::{
    execute_with_retry, FullOrderbookAdapter, FundingRate, IPerps, Kline, Market, MarketStats,
    MultiResolutionOrderbook, OpenInterest, Orderbook, RateLimiter, RetryConfig, Ticker, Trade,
    WsOrderbookConfig, WsOrderbookManager,
};
use serde::de::DeserializeOwned;
use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

const BASE_URL: &str = "https://perp-api.phoenix.trade/v1";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const STATS_TTL: Duration = Duration::from_secs(5);
/// Refreshing only picks up new and closed markets.
const MARKETS_TTL: Duration = Duration::from_secs(600);
/// Maximum for `/candles_v2` and `/funding/{symbol}/rates`.
const MAX_PAGE: u32 = 10_000;
/// Maximum for `/trades/{symbol}/fills`.
const MAX_FILLS: u32 = 1000;
/// `/funding/{symbol}/rates` accepts at most a year, which is less than one page of hours.
const MAX_FUNDING_RANGE: chrono::Duration = chrono::Duration::days(365);
/// Rows returned by history methods when neither a start time nor a limit is given.
const DEFAULT_ROWS: u32 = 1000;

/// Holds the last response for a while. The lock is held across the fetch, so concurrent
/// callers wait for one request instead of each sending their own.
struct Cached<T> {
    ttl: Duration,
    value: Mutex<Option<(Instant, Arc<T>)>>,
}

impl<T> Cached<T> {
    fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            value: Mutex::new(None),
        }
    }

    async fn get(&self, fetch: impl Future<Output = Result<T>>) -> Result<Arc<T>> {
        let mut cache = self.value.lock().await;
        if let Some((fetched_at, value)) = cache.as_ref() {
            if fetched_at.elapsed() < self.ttl {
                return Ok(value.clone());
            }
        }
        let value = Arc::new(fetch.await?);
        *cache = Some((Instant::now(), value.clone()));
        Ok(value)
    }
}

/// Client for the Phoenix perpetuals exchange on Solana (public market data only).
///
/// Symbol format: Phoenix uses bare names, so global `"BTC"` is `"BTC"`.
///
/// REST allows only about one request per second, so requests are shared: one returns prices,
/// funding and open interest of all markets. Orderbooks come from the WebSocket, whether or not
/// `ENABLE_ORDERBOOK_STREAMING` is set, with the equally complete REST book as the fallback.
pub struct PhoenixClient {
    http: reqwest::Client,
    rate_limiter: RateLimiter,
    /// Active markets, keyed by Phoenix name.
    markets: Cached<HashMap<String, MarketInfo>>,
    /// Keyed by Phoenix name. Lacks new markets that have no price yet.
    stats: Cached<HashMap<String, MarketState>>,
    orderbooks: WsOrderbookManager,
}

impl PhoenixClient {
    /// Does no I/O: the first orderbook read or `prewarm_streams` opens the WebSocket.
    pub fn new() -> Self {
        Self {
            http: reqwest::Client::new(),
            rate_limiter: RateLimiter::phoenix(),
            markets: Cached::new(MARKETS_TTL),
            stats: Cached::new(STATS_TTL),
            orderbooks: WsOrderbookManager::new(
                Arc::new(FullOrderbookAdapter(Arc::new(PhoenixWsClient::new()))),
                WsOrderbookConfig {
                    max_symbols_per_connection: 200,
                    // Books are only sent on change, so an old one is still current while its
                    // connection is alive, which the WS client checks. The longest silence seen
                    // was 52s.
                    staleness_threshold: Duration::from_secs(120),
                    wait_timeout: Duration::from_secs(10),
                    // Counts book updates only, so it must also outlast a quiet market.
                    inactivity_timeout: Duration::from_secs(120),
                    ..Default::default()
                },
                vec![],
            ),
        }
    }

    async fn get<T: DeserializeOwned>(&self, path: &str, query: &[(&str, String)]) -> Result<T> {
        let body = execute_with_retry(&RetryConfig::default(), || {
            self.rate_limiter.execute(|| async {
                tracing::trace!(path, ?query, "Phoenix GET");
                let response = self
                    .http
                    .get(format!("{BASE_URL}{path}"))
                    .query(query)
                    .timeout(REQUEST_TIMEOUT)
                    .send()
                    .await
                    .with_context(|| format!("Phoenix request to {path} failed"))?;
                let status = response.status();
                let body = response.text().await?;
                if !status.is_success() {
                    // `execute_with_retry` recognises rate limiting by the "429" in this text.
                    bail!(
                        "Phoenix API returned HTTP {status} for {path}: {}",
                        body.trim()
                    );
                }
                Ok(body)
            })
        })
        .await?;
        serde_json::from_str(&body)
            .with_context(|| format!("unexpected Phoenix response from {path}"))
    }

    async fn markets(&self) -> Result<Arc<HashMap<String, MarketInfo>>> {
        self.markets
            .get(async {
                let markets: Vec<MarketInfo> = self.get("/view/exchange/markets", &[]).await?;
                Ok(markets
                    .into_iter()
                    .filter(|m| m.market_status == "active")
                    .map(|m| (m.symbol.clone(), m))
                    .collect())
            })
            .await
    }

    async fn stats(&self) -> Result<Arc<HashMap<String, MarketState>>> {
        self.stats
            .get(async {
                let response: StatsResponse = self.get("/markets/stats/latest", &[]).await?;
                Ok(response
                    .markets
                    .into_iter()
                    .map(|s| (s.symbol.clone(), s))
                    .collect())
            })
            .await
    }

    /// Runs `convert` on the current state of one market.
    async fn with_state<T>(
        &self,
        symbol: &str,
        convert: impl FnOnce(&MarketState) -> Result<T>,
    ) -> Result<T> {
        let market = phoenix_parse_symbol(symbol);
        let stats = self.stats().await?;
        let state = stats
            .get(&market)
            .with_context(|| format!("no Phoenix market data for {market}"))?;
        convert(state)
    }

    async fn orderbook(&self, symbol: &str, depth: u32) -> Result<Orderbook> {
        // Checked first, so an unknown symbol fails at once instead of timing out.
        let market = phoenix_parse_symbol(symbol);
        if !self.markets().await?.contains_key(&market) {
            bail!("market {market} is not trading on Phoenix");
        }
        let depth = depth.max(1);
        let global = phoenix_normalize_symbol(&market);
        match self.orderbooks.wait_for_orderbook(&global, depth).await {
            Ok(books) => {
                let book = books.orderbooks.into_iter().next();
                book.with_context(|| format!("empty Phoenix orderbook for {market}"))
            }
            Err(error) => {
                tracing::warn!(
                    market,
                    "Phoenix: no live WS orderbook, using REST: {error:#}"
                );
                let book: BookData = self.get(&format!("/view/orderbook/{market}"), &[]).await?;
                let mut book = to_orderbook(book)?;
                book.bids.truncate(depth as usize);
                book.asks.truncate(depth as usize);
                Ok(book)
            }
        }
    }
}

impl Default for PhoenixClient {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl IPerps for PhoenixClient {
    async fn prewarm_streams(&self, symbols: &[String]) -> Result<()> {
        let symbols = symbols
            .iter()
            .map(|s| phoenix_normalize_symbol(&phoenix_parse_symbol(s)))
            .collect();
        self.orderbooks.prewarm(symbols).await
    }

    fn get_name(&self) -> &str {
        "phoenix"
    }

    fn parse_symbol(&self, symbol: &str) -> String {
        phoenix_parse_symbol(symbol)
    }

    fn normalize_symbol(&self, exchange_symbol: &str) -> String {
        phoenix_normalize_symbol(exchange_symbol)
    }

    async fn get_markets(&self) -> Result<Vec<Market>> {
        Ok(self.markets().await?.values().map(to_market).collect())
    }

    async fn get_market(&self, symbol: &str) -> Result<Market> {
        let market = phoenix_parse_symbol(symbol);
        self.markets()
            .await?
            .get(&market)
            .map(to_market)
            .with_context(|| format!("market {market} is not trading on Phoenix"))
    }

    async fn get_ticker(&self, symbol: &str) -> Result<Ticker> {
        let book = self.orderbook(symbol, 1).await?;
        self.with_state(symbol, |s| to_ticker(s, Some(&book))).await
    }

    /// Bid and ask are zero here: they would need the orderbook of every market.
    async fn get_all_tickers(&self) -> Result<Vec<Ticker>> {
        let stats = self.stats().await?;
        stats.values().map(|s| to_ticker(s, None)).collect()
    }

    async fn get_orderbook(&self, symbol: &str, depth: u32) -> Result<MultiResolutionOrderbook> {
        Ok(MultiResolutionOrderbook::from_single(
            self.orderbook(symbol, depth).await?,
        ))
    }

    async fn get_funding_rate(&self, symbol: &str) -> Result<FundingRate> {
        self.with_state(symbol, to_funding_rate).await
    }

    /// Returns hourly rates oldest first. Without `start_time`, returns the latest `limit`
    /// rates.
    async fn get_funding_rate_history(
        &self,
        symbol: &str,
        start_time: Option<DateTime<Utc>>,
        end_time: Option<DateTime<Utc>>,
        limit: Option<u32>,
    ) -> Result<Vec<FundingRate>> {
        let market = phoenix_parse_symbol(symbol);
        let symbol = phoenix_normalize_symbol(&market);
        let path = format!("/funding/{market}/rates");

        let end = end_time.unwrap_or_else(Utc::now);
        let start = start_time
            .unwrap_or_else(|| end - chrono::Duration::hours(limit.unwrap_or(DEFAULT_ROWS).into()));
        let mut rates = Vec::new();
        let mut from = start;
        while from < end {
            let to = end.min(from + MAX_FUNDING_RANGE);
            let query = [
                ("startTime", from.timestamp_millis().to_string()),
                ("endTime", to.timestamp_millis().to_string()),
                ("limit", MAX_PAGE.to_string()),
            ];
            let page: FundingHistory = self.get(&path, &query).await?;
            for entry in &page.rates {
                let rate = history_to_funding_rate(entry, &symbol)?;
                // Ranges share their boundary, so an hour there must not count twice.
                if rate.funding_time >= from && (rate.funding_time < to || to == end) {
                    rates.push(rate);
                }
            }
            if start_time.is_some() && limit.is_some_and(|l| rates.len() >= l as usize) {
                break;
            }
            from = to;
        }
        apply_limit(&mut rates, limit, start_time.is_some());
        Ok(rates)
    }

    async fn get_open_interest(&self, symbol: &str) -> Result<OpenInterest> {
        self.with_state(symbol, to_open_interest).await
    }

    /// Returns candles oldest first, including the one in progress. Without `start_time`,
    /// returns the latest `limit` candles.
    ///
    /// Candles from before the exchange opened (November 2025) exist but have zero volume.
    async fn get_klines(
        &self,
        symbol: &str,
        interval: &str,
        start_time: Option<DateTime<Utc>>,
        end_time: Option<DateTime<Utc>>,
        limit: Option<u32>,
    ) -> Result<Vec<Kline>> {
        let duration = interval_duration(interval)?;
        let market = phoenix_parse_symbol(symbol);
        let symbol = phoenix_normalize_symbol(&market);
        let path = format!("/candles_v2/{market}");

        let end = end_time.unwrap_or_else(Utc::now);
        let start =
            start_time.unwrap_or_else(|| end - duration * limit.unwrap_or(DEFAULT_ROWS) as i32);
        let page_size = limit.unwrap_or(MAX_PAGE).clamp(1, MAX_PAGE);
        let mut query = vec![
            ("timeframe", interval.to_string()),
            ("from", start.timestamp_millis().to_string()),
            ("to", end.timestamp_millis().to_string()),
            ("limit", page_size.to_string()),
        ];
        let mut klines = Vec::new();
        loop {
            let page: CandlePage = self.get(&path, &query).await?;
            for candle in &page.bars {
                klines.push(to_kline(candle, &symbol, interval)?);
            }
            // Pages run oldest to newest, so with a start time the first ones are enough.
            if start_time.is_some() && limit.is_some_and(|l| klines.len() >= l as usize) {
                break;
            }
            match page.page.next_cursor {
                // The cursor holds the other parameters and must be sent without them.
                Some(cursor) => query = vec![("cursor", cursor)],
                None => break,
            }
        }
        apply_limit(&mut klines, limit, start_time.is_some());
        Ok(klines)
    }

    /// Returns at most the latest 1000 trades, newest first.
    async fn get_recent_trades(&self, symbol: &str, limit: u32) -> Result<Vec<Trade>> {
        let path = format!("/trades/{}/fills", phoenix_parse_symbol(symbol));
        let query = [("limit", limit.clamp(1, MAX_FILLS).to_string())];
        let fills: FillsResponse = self.get(&path, &query).await?;
        Ok(fills.data.into_iter().map(to_trade).collect())
    }

    async fn get_market_stats(&self, symbol: &str) -> Result<MarketStats> {
        self.with_state(symbol, to_market_stats).await
    }

    async fn get_all_market_stats(&self) -> Result<Vec<MarketStats>> {
        self.stats().await?.values().map(to_market_stats).collect()
    }

    async fn is_supported(&self, symbol: &str) -> Result<bool> {
        let markets = self.markets().await?;
        Ok(markets.contains_key(&phoenix_parse_symbol(symbol)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Without a streamed book in time, the REST book is returned.
    #[tokio::test]
    #[ignore = "calls the live API"]
    async fn test_orderbook_falls_back_to_rest() {
        let mut client = PhoenixClient::new();
        client.orderbooks = WsOrderbookManager::new(
            Arc::new(FullOrderbookAdapter(Arc::new(PhoenixWsClient::new()))),
            WsOrderbookConfig {
                wait_timeout: Duration::ZERO,
                ..Default::default()
            },
            vec![],
        );
        let book = client.orderbook("BTC", 5).await.unwrap();
        assert_eq!((book.symbol.as_str(), book.size()), ("BTC", (5, 5)));
        assert!(book.bids[0].price < book.asks[0].price);
    }
}
