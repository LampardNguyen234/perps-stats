use super::api::Api;
use super::conversions::*;
use super::types::*;
use super::ws_client::TxflowWsClient;
use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::future::join_all;
use perps_core::{
    FullOrderbookAdapter, FundingRate, IPerps, Kline, Market, MarketStats,
    MultiResolutionOrderbook, OpenInterest, Orderbook, Ticker, Trade, WsOrderbookConfig,
    WsOrderbookManager,
};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::RwLock;

const CACHE_TTL: Duration = Duration::from_secs(5);
/// `candleSnapshot` answers a range holding more candles than this with an empty list, not an
/// error.
const MAX_CANDLES_PER_REQUEST: u32 = 3000;

/// Client for the TxFlow exchange (public market data only).
///
/// Symbol format: global `"BTC"` <-> TxFlow `"BTC-USDC"`. Requests name markets by a numeric
/// id, looked up in the cached market list.
///
/// Orderbooks come only from the WebSocket, whether or not `ENABLE_ORDERBOOK_STREAMING` is set,
/// and an unavailable book is an error. The REST book is no substitute: it stops at 20 levels,
/// about 1 bps from mid on BTC, which would silently understate depth.
pub struct TxflowClient {
    api: Arc<Api>,
    /// Market id -> 24h stats, prices, open interest and funding, which one request returns.
    ctx_cache: RwLock<HashMap<u32, (Instant, Arc<AssetCtx>)>>,
    orderbooks: WsOrderbookManager,
}

impl TxflowClient {
    /// Does no I/O: the first orderbook read or `prewarm_streams` opens the WebSocket.
    pub fn new() -> Self {
        let api = Arc::new(Api::new());
        let ws = TxflowWsClient::with_api(api.clone());
        Self {
            api,
            ctx_cache: RwLock::new(HashMap::new()),
            orderbooks: WsOrderbookManager::new(
                Arc::new(FullOrderbookAdapter(Arc::new(ws))),
                WsOrderbookConfig {
                    // The server allows 10 connections per IP and lists about 240 markets.
                    max_symbols_per_connection: 100,
                    // Books of quiet markets are only re-sent about every 5s.
                    staleness_threshold: Duration::from_secs(15),
                    wait_timeout: Duration::from_secs(10),
                    inactivity_timeout: Duration::from_secs(30),
                    ..Default::default()
                },
                vec![],
            ),
        }
    }

    async fn ctx(&self, symbol: &str) -> Result<Arc<AssetCtx>> {
        let market = txflow_parse_symbol(symbol);
        let id = self.api.market_id(&market).await?;
        if let Some((fetched_at, ctx)) = self.ctx_cache.read().await.get(&id) {
            if fetched_at.elapsed() < CACHE_TTL {
                return Ok(ctx.clone());
            }
        }
        let request = json!({"type": "activeAssetCtx", "coin": id.to_string()});
        let ctx: Arc<AssetCtx> = Arc::new(
            self.api
                .info(request)
                .await
                .with_context(|| format!("failed to fetch TxFlow market data for {market}"))?,
        );
        if ctx.mark_px.is_zero() {
            bail!("TxFlow has no market data for {market}");
        }
        self.ctx_cache
            .write()
            .await
            .insert(id, (Instant::now(), ctx.clone()));
        Ok(ctx)
    }

    async fn orderbook(&self, symbol: &str, depth: u32) -> Result<Orderbook> {
        // Checked first, so an unknown symbol fails at once instead of timing out.
        let market = txflow_parse_symbol(symbol);
        self.api.market_id(&market).await?;
        self.orderbooks
            .wait_for_orderbook(&txflow_normalize_symbol(&market), depth)
            .await?
            .orderbooks
            .into_iter()
            .next()
            .with_context(|| format!("empty TxFlow orderbook for {market}"))
    }

    /// Calls `fetch` for every market at the pace of the rate limiter, skipping failures.
    async fn for_all_markets<T, F, Fut>(&self, fetch: F) -> Result<Vec<T>>
    where
        F: Fn(String) -> Fut,
        Fut: std::future::Future<Output = Result<T>>,
    {
        let markets = self.api.cached_instruments().await?;
        let results = join_all(markets.keys().map(|market| {
            let result = fetch(market.clone());
            async move {
                result
                    .await
                    .map_err(|e| tracing::warn!(market, "TxFlow: skipping market: {e:#}"))
                    .ok()
            }
        }))
        .await;
        Ok(results.into_iter().flatten().collect())
    }
}

impl Default for TxflowClient {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl IPerps for TxflowClient {
    async fn prewarm_streams(&self, symbols: &[String]) -> Result<()> {
        let symbols = symbols
            .iter()
            .map(|s| txflow_normalize_symbol(&txflow_parse_symbol(s)))
            .collect();
        self.orderbooks.prewarm(symbols).await
    }

    fn get_name(&self) -> &str {
        "txflow"
    }

    fn parse_symbol(&self, symbol: &str) -> String {
        txflow_parse_symbol(symbol)
    }

    fn normalize_symbol(&self, exchange_symbol: &str) -> String {
        txflow_normalize_symbol(exchange_symbol)
    }

    async fn get_markets(&self) -> Result<Vec<Market>> {
        let markets = self.api.instruments(CACHE_TTL).await?;
        Ok(markets.values().map(to_market).collect())
    }

