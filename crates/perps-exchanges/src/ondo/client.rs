use super::conversions::*;
use super::types::*;
use super::ws_client::OndoWsClient;
use crate::cache::SymbolsCache;
use anyhow::{anyhow, bail, Context, Result};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use perps_core::{
    execute_with_retry, FullOrderbookAdapter, FundingRate, IPerps, Kline, Market, MarketStats,
    MultiResolutionOrderbook, OpenInterest, Orderbook, RateLimiter, RetryConfig, Ticker, Trade,
    WsOrderbookManager,
};
use serde::de::DeserializeOwned;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, RwLock};

const BASE_URL: &str = "https://api.ondoperps.xyz/v1";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const CACHE_TTL: Duration = Duration::from_secs(5);
/// Maximum for `/perps/depth`; reaches at least 240 bps from mid on every live market.
const MAX_BOOK_LEVELS: u32 = 100;
/// Maximum for `/perps/trades` and `/perps/funding_rate_history`.
const MAX_PAGE: u32 = 1000;
/// `/perps/history` rejects ranges spanning more bars than this.
const MAX_BARS_PER_REQUEST: u32 = 5000;

/// Current state of every live market, keyed by Ondo market name.
type Snapshot = HashMap<String, (Contract, MarkPrice)>;

/// Client for the Ondo Perps exchange (public market data only).
///
/// Symbol format: global `"BTC"` <-> Ondo `"BTC-USD.P"`.
///
/// Two requests return the prices, funding and open interest of all markets, so they are
/// cached together and serve a whole batch of per-symbol calls. Only orderbooks need one
/// request per symbol.
pub struct OndoClient {
    http: reqwest::Client,
    symbols_cache: SymbolsCache,
    rate_limiter: Arc<RateLimiter>,
    /// The lock is held across the fetch, so concurrent callers wait for one request instead
    /// of each sending their own.
    snapshot_cache: Mutex<Option<(Instant, Arc<Snapshot>)>>,
    /// Ondo market -> full book, so the ticker's bid/ask shares the orderbook request.
    book_cache: RwLock<HashMap<String, (Instant, Orderbook)>>,
    /// Present when `ENABLE_ORDERBOOK_STREAMING=true` and `DATABASE_URL` is set. Orderbooks
    /// then come from the WebSocket for prewarmed symbols, with REST as the fallback.
    orderbook_manager: Option<WsOrderbookManager>,
}

impl OndoClient {
    pub fn new() -> Self {
        let streaming = std::env::var("DATABASE_URL").is_ok()
            && std::env::var("ENABLE_ORDERBOOK_STREAMING")
                .is_ok_and(|v| v.eq_ignore_ascii_case("true"));
        let orderbook_manager = streaming.then(|| {
            tracing::info!("OndoClient: WebSocket orderbook streaming enabled");
            WsOrderbookManager::new(
                Arc::new(FullOrderbookAdapter(Arc::new(OndoWsClient::new()))),
                Default::default(),
                vec![],
            )
        });
        Self {
            // Ondo accepts only TLS 1.3, which the default (native) TLS on macOS lacks.
            http: reqwest::Client::builder()
                .use_rustls_tls()
                .build()
                .expect("failed to build Ondo HTTP client"),
            symbols_cache: SymbolsCache::new(),
            rate_limiter: Arc::new(RateLimiter::ondo()),
            snapshot_cache: Mutex::new(None),
            book_cache: RwLock::new(HashMap::new()),
            orderbook_manager,
        }
    }

    async fn get<T: DeserializeOwned>(&self, path: &str, query: &[(&str, String)]) -> Result<T> {
        let body = execute_with_retry(&RetryConfig::default(), || {
            self.rate_limiter.execute(|| async {
                tracing::trace!(path, ?query, "Ondo GET");
                let response = self
                    .http
                    .get(format!("{BASE_URL}{path}"))
                    .query(query)
                    .timeout(REQUEST_TIMEOUT)
                    .send()
                    .await
                    .with_context(|| format!("Ondo request to {path} failed"))?;
                let status = response.status();
                let body = response.text().await?;
                if !status.is_success() {
                    // `execute_with_retry` recognises rate limiting by the "429" in this text.
                    bail!(
                        "Ondo API returned HTTP {status} for {path}: {}",
                        body.trim()
                    );
                }
                Ok(body)
            })
        })
        .await?;
        serde_json::from_str(&body).with_context(|| format!("unexpected Ondo response from {path}"))
    }

