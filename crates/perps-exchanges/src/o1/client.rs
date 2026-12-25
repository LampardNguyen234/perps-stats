use super::conversions::*;
use super::types::*;
use crate::cache::SymbolsCache;
use anyhow::{Context, Result};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use perps_core::{
    execute_with_retry, FullOrderbookAdapter, FundingRate, IPerps, IPerpsStream, Kline, Market,
    MarketStats, MultiResolutionOrderbook, OpenInterest, RateLimiter, RetryConfig, Ticker, Trade,
    WsOrderbookConfig, WsOrderbookManager,
};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::RwLock;

const BASE_URL: &str = "https://zo-mainnet.n1.xyz";
const STATS_CACHE_TTL: Duration = Duration::from_secs(5);
const ORDERBOOK_CACHE_TTL: Duration = Duration::from_secs(5);
const MARKETS_CACHE_TTL: Duration = Duration::from_secs(300);

/// Process-wide push-based orderbook cache (see `perps_core::WsOrderbookManager`), enabled
/// only when `DATABASE_URL` is set and `ENABLE_ORDERBOOK_STREAMING=true` - same convention as
/// every other client that offers this (`edgex`, `binance`, `aster`, `kucoin`, `extended`).
/// `None` otherwise, in which case `get_orderbook` always uses the plain REST path below.
///
/// Named `WS_ORDERBOOK_CACHE` (not `ORDERBOOK_CACHE`) to avoid confusion with this file's
/// existing per-market_id `ResponseCache<NordOrderbookInfo>` TTL cache, which this is
/// unrelated to and layered in front of (a push-cache hit skips REST/`ResponseCache`
/// entirely).
static WS_ORDERBOOK_CACHE: OnceLock<Option<Arc<WsOrderbookManager>>> = OnceLock::new();

fn ws_orderbook_cache() -> Option<Arc<WsOrderbookManager>> {
    WS_ORDERBOOK_CACHE
        .get_or_init(|| {
            let enabled = std::env::var("DATABASE_URL").is_ok()
                && std::env::var("ENABLE_ORDERBOOK_STREAMING")
                    .map(|v| v.eq_ignore_ascii_case("true"))
                    .unwrap_or(false);
            if !enabled {
                tracing::debug!("01: orderbook push-cache disabled, using REST-only mode");
                return None;
            }
            tracing::info!("01: orderbook push-cache enabled (WebSocket-backed)");
            let ws: Arc<dyn IPerpsStream> = Arc::new(super::ws_client::O1WsClient::new());
            Some(Arc::new(WsOrderbookManager::new(
                Arc::new(FullOrderbookAdapter(ws)),
                WsOrderbookConfig::default(),
                vec![],
            )))
        })
        .clone()
}

// ---------------------------------------------------------------------------
// ResponseCache<T> — generic TTL cache keyed by market_id (u32)
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct CacheEntry<T: Clone> {
    data: T,
    fetched_at: Instant,
}

#[derive(Debug)]
struct ResponseCache<T: Clone> {
    entries: RwLock<HashMap<u32, CacheEntry<T>>>,
    ttl: Duration,
}

impl<T: Clone> ResponseCache<T> {
    fn new(ttl: Duration) -> Self {
        Self {
            entries: RwLock::new(HashMap::new()),
            ttl,
        }
    }

    async fn get(&self, key: u32) -> Option<T> {
        let entries = self.entries.read().await;
        entries.get(&key).and_then(|entry| {
            if entry.fetched_at.elapsed() < self.ttl {
                Some(entry.data.clone())
            } else {
                None
            }
        })
    }

    async fn set(&self, key: u32, data: T) {
        let mut entries = self.entries.write().await;
        entries.insert(
            key,
            CacheEntry {
                data,
                fetched_at: Instant::now(),
            },
        );
    }
}

