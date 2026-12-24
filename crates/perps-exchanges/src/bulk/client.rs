use super::conversions::*;
use super::types::*;
use super::ws_client::BulkWsClient;
use crate::cache::SymbolsCache;
use anyhow::{anyhow, bail, Context, Result};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use futures::future::join_all;
use perps_core::{
    execute_with_retry, FullOrderbookAdapter, FundingRate, IPerps, Kline, Market, MarketStats,
    MultiResolutionOrderbook, OpenInterest, Orderbook, RateLimiter, RetryConfig, Ticker, Trade,
    WsOrderbookManager,
};
use serde::de::DeserializeOwned;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::RwLock;

const BASE_URL: &str = "https://mainnet-api1.bulk.trade/api/v1";
/// Historical funding rates are served only by this separate host.
const PORTFOLIO_URL: &str = "https://portfolio-api.bulk.trade/v1";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const RESPONSE_CACHE_TTL: Duration = Duration::from_secs(5);
/// With a `startTime`, `/klines` returns at most this many rows, oldest first (measured).
const MAX_KLINES_PER_REQUEST: u32 = 5000;
const MAX_FUNDING_PAGE: u32 = 10_000;

/// Client for the BULK perpetuals exchange (public market data only).
///
/// Symbol format: global `"BTC"` <-> Bulk `"BTC-USD"`.
///
/// The public limit is only 5 requests/second per IP and there is no all-tickers endpoint, so
/// `/ticker` and `/l2book` responses are cached briefly: price, funding, open interest and
/// stats all come from one `/ticker` call, and the ticker's bid/ask shares the orderbook call.
pub struct BulkClient {
    http: reqwest::Client,
    symbols_cache: SymbolsCache,
    rate_limiter: Arc<RateLimiter>,
    /// URL -> (fetched at, raw JSON body). Only per-symbol "current state" URLs go in here,
    /// which keeps it bounded; time-ranged queries would grow it forever.
    response_cache: RwLock<HashMap<String, (Instant, String)>>,
    /// Present when `ENABLE_ORDERBOOK_STREAMING=true` and `DATABASE_URL` is set. Orderbooks
    /// then come from the WebSocket for prewarmed symbols, with REST as the fallback.
    orderbook_manager: Option<WsOrderbookManager>,
}

impl BulkClient {
    pub fn new() -> Self {
        let streaming = std::env::var("DATABASE_URL").is_ok()
            && std::env::var("ENABLE_ORDERBOOK_STREAMING")
                .is_ok_and(|v| v.eq_ignore_ascii_case("true"));
        let orderbook_manager = streaming.then(|| {
            tracing::info!("BulkClient: WebSocket orderbook streaming enabled");
            WsOrderbookManager::new(
                Arc::new(FullOrderbookAdapter(Arc::new(BulkWsClient::new()))),
                Default::default(),
                vec![],
            )
        });
        Self {
            http: reqwest::Client::new(),
            symbols_cache: SymbolsCache::new(),
            rate_limiter: Arc::new(RateLimiter::bulk()),
            response_cache: RwLock::new(HashMap::new()),
            orderbook_manager,
        }
    }

    async fn fetch_raw(&self, url: &str, query: &[(&str, String)]) -> Result<String> {
        execute_with_retry(&RetryConfig::default(), || {
            self.rate_limiter.execute(|| async {
                tracing::trace!(url, ?query, "Bulk GET");
                let response = self
                    .http
                    .get(url)
                    .query(query)
                    .timeout(REQUEST_TIMEOUT)
                    .send()
                    .await
                    .with_context(|| format!("Bulk request to {url} failed"))?;
                let status = response.status();
                if !status.is_success() {
                    // `execute_with_retry` recognises rate limiting by the "429" in this text.
                    bail!("Bulk API returned HTTP {status} for {url}");
                }
                Ok(response.text().await?)
            })
        })
        .await
    }

    async fn get<T: DeserializeOwned>(&self, url: &str, query: &[(&str, String)]) -> Result<T> {
        let body = self.fetch_raw(url, query).await?;
        serde_json::from_str(&body).with_context(|| format!("unexpected Bulk response from {url}"))
    }

    /// GET through the response cache. `url` is the cache key, so it must include the query.
    async fn get_cached<T: DeserializeOwned>(&self, url: String) -> Result<T> {
        let parse = |body: &str| {
            serde_json::from_str(body)
                .with_context(|| format!("unexpected Bulk response from {url}"))
        };
        if let Some((fetched_at, body)) = self.response_cache.read().await.get(&url) {
            if fetched_at.elapsed() < RESPONSE_CACHE_TTL {
                return parse(body);
            }
        }
        let body = self.fetch_raw(&url, &[]).await?;
        let parsed = parse(&body)?;
        self.response_cache
            .write()
            .await
            .insert(url.clone(), (Instant::now(), body));
        Ok(parsed)
    }