    async fn get_market(&self, symbol: &str) -> Result<Market> {
        let market = txflow_parse_symbol(symbol);
        self.get_markets()
            .await?
            .into_iter()
            .find(|m| m.contract == market)
            .with_context(|| format!("market {market} is not trading on TxFlow"))
    }

    async fn get_ticker(&self, symbol: &str) -> Result<Ticker> {
        let (ctx, book) = tokio::try_join!(self.ctx(symbol), self.orderbook(symbol, 1))?;
        to_ticker(&ctx, &book)
    }

    /// Slow: one request per market, so about 50s for the whole exchange.
    async fn get_all_tickers(&self) -> Result<Vec<Ticker>> {
        let symbols: Vec<_> = self
            .api
            .cached_instruments()
            .await?
            .keys()
            .cloned()
            .collect();
        self.prewarm_streams(&symbols).await?;
        self.for_all_markets(|market| async move { self.get_ticker(&market).await })
            .await
    }

    /// At most 200 levels per side.
    async fn get_orderbook(&self, symbol: &str, depth: u32) -> Result<MultiResolutionOrderbook> {
        Ok(MultiResolutionOrderbook::from_single(
            self.orderbook(symbol, depth).await?,
        ))
    }

    async fn get_funding_rate(&self, symbol: &str) -> Result<FundingRate> {
        let ctx = self.ctx(symbol).await?;
        to_funding_rate(&ctx, txflow_normalize_symbol(&txflow_parse_symbol(symbol)))
    }

    /// TxFlow publishes no funding history, so this returns only the current rate.
    async fn get_funding_rate_history(
        &self,
        symbol: &str,
        _start_time: Option<DateTime<Utc>>,
        _end_time: Option<DateTime<Utc>>,
        _limit: Option<u32>,
    ) -> Result<Vec<FundingRate>> {
        Ok(vec![self.get_funding_rate(symbol).await?])
    }

    async fn get_open_interest(&self, symbol: &str) -> Result<OpenInterest> {
        let ctx = self.ctx(symbol).await?;
        to_open_interest(&ctx, txflow_normalize_symbol(&txflow_parse_symbol(symbol)))
    }

    /// Returns candles oldest first, including the one in progress. Without `start_time`,
    /// returns the latest `limit` candles.
    ///
    /// Candles from before the exchange opened (April 2026) exist but have zero volume.
    async fn get_klines(
        &self,
        symbol: &str,
        interval: &str,
        start_time: Option<DateTime<Utc>>,
        end_time: Option<DateTime<Utc>>,
        limit: Option<u32>,
    ) -> Result<Vec<Kline>> {
        let duration = interval_duration(interval)?;
        let market = txflow_parse_symbol(symbol);
        let id = self.api.market_id(&market).await?;
        let symbol = txflow_normalize_symbol(&market);

        let end = end_time.unwrap_or_else(Utc::now);
        let start = start_time
            .unwrap_or_else(|| end - duration * limit.unwrap_or(MAX_CANDLES_PER_REQUEST) as i32);
        let mut klines = Vec::new();
        let mut from = start;
        // `endTime` is exclusive, so consecutive ranges do not overlap.
        while from < end {
            let to = end.min(from + duration * MAX_CANDLES_PER_REQUEST as i32);
            let request = json!({"type": "candleSnapshot", "req": {
                "coin": id.to_string(),
                "interval": interval,
                "startTime": from.timestamp_millis(),
                "endTime": to.timestamp_millis(),
            }});
            let candles: Vec<Candle> = self.api.info(request).await?;
            for candle in &candles {
                klines.push(to_kline(candle, &symbol, interval)?);
            }
            // With a start time the caller pages forward, so the oldest candles are enough.
            if start_time.is_some() && limit.is_some_and(|l| klines.len() >= l as usize) {
                break;
            }
            from = to;
        }
        if let Some(limit) = limit.map(|l| l as usize) {
            if start_time.is_some() {
                klines.truncate(limit);
            } else {
                klines.drain(..klines.len().saturating_sub(limit));
            }
        }
        Ok(klines)
    }

    /// Returns at most the latest 300 trades, newest first.
    async fn get_recent_trades(&self, symbol: &str, limit: u32) -> Result<Vec<Trade>> {
        let id = self.api.market_id(&txflow_parse_symbol(symbol)).await?;
        let trades: Vec<TradeData> = self
            .api
            .info(json!({"type": "trades", "coin": id.to_string()}))
            .await?;
        trades
            .into_iter()
            .take(limit as usize)
            .map(to_trade)
            .collect()
    }

    async fn get_market_stats(&self, symbol: &str) -> Result<MarketStats> {
        let ctx = self.ctx(symbol).await?;
        to_market_stats(&ctx, txflow_normalize_symbol(&txflow_parse_symbol(symbol)))
    }

    /// Slow: one request per market, so about 50s for the whole exchange.
    async fn get_all_market_stats(&self) -> Result<Vec<MarketStats>> {
        self.for_all_markets(|market| async move { self.get_market_stats(&market).await })
            .await
    }

    async fn is_supported(&self, symbol: &str) -> Result<bool> {
        let markets = self.api.cached_instruments().await?;
        Ok(markets.contains_key(&txflow_parse_symbol(symbol)))
    }
}