// ---------------------------------------------------------------------------
// MarketEntry — lightweight cached market metadata
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
#[allow(dead_code)]
struct MarketEntry {
    market_id: u32,
    symbol: String,        // API symbol e.g. "BTCUSD"
    global_symbol: String, // Global symbol e.g. "BTC"
}

// ---------------------------------------------------------------------------
// MarketsData — full cached market data with TTL
// ---------------------------------------------------------------------------

struct MarketsData {
    entries: HashMap<String, MarketEntry>, // keyed by API symbol "BTCUSD"
    raw_markets: Vec<NordMarketInfo>,      // raw market info for conversion
    fetched_at: Instant,
}

// ---------------------------------------------------------------------------
// O1Client — 01.xyz (Nord) exchange REST client
// ---------------------------------------------------------------------------

/// 01.xyz (Nord) exchange REST client for perpetual futures market data.
///
/// Implements the [`IPerps`] trait for the Nord perpetual futures DEX on Solana.
/// All endpoints use GET requests against the Nord mainnet API.
///
/// Rate limit: 20 requests per second (conservative estimate).
#[derive(Clone)]
pub struct O1Client {
    http: reqwest::Client,
    base_url: String,
    symbols_cache: SymbolsCache,
    markets: Arc<RwLock<Option<MarketsData>>>,
    stats_cache: Arc<ResponseCache<NordMarketStats>>,
    orderbook_cache: Arc<ResponseCache<NordOrderbookInfo>>,
    rate_limiter: Arc<RateLimiter>,
}

impl O1Client {
    /// Create a new O1Client with default configuration.
    ///
    /// # Returns
    /// A new O1Client instance ready to make API requests.
    pub fn new() -> Self {
        Self {
            http: reqwest::Client::new(),
            base_url: BASE_URL.to_string(),
            symbols_cache: SymbolsCache::new(),
            markets: Arc::new(RwLock::new(None)),
            stats_cache: Arc::new(ResponseCache::new(STATS_CACHE_TTL)),
            orderbook_cache: Arc::new(ResponseCache::new(ORDERBOOK_CACHE_TTL)),
            rate_limiter: Arc::new(RateLimiter::o1()),
        }
    }

    async fn ensure_cache_initialized(&self) -> Result<()> {
        self.symbols_cache
            .get_or_init(|| async {
                self.ensure_markets().await?;
                let guard = self.markets.read().await;
                let data = guard
                    .as_ref()
                    .context("markets not initialized after ensure_markets")?;
                let symbols: std::collections::HashSet<String> = data
                    .entries
                    .iter()
                    .map(|(e, _)| self.parse_symbol(e))
                    .collect();
                tracing::debug!("Cached {} o1 instruments", symbols.len());
                Ok(symbols)
            })
            .await
    }

    /// Convert a global symbol to the Nord API symbol format (idempotent).
    ///
    /// - `"BTC"` -> `"BTCUSD"`
    /// - `"BTCUSD"` -> `"BTCUSD"` (already in correct format)
    fn to_api_symbol(&self, symbol: &str) -> String {
        let upper = symbol.to_uppercase();
        if upper.ends_with("USD") {
            upper
        } else {
            format!("{}USD", upper)
        }
    }

    /// Convert a Nord API symbol back to a global symbol.
    ///
    /// - `"BTCUSD"` -> `"BTC"`
    /// - `"ETHUSD"` -> `"ETH"`
    fn denormalize_symbol(api_symbol: &str) -> String {
        api_symbol
            .strip_suffix("USD")
            .unwrap_or(api_symbol)
            .to_string()
    }