    async fn fetch_ticker(&self, symbol: &str) -> Result<TickerData> {
        let bulk_symbol = bulk_parse_symbol(symbol);
        self.get_cached(format!("{BASE_URL}/ticker/{bulk_symbol}"))
            .await
            .with_context(|| format!("failed to fetch Bulk ticker for {bulk_symbol}"))
    }

    /// Always requests the full book, so every caller shares one cache entry per symbol.
    async fn fetch_orderbook(&self, symbol: &str) -> Result<Orderbook> {
        let bulk_symbol = bulk_parse_symbol(symbol);
        let book = self
            .get_cached(format!("{BASE_URL}/l2book?type=l2book&coin={bulk_symbol}"))
            .await
            .with_context(|| format!("failed to fetch Bulk orderbook for {bulk_symbol}"))?;
        Ok(to_orderbook(book))
    }

    async fn orderbook(&self, symbol: &str, depth: u32) -> Result<Orderbook> {
        let depth = depth.max(1);
        if let Some(manager) = &self.orderbook_manager {
            return manager
                .get_orderbook(&bulk_normalize_symbol(symbol), depth, || async {
                    tracing::debug!(symbol, "Bulk: no live WS orderbook, using REST");
                    Ok((self.fetch_orderbook_to_depth(symbol, depth).await?, 0))
                })
                .await;
        }
        self.fetch_orderbook_to_depth(symbol, depth).await
    }

    async fn fetch_orderbook_to_depth(&self, symbol: &str, depth: u32) -> Result<Orderbook> {
        let mut book = self.fetch_orderbook(symbol).await?;
        book.bids.truncate(depth as usize);
        book.asks.truncate(depth as usize);
        Ok(book)
    }

    /// Runs `fetch` for every live market. Failures are logged and skipped, so one bad market
    /// does not hide the rest.
    async fn for_all_markets<'a, T, F, Fut>(&'a self, fetch: F) -> Result<Vec<T>>
    where
        F: Fn(String) -> Fut,
        Fut: std::future::Future<Output = Result<T>> + 'a,
    {
        let markets = self.get_markets().await?;
        let results = join_all(markets.into_iter().map(|m| fetch(m.symbol))).await;
        Ok(results
            .into_iter()
            .filter_map(|r| {
                r.map_err(|e| tracing::warn!("Bulk: skipping market: {e:#}"))
                    .ok()
            })
            .collect())
    }
}

impl Default for BulkClient {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl IPerps for BulkClient {
    async fn prewarm_streams(&self, symbols: &[String]) -> Result<()> {
        if let Some(manager) = &self.orderbook_manager {
            manager
                .prewarm(symbols.iter().map(|s| bulk_normalize_symbol(s)).collect())
                .await?;
        }
        Ok(())
    }

    fn get_name(&self) -> &str {
        "bulk"
    }

    fn parse_symbol(&self, symbol: &str) -> String {
        bulk_parse_symbol(symbol)
    }

    fn normalize_symbol(&self, exchange_symbol: &str) -> String {
        bulk_normalize_symbol(exchange_symbol)
    }

    async fn get_markets(&self) -> Result<Vec<Market>> {
        let infos: Vec<MarketInfo> = self.get(&format!("{BASE_URL}/exchangeInfo"), &[]).await?;
        Ok(to_markets(&infos))
    }

    async fn get_market(&self, symbol: &str) -> Result<Market> {
        let bulk_symbol = bulk_parse_symbol(symbol);
        self.get_markets()
            .await?
            .into_iter()
            .find(|m| m.contract == bulk_symbol)
            .ok_or_else(|| anyhow!("market {bulk_symbol} is not trading on Bulk"))
    }

    async fn get_ticker(&self, symbol: &str) -> Result<Ticker> {
        let (ticker, book) =
            tokio::try_join!(self.fetch_ticker(symbol), self.orderbook(symbol, 1))?;
        Ok(to_ticker(&ticker, Some(&book)))
    }

    async fn get_all_tickers(&self) -> Result<Vec<Ticker>> {
        self.for_all_markets(|symbol| async move { self.get_ticker(&symbol).await })
            .await
    }

    async fn get_orderbook(&self, symbol: &str, depth: u32) -> Result<MultiResolutionOrderbook> {
        Ok(MultiResolutionOrderbook::from_single(
            self.orderbook(symbol, depth).await?,
        ))
    }

    async fn get_funding_rate(&self, symbol: &str) -> Result<FundingRate> {
        Ok(to_funding_rate(&self.fetch_ticker(symbol).await?))
    }