    async fn snapshot(&self) -> Result<Arc<Snapshot>> {
        let mut cache = self.snapshot_cache.lock().await;
        if let Some((fetched_at, snapshot)) = cache.as_ref() {
            if fetched_at.elapsed() < CACHE_TTL {
                return Ok(snapshot.clone());
            }
        }
        let (contracts, mut marks) = tokio::try_join!(
            self.get::<Envelope<Vec<Contract>>>("/perps/contracts", &[]),
            self.get::<Envelope<HashMap<String, MarkPrice>>>("/perps/mark_prices", &[]),
        )?;
        let snapshot: Arc<Snapshot> = Arc::new(
            contracts
                .result
                .into_iter()
                .filter(|c| !c.disabled)
                .filter_map(|c| {
                    let Some(mark) = marks.result.remove(&c.market) else {
                        tracing::warn!(market = %c.market, "Ondo: no mark price, skipping market");
                        return None;
                    };
                    Some((c.market.clone(), (c, mark)))
                })
                .collect(),
        );
        *cache = Some((Instant::now(), snapshot.clone()));
        Ok(snapshot)
    }

    /// Runs `convert` on the current state of one market.
    async fn with_market<T>(
        &self,
        symbol: &str,
        convert: impl FnOnce(&Contract, &MarkPrice) -> T,
    ) -> Result<T> {
        let market = ondo_parse_symbol(symbol);
        let snapshot = self.snapshot().await?;
        let (contract, mark) = snapshot
            .get(&market)
            .ok_or_else(|| anyhow!("market {market} is not trading on Ondo"))?;
        Ok(convert(contract, mark))
    }

    async fn orderbook(&self, symbol: &str, depth: u32) -> Result<Orderbook> {
        let depth = depth.max(1);
        if let Some(manager) = &self.orderbook_manager {
            return manager
                .get_orderbook(&ondo_normalize_symbol(symbol), depth, || async {
                    tracing::debug!(symbol, "Ondo: no live WS orderbook, using REST");
                    Ok((self.fetch_orderbook(symbol, depth).await?, 0))
                })
                .await;
        }
        self.fetch_orderbook(symbol, depth).await
    }

    /// Always requests the full book, so every caller shares one cache entry per market.
    async fn fetch_orderbook(&self, symbol: &str, depth: u32) -> Result<Orderbook> {
        let market = ondo_parse_symbol(symbol);
        let cached = self
            .book_cache
            .read()
            .await
            .get(&market)
            .filter(|(fetched_at, _)| fetched_at.elapsed() < CACHE_TTL)
            .map(|(_, book)| book.clone());
        let mut book = match cached {
            Some(book) => book,
            None => {
                let query = [
                    ("market", market.clone()),
                    ("depth", MAX_BOOK_LEVELS.to_string()),
                ];
                let data: Envelope<BookData> = self
                    .get("/perps/depth", &query)
                    .await
                    .with_context(|| format!("failed to fetch Ondo orderbook for {market}"))?;
                let book = to_orderbook(data.result);
                self.book_cache
                    .write()
                    .await
                    .insert(market, (Instant::now(), book.clone()));
                book
            }
        };
        book.bids.truncate(depth as usize);
        book.asks.truncate(depth as usize);
        Ok(book)
    }
}

impl Default for OndoClient {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl IPerps for OndoClient {
    async fn prewarm_streams(&self, symbols: &[String]) -> Result<()> {
        if let Some(manager) = &self.orderbook_manager {
            manager
                .prewarm(symbols.iter().map(|s| ondo_normalize_symbol(s)).collect())
                .await?;
        }
        Ok(())
    }

    fn get_name(&self) -> &str {
        "ondo"
    }

    fn parse_symbol(&self, symbol: &str) -> String {
        ondo_parse_symbol(symbol)
    }

    fn normalize_symbol(&self, exchange_symbol: &str) -> String {
        ondo_normalize_symbol(exchange_symbol)
    }

    async fn get_markets(&self) -> Result<Vec<Market>> {
        let markets: Envelope<MarketsResult> = self.get("/markets", &[]).await?;
        Ok(to_markets(&markets.result.perps.trading_pairs))
    }

    async fn get_market(&self, symbol: &str) -> Result<Market> {
        let market = ondo_parse_symbol(symbol);
        self.get_markets()
            .await?
            .into_iter()
            .find(|m| m.contract == market)
            .ok_or_else(|| anyhow!("market {market} is not trading on Ondo"))
    }

    async fn get_ticker(&self, symbol: &str) -> Result<Ticker> {
        // Checked first, so an unknown symbol costs no orderbook request.
        let (contract, mark) = self
            .with_market(symbol, |c, m| (c.clone(), m.clone()))
            .await?;
        let book = self.orderbook(symbol, 1).await?;
        Ok(to_ticker(&contract, &mark, Some(&book)))
    }

    /// Bid/ask sizes are zero here: they would cost one orderbook request per market.
    async fn get_all_tickers(&self) -> Result<Vec<Ticker>> {
        Ok(self
            .snapshot()
            .await?
            .values()
            .map(|(c, m)| to_ticker(c, m, None))
            .collect())
    }

    async fn get_orderbook(&self, symbol: &str, depth: u32) -> Result<MultiResolutionOrderbook> {
        Ok(MultiResolutionOrderbook::from_single(
            self.orderbook(symbol, depth).await?,
        ))
    }