    /// Make a rate-limited GET request with retry logic.
    ///
    /// `pub(crate)` so `O1WsClient` can fetch an uncached, fresh orderbook snapshot to seed
    /// its local book (the 5s TTL `orderbook_cache` would risk seeding from a snapshot
    /// already older than the first WS delta).
    pub(crate) async fn get_request<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
    ) -> Result<T> {
        let config = RetryConfig::default();
        let url = format!("{}{}", self.base_url, path);
        let client = self.http.clone();
        let rate_limiter = self.rate_limiter.clone();

        execute_with_retry(&config, || {
            let url = url.clone();
            let client = client.clone();
            let rate_limiter = rate_limiter.clone();
            async move {
                rate_limiter
                    .execute(|| {
                        let url = url.clone();
                        let client = client.clone();
                        async move {
                            tracing::trace!("01 GET request: {}", url);
                            let response = client.get(&url).send().await?;

                            if !response.status().is_success() {
                                let status = response.status();
                                let text = response
                                    .text()
                                    .await
                                    .unwrap_or_else(|_| "Unable to read response body".to_string());
                                return Err(anyhow::anyhow!("HTTP {}: {}", status, text));
                            }

                            let data = response.json::<T>().await?;
                            Ok(data)
                        }
                    })
                    .await
            }
        })
        .await
    }

    /// Ensure markets data is loaded and fresh. If stale or absent, re-fetch from API.
    async fn ensure_markets(&self) -> Result<()> {
        {
            let guard = self.markets.read().await;
            if let Some(ref data) = *guard {
                if data.fetched_at.elapsed() < MARKETS_CACHE_TTL {
                    return Ok(());
                }
            }
        }

        // Held across the refresh so concurrent callers wait for it instead of each
        // repeating its requests.
        let mut guard = self.markets.write().await;
        if let Some(ref data) = *guard {
            if data.fetched_at.elapsed() < MARKETS_CACHE_TTL {
                return Ok(());
            }
        }

        tracing::debug!("Fetching 01 markets info");
        let info: NordMarketsInfo = self.get_request("/info").await?;

        // Only markets with a CLOB expose a public orderbook (`/market/{id}/orderbook`);
        // "rfq" markets 404 on it. Since orderbook/liquidity data is core to this
        // project, RFQ-mode markets are filtered out entirely rather than exposed
        // as tickers with no book.
        let clob_markets = info.markets.into_iter().filter(|m| m.clob != "none");

        // Frozen markets stay listed in `/info` with an empty book; only their stats say so.
        // If stats can't be fetched, keep the market: a failed request doesn't mean frozen.
        let clob_markets: Vec<NordMarketInfo> =
            futures::future::join_all(clob_markets.map(|m| async move {
                match self.fetch_market_stats_cached(m.market_id).await {
                    Ok(stats) if stats.frozen == Some(true) => {
                        tracing::debug!("01: skipping frozen market {}", m.symbol);
                        None
                    }
                    Ok(_) => Some(m),
                    Err(e) => {
                        tracing::warn!("01: could not check if {} is frozen: {}", m.symbol, e);
                        Some(m)
                    }
                }
            }))
            .await
            .into_iter()
            .flatten()
            .collect();

        let mut entries = HashMap::new();
        let mut symbol_set = std::collections::HashSet::new();

        for m in &clob_markets {
            let global_symbol = self.normalize_symbol(&m.symbol);
            let entry = MarketEntry {
                market_id: m.market_id,
                symbol: m.symbol.clone(),
                global_symbol: global_symbol.clone(),
            };
            entries.insert(m.symbol.clone(), entry);
            symbol_set.insert(m.symbol.clone());
        }

        self.symbols_cache.initialize(symbol_set);

        *guard = Some(MarketsData {
            entries,
            raw_markets: clob_markets,
            fetched_at: Instant::now(),
        });

        Ok(())
    }

    /// Resolve a symbol (global or API format) to its market_id.
    ///
    /// `pub(crate)` so `O1WsClient` can reuse the same cached market lookup rather than
    /// duplicating `ensure_markets`/the entries map.
    pub(crate) async fn resolve_market_id(&self, symbol: &str) -> Result<u32> {
        self.ensure_markets().await?;
        let api_symbol = self.parse_symbol(symbol);

        let guard = self.markets.read().await;
        let data = guard.as_ref().context("markets not initialized")?;

        data.entries
            .get(&api_symbol)
            .map(|e| e.market_id)
            .ok_or_else(|| {
                anyhow::anyhow!("Market not found for symbol: {} ({})", symbol, api_symbol)
            })
    }

    /// Fetch market stats for a given market_id, using the TTL cache.
    async fn fetch_market_stats_cached(&self, market_id: u32) -> Result<NordMarketStats> {
        if let Some(cached) = self.stats_cache.get(market_id).await {
            return Ok(cached);
        }

        let path = format!("/market/{}/stats", market_id);
        let stats: NordMarketStats = self.get_request(&path).await?;
        self.stats_cache.set(market_id, stats.clone()).await;
        Ok(stats)
    }

    /// Fetch orderbook for a given market_id, using the TTL cache.
    async fn fetch_orderbook_cached(&self, market_id: u32) -> Result<NordOrderbookInfo> {
        if let Some(cached) = self.orderbook_cache.get(market_id).await {
            return Ok(cached);
        }

        let path = format!("/market/{}/orderbook", market_id);
        let ob: NordOrderbookInfo = self.get_request(&path).await?;
        self.orderbook_cache.set(market_id, ob.clone()).await;
        Ok(ob)
    }
}