    /// Returns rates oldest first. Without `start_time`, returns the latest `limit` rates.
    async fn get_funding_rate_history(
        &self,
        symbol: &str,
        start_time: Option<DateTime<Utc>>,
        end_time: Option<DateTime<Utc>>,
        limit: Option<u32>,
    ) -> Result<Vec<FundingRate>> {
        let bulk_symbol = bulk_parse_symbol(symbol);
        let symbol = bulk_normalize_symbol(&bulk_symbol);
        let url = format!("{PORTFOLIO_URL}/markets/{bulk_symbol}/funding-rates");
        let rfc3339 = |t: DateTime<Utc>| t.to_rfc3339_opts(SecondsFormat::Micros, true);

        // The API pages from the oldest rate, so "latest N" needs a start: rates are hourly.
        let from = start_time.or_else(|| {
            limit.map(|l| end_time.unwrap_or_else(Utc::now) - ChronoDuration::hours(l.into()))
        });
        let mut query = vec![(
            "limit",
            limit
                .unwrap_or(MAX_FUNDING_PAGE)
                .clamp(1, MAX_FUNDING_PAGE)
                .to_string(),
        )];
        query.extend(from.map(|t| ("from", rfc3339(t))));
        query.extend(end_time.map(|t| ("to", rfc3339(t))));

        let mut rates = Vec::new();
        let mut after: Option<String> = None;
        loop {
            let mut page_query = query.clone();
            page_query.extend(after.take().map(|cursor| ("after", cursor)));
            let page: FundingHistoryPage = self.get(&url, &page_query).await?;
            rates.extend(
                page.rates
                    .iter()
                    .map(|entry| history_to_funding_rate(entry, &symbol)),
            );
            let done = limit.is_some_and(|l| rates.len() >= l as usize) || page.rates.is_empty();
            match page.next_after {
                Some(cursor) if !done => after = Some(cursor),
                _ => break,
            }
        }
        apply_limit(&mut rates, limit, start_time.is_some());
        Ok(rates)
    }

    async fn get_open_interest(&self, symbol: &str) -> Result<OpenInterest> {
        Ok(to_open_interest(&self.fetch_ticker(symbol).await?))
    }

    /// Returns candles oldest first. Without `start_time`, returns the latest `limit` candles.
    async fn get_klines(
        &self,
        symbol: &str,
        interval: &str,
        start_time: Option<DateTime<Utc>>,
        end_time: Option<DateTime<Utc>>,
        limit: Option<u32>,
    ) -> Result<Vec<Kline>> {
        let duration = interval_duration(interval)?;
        let bulk_symbol = bulk_parse_symbol(symbol);
        let symbol = bulk_normalize_symbol(&bulk_symbol);

        // `/klines` has no limit parameter and returns up to 20000 rows without a start time,
        // so derive one. The candle still in progress is never returned, so reach back one extra.
        // Past the per-request cap this would drop the newest rows, so send no start then.
        let from = start_time.or_else(|| {
            limit
                .filter(|l| *l < MAX_KLINES_PER_REQUEST)
                .map(|l| end_time.unwrap_or_else(Utc::now) - duration * (l as i32 + 1))
        });
        let mut query = vec![("symbol", bulk_symbol), ("interval", interval.to_string())];
        query.extend(from.map(|t| ("startTime", t.timestamp_millis().to_string())));
        query.extend(end_time.map(|t| ("endTime", t.timestamp_millis().to_string())));

        let mut rows: Vec<KlineData> = self.get(&format!("{BASE_URL}/klines"), &query).await?;
        apply_limit(&mut rows, limit, start_time.is_some());
        rows.iter()
            .map(|k| to_kline(k, &symbol, interval))
            .collect()
    }

    async fn get_recent_trades(&self, _symbol: &str, _limit: u32) -> Result<Vec<Trade>> {
        bail!("Bulk does not provide a REST trades endpoint; use WebSocket streaming (`stream --exchange bulk`) instead")
    }

    async fn get_market_stats(&self, symbol: &str) -> Result<MarketStats> {
        Ok(to_market_stats(&self.fetch_ticker(symbol).await?))
    }

    async fn get_all_market_stats(&self) -> Result<Vec<MarketStats>> {
        self.for_all_markets(|symbol| async move { self.get_market_stats(&symbol).await })
            .await
    }

    async fn is_supported(&self, symbol: &str) -> Result<bool> {
        self.symbols_cache
            .get_or_init(|| async {
                let markets = self.get_markets().await?;
                Ok(markets.into_iter().map(|m| m.contract).collect())
            })
            .await?;
        Ok(self
            .symbols_cache
            .contains(&bulk_parse_symbol(symbol))
            .await)
    }
}