    async fn get_funding_rate(&self, symbol: &str) -> Result<FundingRate> {
        self.with_market(symbol, to_funding_rate).await
    }

    /// Returns rates oldest first. Without `start_time`, returns the latest `limit` rates.
    async fn get_funding_rate_history(
        &self,
        symbol: &str,
        start_time: Option<DateTime<Utc>>,
        end_time: Option<DateTime<Utc>>,
        limit: Option<u32>,
    ) -> Result<Vec<FundingRate>> {
        let market = ondo_parse_symbol(symbol);
        let symbol = ondo_normalize_symbol(&market);
        // Pages run newest to oldest, so with a start time all of them are needed to find the
        // oldest `limit` rates.
        let wanted = limit.filter(|_| start_time.is_none());

        let mut query = vec![
            ("market", market),
            (
                "limit",
                wanted.unwrap_or(MAX_PAGE).clamp(1, MAX_PAGE).to_string(),
            ),
        ];
        let millis = |t: DateTime<Utc>| t.timestamp_millis().to_string();
        query.extend(start_time.map(|t| ("startTime", millis(t))));
        query.extend(end_time.map(|t| ("endTime", millis(t))));

        let mut rates = Vec::new();
        let mut cursor = String::new();
        loop {
            let mut page_query = query.clone();
            if !cursor.is_empty() {
                page_query.push(("cursor", cursor));
            }
            let page: Envelope<Vec<FundingHistoryEntry>> =
                self.get("/perps/funding_rate_history", &page_query).await?;
            rates.extend(
                page.result
                    .iter()
                    .map(|entry| history_to_funding_rate(entry, &symbol)),
            );
            cursor = page.page_info.map(|p| p.next_cursor).unwrap_or_default();
            let done = wanted.is_some_and(|w| rates.len() >= w as usize);
            if done || cursor.is_empty() || page.result.is_empty() {
                break;
            }
        }
        rates.reverse();
        apply_limit(&mut rates, limit, start_time.is_some());
        Ok(rates)
    }

    async fn get_open_interest(&self, symbol: &str) -> Result<OpenInterest> {
        self.with_market(symbol, to_open_interest).await
    }

    /// Returns candles oldest first, including the one in progress. Without `start_time`,
    /// returns the latest `limit` candles.
    async fn get_klines(
        &self,
        symbol: &str,
        interval: &str,
        start_time: Option<DateTime<Utc>>,
        end_time: Option<DateTime<Utc>>,
        limit: Option<u32>,
    ) -> Result<Vec<Kline>> {
        let (resolution, duration) = resolution(interval)?;
        let market = ondo_parse_symbol(symbol);
        let symbol = ondo_normalize_symbol(&market);

        // The API requires both ends. It also returns the bar containing `from`, which may
        // open before it, so ask for one bar less than the maximum.
        let end = end_time.unwrap_or_else(Utc::now);
        let max_bars = MAX_BARS_PER_REQUEST - 1;
        let start = start_time.unwrap_or_else(|| end - duration * limit.unwrap_or(max_bars) as i32);

        let mut klines: Vec<Kline> = Vec::new();
        let mut from = start;
        while from <= end {
            let to = end.min(from + duration * max_bars as i32);
            let query = [
                ("symbol", to_history_symbol(&market)),
                ("resolution", resolution.to_string()),
                ("from", from.timestamp().to_string()),
                ("to", to.timestamp().to_string()),
            ];
            let history: History = self.get("/perps/history", &query).await?;
            // Consecutive ranges share their boundary bar, so skip what is already there.
            let last_open = klines.last().map(|k| k.open_time);
            klines.extend(
                to_klines(&history, &symbol, interval)?
                    .into_iter()
                    .filter(|k| k.open_time >= start && Some(k.open_time) > last_open),
            );
            let done = start_time.is_some() && limit.is_some_and(|l| klines.len() >= l as usize);
            if done || to == end {
                break;
            }
            from = to;
        }
        apply_limit(&mut klines, limit, start_time.is_some());
        Ok(klines)
    }

    /// Returns at most the latest 1000 trades, newest first.
    async fn get_recent_trades(&self, symbol: &str, limit: u32) -> Result<Vec<Trade>> {
        let query = [
            ("market", ondo_parse_symbol(symbol)),
            ("limit", limit.clamp(1, MAX_PAGE).to_string()),
        ];
        let trades: Envelope<Vec<TradeData>> = self.get("/perps/trades", &query).await?;
        Ok(trades.result.into_iter().map(to_trade).collect())
    }

    async fn get_market_stats(&self, symbol: &str) -> Result<MarketStats> {
        self.with_market(symbol, to_market_stats).await
    }

    async fn get_all_market_stats(&self) -> Result<Vec<MarketStats>> {
        Ok(self
            .snapshot()
            .await?
            .values()
            .map(|(c, m)| to_market_stats(c, m))
            .collect())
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
            .contains(&ondo_parse_symbol(symbol))
            .await)
    }
}