impl Default for O1Client {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl IPerps for O1Client {
    async fn prewarm_streams(&self, symbols: &[String]) -> Result<()> {
        if let Some(cache) = ws_orderbook_cache() {
            cache
                .prewarm(symbols.iter().map(|s| self.normalize_symbol(s)).collect())
                .await?;
        }
        Ok(())
    }

    fn get_name(&self) -> &str {
        "01"
    }

    fn parse_symbol(&self, symbol: &str) -> String {
        self.to_api_symbol(crate::symbol_aliases::resolve_alias("01", symbol))
    }

    fn normalize_symbol(&self, exchange_symbol: &str) -> String {
        // "BTCUSD" -> "BTC" -> unresolve alias
        let base = Self::denormalize_symbol(exchange_symbol);
        crate::symbol_aliases::unresolve_alias("01", &base).to_string()
    }

    async fn get_markets(&self) -> Result<Vec<Market>> {
        self.ensure_markets().await?;
        let guard = self.markets.read().await;
        let data = guard.as_ref().context("markets not initialized")?;

        Ok(data
            .raw_markets
            .iter()
            .map(|m| {
                let mut market = nord_market_to_market(m);
                market.symbol = self.normalize_symbol(&m.symbol);
                market
            })
            .collect())
    }

    async fn get_market(&self, symbol: &str) -> Result<Market> {
        self.ensure_markets().await?;
        let api_symbol = self.parse_symbol(symbol);

        let guard = self.markets.read().await;
        let data = guard.as_ref().context("markets not initialized")?;

        data.raw_markets
            .iter()
            .find(|m| m.symbol == api_symbol)
            .map(|m| {
                let mut market = nord_market_to_market(m);
                market.symbol = self.normalize_symbol(&m.symbol);
                market
            })
            .ok_or_else(|| anyhow::anyhow!("Market not found: {}", api_symbol))
    }

    async fn get_ticker(&self, symbol: &str) -> Result<Ticker> {
        let market_id = self.resolve_market_id(symbol).await?;
        let global_symbol = self.normalize_symbol(&self.parse_symbol(symbol));

        let stats = self.fetch_market_stats_cached(market_id).await?;
        let ob = self.fetch_orderbook_cached(market_id).await?;

        nord_stats_and_orderbook_to_ticker(&stats, &ob, global_symbol)
    }

    async fn get_all_tickers(&self) -> Result<Vec<Ticker>> {
        self.ensure_markets().await?;

        let market_entries: Vec<(u32, String)> = {
            let guard = self.markets.read().await;
            let data = guard.as_ref().context("markets not initialized")?;
            data.entries
                .values()
                .map(|e| (e.market_id, e.global_symbol.clone()))
                .collect()
        };

        let futures: Vec<_> = market_entries
            .into_iter()
            .map(|(market_id, global_symbol)| {
                let stats_cache = self.stats_cache.clone();
                let ob_cache = self.orderbook_cache.clone();
                let rate_limiter = self.rate_limiter.clone();
                let http = self.http.clone();
                let base_url = self.base_url.clone();

                async move {
                    // Fetch stats
                    let stats = if let Some(cached) = stats_cache.get(market_id).await {
                        cached
                    } else {
                        let url = format!("{}/market/{}/stats", base_url, market_id);
                        let config = RetryConfig::default();
                        let client = http.clone();
                        let rl = rate_limiter.clone();

                        let stats: NordMarketStats = execute_with_retry(&config, || {
                            let url = url.clone();
                            let client = client.clone();
                            let rl = rl.clone();
                            async move {
                                rl.execute(|| {
                                    let url = url.clone();
                                    let client = client.clone();
                                    async move {
                                        let resp = client.get(&url).send().await?;
                                        if !resp.status().is_success() {
                                            let status = resp.status();
                                            let text = resp.text().await.unwrap_or_default();
                                            return Err(anyhow::anyhow!(
                                                "HTTP {}: {}",
                                                status,
                                                text
                                            ));
                                        }
                                        Ok(resp.json().await?)
                                    }
                                })
                                .await
                            }
                        })
                        .await?;
                        stats_cache.set(market_id, stats.clone()).await;
                        stats
                    };

                    // Fetch orderbook
                    let ob = if let Some(cached) = ob_cache.get(market_id).await {
                        cached
                    } else {
                        let url = format!("{}/market/{}/orderbook", base_url, market_id);
                        let config = RetryConfig::default();
                        let client = http.clone();
                        let rl = rate_limiter.clone();

                        let ob: NordOrderbookInfo = execute_with_retry(&config, || {
                            let url = url.clone();
                            let client = client.clone();
                            let rl = rl.clone();
                            async move {
                                rl.execute(|| {
                                    let url = url.clone();
                                    let client = client.clone();
                                    async move {
                                        let resp = client.get(&url).send().await?;
                                        if !resp.status().is_success() {
                                            let status = resp.status();
                                            let text = resp.text().await.unwrap_or_default();
                                            return Err(anyhow::anyhow!(
                                                "HTTP {}: {}",
                                                status,
                                                text
                                            ));
                                        }
                                        Ok(resp.json().await?)
                                    }
                                })
                                .await
                            }
                        })
                        .await?;
                        ob_cache.set(market_id, ob.clone()).await;
                        ob
                    };

                    nord_stats_and_orderbook_to_ticker(&stats, &ob, global_symbol)
                }
            })
            .collect();

        let results = futures::future::join_all(futures).await;

        let mut tickers = Vec::new();
        for result in results {
            match result {
                Ok(ticker) => tickers.push(ticker),
                Err(e) => {
                    tracing::warn!("Failed to fetch ticker for 01 market: {}", e);
                }
            }
        }

        Ok(tickers)
    }

    async fn get_orderbook(&self, symbol: &str, depth: u32) -> Result<MultiResolutionOrderbook> {
        let global_symbol = self.normalize_symbol(&self.parse_symbol(symbol));

        if let Some(cache) = ws_orderbook_cache() {
            cache.subscribe(global_symbol.clone()).await?;
            if let Some(orderbook) = cache.get(&global_symbol, depth).await {
                return Ok(MultiResolutionOrderbook::from_single(orderbook));
            }
            tracing::debug!(
                "01: orderbook push-cache miss for {}, falling back to REST",
                global_symbol
            );
        }

        let market_id = self.resolve_market_id(symbol).await?;
        let ob = self.fetch_orderbook_cached(market_id).await?;
        let orderbook = nord_orderbook_to_orderbook(&ob, global_symbol.clone());
        let timestamp = orderbook.timestamp;

        Ok(MultiResolutionOrderbook {
            symbol: global_symbol,
            timestamp,
            orderbooks: vec![orderbook],
        })
    }

    async fn get_funding_rate(&self, symbol: &str) -> Result<FundingRate> {
        let market_id = self.resolve_market_id(symbol).await?;
        let global_symbol = self.normalize_symbol(&self.parse_symbol(symbol));

        let stats = self.fetch_market_stats_cached(market_id).await?;
        nord_stats_to_funding_rate(&stats, global_symbol)
    }

    async fn get_funding_rate_history(
        &self,
        symbol: &str,
        start_time: Option<DateTime<Utc>>,
        end_time: Option<DateTime<Utc>>,
        limit: Option<u32>,
    ) -> Result<Vec<FundingRate>> {
        // The hourly market history carries the funding rate. It has no time filter, only pages
        // from the newest entry backwards.
        const PAGE_SIZE: usize = 100;
        let market_id = self.resolve_market_id(symbol).await?;
        let global_symbol = self.normalize_symbol(&self.parse_symbol(symbol));
        let limit = limit.map_or(usize::MAX, |l| l as usize);
        let start = start_time.unwrap_or_else(|| Utc::now() - chrono::Duration::days(7));

        let mut rates = Vec::new();
        let mut cursor = String::new();
        loop {
            let page: NordPageResult<NordMarketHistoryInfo> = self
                .get_request(&format!(
                    "/market/{market_id}/history/PT1H?pageSize={PAGE_SIZE}{cursor}"
                ))
                .await?;
            for entry in &page.items {
                let rate = nord_history_to_funding_rate(entry, global_symbol.clone())?;
                if rate.funding_time < start || rates.len() >= limit {
                    return Ok(rates);
                }
                if end_time.is_none_or(|end| rate.funding_time <= end) {
                    rates.push(rate);
                }
            }
            match page.next_start_inclusive {
                Some(next) if !page.items.is_empty() => {
                    cursor = format!("&startInclusive={next}")
                }
                _ => return Ok(rates),
            }
        }
    }

    async fn get_open_interest(&self, symbol: &str) -> Result<OpenInterest> {
        let market_id = self.resolve_market_id(symbol).await?;
        let global_symbol = self.normalize_symbol(&self.parse_symbol(symbol));

        let stats = self.fetch_market_stats_cached(market_id).await?;
        nord_stats_to_open_interest(&stats, global_symbol)
    }

    /// 01 publishes no candles. Its hourly market history has only the mark and index price at
    /// one moment, without highs, lows or volume.
    async fn get_klines(
        &self,
        _symbol: &str,
        _interval: &str,
        _start_time: Option<DateTime<Utc>>,
        _end_time: Option<DateTime<Utc>>,
        _limit: Option<u32>,
    ) -> Result<Vec<Kline>> {
        anyhow::bail!("get_klines is not supported by 01: the exchange publishes no candles")
    }

    async fn get_recent_trades(&self, symbol: &str, limit: u32) -> Result<Vec<Trade>> {
        let market_id = self.resolve_market_id(symbol).await?;
        let global_symbol = self.normalize_symbol(&self.parse_symbol(symbol));

        let effective_limit = std::cmp::min(limit, 50);
        let path = format!(
            "/trades?marketId={}&pageSize={}",
            market_id, effective_limit
        );
        let page_result: NordPageResult<NordTrade> = self.get_request(&path).await?;

        page_result
            .items
            .iter()
            .map(|t| nord_trade_to_trade(t, global_symbol.clone()))
            .collect()
    }

    async fn get_market_stats(&self, symbol: &str) -> Result<MarketStats> {
        let market_id = self.resolve_market_id(symbol).await?;
        let global_symbol = self.normalize_symbol(&self.parse_symbol(symbol));

        let stats = self.fetch_market_stats_cached(market_id).await?;
        nord_stats_to_market_stats(&stats, global_symbol)
    }

    async fn get_all_market_stats(&self) -> Result<Vec<MarketStats>> {
        self.ensure_markets().await?;

        let market_entries: Vec<(u32, String)> = {
            let guard = self.markets.read().await;
            let data = guard.as_ref().context("markets not initialized")?;
            data.entries
                .values()
                .map(|e| (e.market_id, e.global_symbol.clone()))
                .collect()
        };

        let futures: Vec<_> = market_entries
            .into_iter()
            .map(|(market_id, global_symbol)| {
                let stats_cache = self.stats_cache.clone();
                let rate_limiter = self.rate_limiter.clone();
                let http = self.http.clone();
                let base_url = self.base_url.clone();

                async move {
                    let stats = if let Some(cached) = stats_cache.get(market_id).await {
                        cached
                    } else {
                        let url = format!("{}/market/{}/stats", base_url, market_id);
                        let config = RetryConfig::default();
                        let client = http.clone();
                        let rl = rate_limiter.clone();

                        let stats: NordMarketStats = execute_with_retry(&config, || {
                            let url = url.clone();
                            let client = client.clone();
                            let rl = rl.clone();
                            async move {
                                rl.execute(|| {
                                    let url = url.clone();
                                    let client = client.clone();
                                    async move {
                                        let resp = client.get(&url).send().await?;
                                        if !resp.status().is_success() {
                                            let status = resp.status();
                                            let text = resp.text().await.unwrap_or_default();
                                            return Err(anyhow::anyhow!(
                                                "HTTP {}: {}",
                                                status,
                                                text
                                            ));
                                        }
                                        Ok(resp.json().await?)
                                    }
                                })
                                .await
                            }
                        })
                        .await?;
                        stats_cache.set(market_id, stats.clone()).await;
                        stats
                    };

                    nord_stats_to_market_stats(&stats, global_symbol)
                }
            })
            .collect();

        let results = futures::future::join_all(futures).await;

        let mut all_stats = Vec::new();
        for result in results {
            match result {
                Ok(ms) => all_stats.push(ms),
                Err(e) => {
                    tracing::warn!("Failed to fetch market stats for 01 market: {}", e);
                }
            }
        }

        Ok(all_stats)
    }

    async fn is_supported(&self, symbol: &str) -> Result<bool> {
        self.ensure_cache_initialized().await?;
        Ok(self
            .symbols_cache
            .contains(&self.parse_symbol(symbol))
            .await)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_symbol() {
        let client = O1Client::new();
        assert_eq!(client.parse_symbol("BTC"), "BTCUSD");
        assert_eq!(client.parse_symbol("eth"), "ETHUSD");
        assert_eq!(client.parse_symbol("BTCUSD"), "BTCUSD");
    }

    #[test]
    fn test_denormalize_symbol() {
        assert_eq!(O1Client::denormalize_symbol("BTCUSD"), "BTC");
        assert_eq!(O1Client::denormalize_symbol("ETHUSD"), "ETH");
        assert_eq!(O1Client::denormalize_symbol("SOLUSD"), "SOL");
    }

    #[test]
    fn test_get_name() {
        let client = O1Client::new();
        assert_eq!(client.get_name(), "01");
    }

    #[tokio::test]
    async fn test_response_cache_fresh() {
        let cache = ResponseCache::new(Duration::from_secs(60));
        cache.set(1, "hello".to_string()).await;

        let result = cache.get(1).await;
        assert_eq!(result, Some("hello".to_string()));
    }

    #[tokio::test]
    async fn test_response_cache_expired() {
        let cache = ResponseCache::new(Duration::from_millis(50));
        cache.set(1, "hello".to_string()).await;

        tokio::time::sleep(Duration::from_millis(60)).await;

        let result = cache.get(1).await;
        assert_eq!(result, None);
    }

    #[tokio::test]
    async fn test_response_cache_empty() {
        let cache: ResponseCache<String> = ResponseCache::new(Duration::from_secs(60));
        let result = cache.get(999).await;
        assert_eq!(result, None);
    }
}
