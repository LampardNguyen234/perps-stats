use super::conversions::*;
use super::types::*;
use super::ws_client::GravityWsClient;
use crate::funding::{set_intervals_from_gaps, HISTORY_OVERLAP, HISTORY_OVERLAP_ROWS};
use crate::cache::SymbolsCache;
use anyhow::Result;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use perps_core::{
    execute_with_retry, FullOrderbookAdapter, FundingRate, IPerps, Kline, Market, MarketStats,
    MultiResolutionOrderbook, OpenInterest, RateLimiter, RetryConfig, Ticker, Trade,
    WsOrderbookConfig, WsOrderbookManager,
};
use reqwest::Client;
use serde_json::json;
use std::sync::Arc;

const BASE_URL: &str = "https://market-data.grvt.io";
/// Gravity API has a maximum depth limit of 100 — matches the WS subscription
/// depth in `ws_client.rs`'s `SELECTOR_SUFFIX`.
const ORDERBOOK_MAX_DEPTH: u32 = 100;

/// Gravity DEX REST client for market data
///
/// Implements the IPerps trait for Gravity perpetuals market data endpoints.
/// All endpoints are POST requests and publicly accessible (no authentication required).
///
/// Rate limit: 50 requests per second (conservative estimate)
#[derive(Clone)]
#[allow(dead_code)]
pub struct GravityClient {
    http: Client,
    base_url: String,
    symbols_cache: SymbolsCache,
    rate_limiter: Arc<RateLimiter>,
    /// Present when `ENABLE_ORDERBOOK_STREAMING=true` (and `DATABASE_URL` is
    /// set). When present, `get_orderbook` uses a persistent WebSocket
    /// connection via `WsOrderbookManager` instead of REST.
    orderbook_manager: Option<Arc<WsOrderbookManager>>,
}

impl GravityClient {
    /// Create a new Gravity client with default configuration
    ///
    /// # Returns
    /// A new GravityClient instance ready to make API requests
    pub fn new() -> Self {
        let orderbook_manager = if std::env::var("DATABASE_URL").is_ok()
            && std::env::var("ENABLE_ORDERBOOK_STREAMING")
                .map(|v| v.to_lowercase() == "true")
                .unwrap_or(false)
        {
            tracing::info!("GravityClient: WebSocket orderbook streaming enabled");
            Some(Arc::new(WsOrderbookManager::new(
                Arc::new(FullOrderbookAdapter(Arc::new(GravityWsClient::new()))),
                WsOrderbookConfig {
                    staleness_threshold: std::time::Duration::from_secs(30),
                    wait_timeout: std::time::Duration::from_secs(30),
                    reconnect_delay: std::time::Duration::from_secs(2),
                    ..Default::default()
                },
                vec![],
            )))
        } else {
            None
        };
        Self {
            http: Client::new(),
            base_url: BASE_URL.to_string(),
            symbols_cache: SymbolsCache::new(),
            rate_limiter: Arc::new(RateLimiter::gravity()),
            orderbook_manager,
        }
    }

    async fn ensure_cache_initialized(&self) -> Result<()> {
        // Initialize cache with all instruments if not already cached
        self.symbols_cache
            .get_or_init(|| async {
                match self.fetch_all_instruments().await {
                    Ok(instruments) => {
                        let symbols: std::collections::HashSet<String> = instruments
                            .iter()
                            .map(|i| self.parse_symbol(&i.instrument))
                            .collect();
                        tracing::debug!("Cached {} Gravity instruments", symbols.len());
                        Ok(symbols)
                    }
                    Err(err) => {
                        tracing::error!(
                            "Failed to fetch instruments from Gravity API for caching: {}",
                            err
                        );
                        Err(err)
                    }
                }
            })
            .await
    }

    /// Helper method to make rate-limited POST requests with retry
    async fn post<T: serde::de::DeserializeOwned>(
        &self,
        endpoint: &str,
        body: serde_json::Value,
    ) -> Result<T> {
        let config = RetryConfig::default();
        let url = format!("{}/full/v1/{}", self.base_url, endpoint);
        let client = self.http.clone();
        let rate_limiter = self.rate_limiter.clone();

        execute_with_retry(&config, || {
            let url = url.clone();
            let body = body.clone();
            let client = client.clone();
            let rate_limiter = rate_limiter.clone();
            async move {
                rate_limiter
                    .execute(|| {
                        let url = url.clone();
                        let body = body.clone();
                        let client = client.clone();
                        async move {
                            tracing::trace!("Gravity POST request: {}", url);
                            let response = client
                                .post(&url)
                                .header("Content-Type", "application/json")
                                .json(&body)
                                .send()
                                .await?;

                            // Check HTTP status
                            if !response.status().is_success() {
                                let status = response.status();
                                let text = response
                                    .text()
                                    .await
                                    .unwrap_or_else(|_| "Unable to read response body".to_string());
                                return Err(anyhow::anyhow!("HTTP {}: {}", status, text));
                            }

                            // Decode response
                            let data = response.json::<T>().await?;
                            Ok(data)
                        }
                    })
                    .await
            }
        })
        .await
    }

    /// Fetch all available instruments from Gravity API
    async fn fetch_all_instruments(&self) -> Result<Vec<GravityInstrument>> {
        let body = json!({ "is_active": true });
        let response: GravityApiResponse<Vec<GravityInstrument>> =
            self.post("all_instruments", body).await?;
        response
            .result
            .ok_or_else(|| anyhow::anyhow!("No result in all_instruments response"))
    }

    /// Fetch single ticker from Gravity API
    async fn fetch_ticker(&self, gravity_symbol: &str) -> Result<GravityTicker> {
        let body = json!({ "instrument": gravity_symbol });
        let response: GravityApiResponse<GravityTicker> = self.post("ticker", body).await?;
        response
            .result
            .ok_or_else(|| anyhow::anyhow!("No result in ticker response for {}", gravity_symbol))
    }

    /// Fetch all tickers from Gravity API
    async fn fetch_all_tickers_raw(&self) -> Result<Vec<GravityTicker>> {
        // First, get all instruments
        let instruments = self.fetch_all_instruments().await?;
        let mut tickers = Vec::new();

        // Fetch ticker for each instrument
        for instrument in instruments {
            match self.fetch_ticker(&instrument.instrument).await {
                Ok(ticker) => tickers.push(ticker),
                Err(e) => {
                    tracing::warn!(
                        "Failed to fetch ticker for {}: {}",
                        instrument.instrument,
                        e
                    );
                }
            }
        }

        Ok(tickers)
    }

    /// Fetch orderbook from Gravity API
    /// Note: Gravity API has a maximum depth limit of 100
    async fn fetch_orderbook(&self, gravity_symbol: &str, depth: u32) -> Result<GravityOrderbook> {
        let effective_depth = std::cmp::min(depth, 500);
        tracing::debug!(
            "Fetching orderbook for {} with depth {}",
            gravity_symbol,
            effective_depth
        );

        let body = json!({
            "instrument": gravity_symbol,
            "depth": effective_depth
        });
        let response: GravityApiResponse<GravityOrderbook> = self.post("book", body).await?;
        response.result.ok_or_else(|| {
            anyhow::anyhow!("No result in orderbook response for {}", gravity_symbol)
        })
    }

    /// Fetch funding rate from Gravity API
    /// Note: API returns array of funding rates (historical + current), we take the first (current)
    async fn fetch_funding_rate(&self, gravity_symbol: &str) -> Result<GravityFundingRate> {
        let body = json!({ "instrument": gravity_symbol });
        let response: GravityApiResponse<Vec<GravityFundingRate>> =
            self.post("funding", body).await?;
        response
            .result
            .ok_or_else(|| {
                anyhow::anyhow!("No result in funding rate response for {}", gravity_symbol)
            })?
            .into_iter()
            .next()
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "Empty funding rate array in response for {}",
                    gravity_symbol
                )
            })
    }

    /// Fetch open interest from Gravity API
    /// Note: Gravity API doesn't have a dedicated open_interest endpoint
    /// We extract it from the ticker response instead
    async fn fetch_open_interest(&self, gravity_symbol: &str) -> Result<GravityOpenInterest> {
        let ticker = self.fetch_ticker(gravity_symbol).await?;

        // Extract open_interest from ticker
        let open_interest = ticker
            .open_interest
            .clone()
            .unwrap_or_else(|| "0".to_string());

        Ok(GravityOpenInterest {
            instrument: gravity_symbol.to_string(),
            open_interest,
            timestamp: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0),
            mark_price: Some(ticker.mark_price),
        })
    }

    /// Fetch one page of a time-ranged endpoint, newest entries first
    async fn fetch_range<T: serde::de::DeserializeOwned>(
        &self,
        endpoint: &str,
        mut body: serde_json::Value,
        start_time: Option<DateTime<Utc>>,
        end_time: Option<DateTime<Utc>>,
        limit: Option<u32>,
    ) -> Result<Vec<T>> {
        for (key, time) in [("start_time", start_time), ("end_time", end_time)] {
            if let Some(time) = time {
                body[key] = json!((time.timestamp_millis() as i128 * 1_000_000).to_string());
            }
        }
        if let Some(limit) = limit {
            body["limit"] = json!(limit.min(1000)); // API maximum
        }
        let response: GravityApiResponse<Vec<T>> = self.post(endpoint, body).await?;
        response
            .result
            .ok_or_else(|| anyhow::anyhow!("No result in {} response", endpoint))
    }

    /// Fetch trades from Gravity API
    async fn fetch_trades(
        &self,
        gravity_symbol: &str,
        limit: Option<u32>,
    ) -> Result<Vec<GravityTrade>> {
        let body = if let Some(lim) = limit {
            json!({
                "instrument": gravity_symbol,
                "limit": lim
            })
        } else {
            json!({
                "instrument": gravity_symbol
            })
        };
        let response: GravityApiResponse<Vec<GravityTrade>> = self.post("trade", body).await?;
        response
            .result
            .ok_or_else(|| anyhow::anyhow!("No result in trades response for {}", gravity_symbol))
    }
}

impl Default for GravityClient {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl IPerps for GravityClient {
    async fn prewarm_streams(&self, symbols: &[String]) -> Result<()> {
        if let Some(manager) = &self.orderbook_manager {
            manager
                .prewarm(symbols.iter().map(|s| self.normalize_symbol(s)).collect())
                .await?;
        }
        Ok(())
    }

    fn get_name(&self) -> &str {
        "gravity"
    }

    fn parse_symbol(&self, symbol: &str) -> String {
        gravity_parse_symbol(symbol)
    }

    fn normalize_symbol(&self, exchange_symbol: &str) -> String {
        gravity_normalize_symbol(exchange_symbol)
    }

    async fn get_markets(&self) -> Result<Vec<Market>> {
        // Fetch all instruments from API
        let gravity_instruments = self.fetch_all_instruments().await?;

        // Convert to perps_core types
        let markets: Result<Vec<_>> = gravity_instruments
            .into_iter()
            .map(|gi| {
                let symbol = self.normalize_symbol(&gi.instrument);
                gravity_market_to_market(gi, symbol)
            })
            .collect();

        // Cache the results by symbol
        if let Ok(ref m) = markets {
            let symbols: Vec<String> = m.iter().map(|market| market.symbol.clone()).collect();
            let mut symbol_set = std::collections::HashSet::new();
            for s in symbols {
                symbol_set.insert(s);
            }
            self.symbols_cache.initialize(symbol_set);
        }

        markets
    }

    async fn get_market(&self, symbol: &str) -> Result<Market> {
        let gravity_symbol = self.parse_symbol(symbol);
        let instruments = self.fetch_all_instruments().await?;

        instruments
            .into_iter()
            .find(|i| i.instrument == gravity_symbol)
            .ok_or_else(|| anyhow::anyhow!("Market not found: {}", gravity_symbol))
            .and_then(|gi| gravity_market_to_market(gi, self.normalize_symbol(symbol)))
    }

    async fn get_ticker(&self, symbol: &str) -> Result<Ticker> {
        let gravity_symbol = self.parse_symbol(symbol);
        let gravity_ticker = self.fetch_ticker(&gravity_symbol).await?;
        gravity_ticker_to_ticker(gravity_ticker, self.normalize_symbol(symbol))
    }

    async fn get_all_tickers(&self) -> Result<Vec<Ticker>> {
        let gravity_tickers = self.fetch_all_tickers_raw().await?;

        gravity_tickers
            .into_iter()
            .map(|gt| {
                let symbol = self.normalize_symbol(&gt.instrument);
                gravity_ticker_to_ticker(gt, symbol)
            })
            .collect()
    }

    async fn get_orderbook(&self, symbol: &str, depth: u32) -> Result<MultiResolutionOrderbook> {
        let normalized = self.normalize_symbol(symbol);

        if let Some(mgr) = &self.orderbook_manager {
            // WS subscription is fixed at ORDERBOOK_MAX_DEPTH; the manager clips
            // down to whatever a caller actually asked for.
            let depth = depth.clamp(1, ORDERBOOK_MAX_DEPTH);
            let client = self.clone();
            let fallback_symbol = normalized.clone();
            let ob = mgr
                .get_orderbook(&normalized, depth, || async move {
                    let gravity_symbol = client.parse_symbol(&fallback_symbol);
                    let gravity_orderbook = client.fetch_orderbook(&gravity_symbol, depth).await?;
                    let ob =
                        gravity_orderbook_to_orderbook(gravity_orderbook, fallback_symbol.clone())?;
                    Ok((ob, 0))
                })
                .await?;
            return Ok(MultiResolutionOrderbook::from_single(ob));
        }

        let gravity_symbol = self.parse_symbol(symbol);
        let gravity_orderbook = self.fetch_orderbook(&gravity_symbol, depth).await?;
        let orderbook = gravity_orderbook_to_orderbook(gravity_orderbook, normalized.clone())?;
        let timestamp = orderbook.timestamp;

        // Wrap in MultiResolutionOrderbook (medium resolution for REST)
        Ok(MultiResolutionOrderbook {
            symbol: normalized,
            timestamp,
            orderbooks: vec![orderbook],
        })
    }

    async fn get_funding_rate(&self, symbol: &str) -> Result<FundingRate> {
        let gravity_symbol = self.parse_symbol(symbol);
        let gravity_funding = self.fetch_funding_rate(&gravity_symbol).await?;
        gravity_funding_rate_to_funding_rate(gravity_funding, self.normalize_symbol(symbol))
    }

    async fn get_funding_rate_history(
        &self,
        symbol: &str,
        start_time: Option<DateTime<Utc>>,
        end_time: Option<DateTime<Utc>>,
        limit: Option<u32>,
    ) -> Result<Vec<FundingRate>> {
        let body = json!({ "instrument": self.parse_symbol(symbol) });
        let rates: Vec<GravityFundingRate> = self
            .fetch_range(
                "funding",
                body,
                start_time.map(|t| t - HISTORY_OVERLAP),
                end_time,
                limit.map(|l| l.saturating_add(HISTORY_OVERLAP_ROWS)),
            )
            .await?;

        let normalized = self.normalize_symbol(symbol);
        let mut rates = rates
            .into_iter()
            .map(|r| gravity_funding_rate_to_funding_rate(r, normalized.clone()))
            .collect::<Result<Vec<_>>>()?;
        // The declared interval is wrong for periods cut short by a change: around a dividend,
        // equities also settle at the moment of the change, e.g. at 16:00, 20:30 and 21:00.
        set_intervals_from_gaps(&mut rates);
        rates.reverse(); // Newest first, as the API returns them
        if let Some(start) = start_time {
            rates.retain(|r| r.funding_time >= start);
        }
        if let Some(lim) = limit {
            rates.truncate(lim as usize);
        }
        Ok(rates)
    }

    async fn get_open_interest(&self, symbol: &str) -> Result<OpenInterest> {
        let gravity_symbol = self.parse_symbol(symbol);
        let gravity_oi = self.fetch_open_interest(&gravity_symbol).await?;
        gravity_open_interest_to_open_interest(gravity_oi, self.normalize_symbol(symbol))
    }

    async fn get_klines(
        &self,
        symbol: &str,
        interval: &str,
        start_time: Option<DateTime<Utc>>,
        end_time: Option<DateTime<Utc>>,
        limit: Option<u32>,
    ) -> Result<Vec<Kline>> {
        let body = json!({
            "instrument": self.parse_symbol(symbol),
            "interval": gravity_kline_interval(interval)?,
            "type": "TRADE",
        });
        let klines: Vec<GravityKline> = self
            .fetch_range("kline", body, start_time, end_time, limit)
            .await?;

        let normalized = self.normalize_symbol(symbol);
        klines
            .into_iter()
            .map(|gk| gravity_kline_to_kline(gk, normalized.clone(), interval))
            .collect()
    }

    async fn get_recent_trades(&self, symbol: &str, limit: u32) -> Result<Vec<Trade>> {
        let gravity_symbol = self.parse_symbol(symbol);
        let gravity_trades = self.fetch_trades(&gravity_symbol, Some(limit)).await?;

        let normalized = self.normalize_symbol(symbol);
        gravity_trades
            .into_iter()
            .map(|gt| gravity_trade_to_trade(gt, normalized.clone()))
            .collect()
    }

    async fn get_market_stats(&self, symbol: &str) -> Result<MarketStats> {
        let ticker = self.get_ticker(symbol).await?;
        let open_interest = self.get_open_interest(symbol).await?;
        let funding_rate = self.get_funding_rate(symbol).await?;

        Ok(MarketStats {
            symbol: ticker.symbol,
            volume_24h: ticker.volume_24h,
            turnover_24h: ticker.turnover_24h,
            open_interest: open_interest.open_interest,
            funding_rate: funding_rate.funding_rate,
            last_price: ticker.last_price,
            mark_price: ticker.mark_price,
            index_price: ticker.index_price,
            price_change_24h: ticker.price_change_24h,
            price_change_pct: ticker.price_change_pct,
            high_price_24h: ticker.high_price_24h,
            low_price_24h: ticker.low_price_24h,
            timestamp: ticker.timestamp,
        })
    }

    async fn get_all_market_stats(&self) -> Result<Vec<MarketStats>> {
        let tickers = self.get_all_tickers().await?;
        let mut stats = Vec::new();

        for ticker in tickers {
            match (
                self.get_open_interest(&ticker.symbol).await,
                self.get_funding_rate(&ticker.symbol).await,
            ) {
                (Ok(oi), Ok(fr)) => {
                    stats.push(MarketStats {
                        symbol: ticker.symbol,
                        volume_24h: ticker.volume_24h,
                        turnover_24h: ticker.turnover_24h,
                        open_interest: oi.open_interest,
                        funding_rate: fr.funding_rate,
                        last_price: ticker.last_price,
                        mark_price: ticker.mark_price,
                        index_price: ticker.index_price,
                        price_change_24h: ticker.price_change_24h,
                        price_change_pct: ticker.price_change_pct,
                        high_price_24h: ticker.high_price_24h,
                        low_price_24h: ticker.low_price_24h,
                        timestamp: ticker.timestamp,
                    });
                }
                (Err(e), _) => {
                    tracing::warn!("Failed to fetch open interest for {}: {}", ticker.symbol, e);
                }
                (_, Err(e)) => {
                    tracing::warn!("Failed to fetch funding rate for {}: {}", ticker.symbol, e);
                }
            }
        }

        Ok(stats)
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
    use perps_core::OrderSide;
    use rust_decimal::Decimal;
    use std::str::FromStr;

    #[test]
    fn test_parse_symbol() {
        let client = GravityClient::new();
        assert_eq!(client.parse_symbol("BTC"), "BTC_USDT_Perp");
        assert_eq!(client.parse_symbol("eth"), "ETH_USDT_Perp");
        assert_eq!(client.parse_symbol("SOL"), "SOL_USDT_Perp");
    }

    #[test]
    fn test_gravity_ticker_to_ticker_conversion() {
        let gravity_ticker = GravityTicker {
            instrument: "BTC_USDT_Perp".to_string(),
            event_time: "1702641000000000000".to_string(),
            mark_price: "50001000000000".to_string(),
            index_price: "49999750000000".to_string(),
            last_price: "50000000000000".to_string(),
            last_size: Some("1.5".to_string()),
            mid_price: "50000500000000".to_string(),
            best_bid_price: "49999500000000".to_string(),
            best_bid_size: "2.0".to_string(),
            best_ask_price: "50000500000000".to_string(),
            best_ask_size: "1.2".to_string(),
            funding_rate_8h_curr: None,
            funding_rate_8h_avg: None,
            buy_volume_24h_b: Some("100".to_string()),
            sell_volume_24h_b: Some("90".to_string()),
            buy_volume_24h_q: Some("5000000000000".to_string()),
            sell_volume_24h_q: Some("4500000000000".to_string()),
            high_price: Some("51000000000000".to_string()),
            low_price: Some("49000000000000".to_string()),
            open_price: Some("49500000000000".to_string()),
            open_interest: Some("10000".to_string()),
        };

        let result = gravity_ticker_to_ticker(gravity_ticker, "BTC".to_string()).unwrap();

        assert_eq!(result.symbol, "BTC");
        assert!(result.last_price > Decimal::ZERO);
        assert!(result.mark_price > Decimal::ZERO);
        assert!(result.volume_24h > Decimal::ZERO);
    }

    #[test]
    fn test_gravity_market_to_market_conversion() {
        let gravity_instrument = GravityInstrument {
            instrument: "BTC_USDT_Perp".to_string(),
            instrument_hash: None,
            base: "BTC".to_string(),
            quote: "USDT".to_string(),
            kind: "PERPETUAL".to_string(),
            venues: None,
            settlement_period: "PERPETUAL".to_string(),
            base_decimals: Some(8),
            quote_decimals: Some(6),
            tick_size: Some("1".to_string()),
            min_size: "0.001".to_string(),
            create_time: None,
            max_position_size: Some("1000".to_string()),
            funding_interval_hours: None,
            adjusted_funding_rate_cap: None,
            adjusted_funding_rate_floor: None,
            asset_class: Some("CRYPTO".to_string()),
        };

        let result =
            gravity_market_to_market(gravity_instrument, "BTC_USDT_Perp".to_string()).unwrap();

        assert_eq!(result.symbol, "BTC_USDT_Perp");
        assert_eq!(result.contract, "PERPETUAL");
        assert_eq!(result.price_scale, 6);
        assert_eq!(result.quantity_scale, 8);
    }

    #[test]
    fn test_gravity_orderbook_to_orderbook_conversion() {
        let gravity_orderbook = GravityOrderbook {
            instrument: "BTC_USDT_Perp".to_string(),
            event_time: "1702641000000000000".to_string(),
            bids: vec![GravityOrderbookLevel {
                price: "50000000000000".to_string(),
                size: "1.5".to_string(),
                num_orders: Some(5),
            }],
            asks: vec![GravityOrderbookLevel {
                price: "50001000000000".to_string(),
                size: "2.0".to_string(),
                num_orders: Some(3),
            }],
        };

        let result = gravity_orderbook_to_orderbook(gravity_orderbook, "BTC".to_string()).unwrap();

        assert_eq!(result.symbol, "BTC");
        assert_eq!(result.bids.len(), 1);
        assert_eq!(result.asks.len(), 1);
        assert_eq!(
            result.bids[0].price,
            Decimal::from_str("50000000000000").unwrap()
        );
    }

    #[test]
    fn test_client_creation() {
        let client = GravityClient::new();
        assert_eq!(client.get_name(), "gravity");
    }

    // Phase 3: Extended Methods Tests

    #[test]
    fn test_gravity_funding_rate_conversion() {
        let gravity_fr = GravityFundingRate {
            instrument: "BTC_USDT_Perp".to_string(),
            funding_rate: "0.01".to_string(),
            funding_time: "1702641000000000000".to_string(),
            mark_price: "50000000000000".to_string(),
            funding_rate_8_h_avg: Some("0.008".to_string()),
            funding_interval_hours: 4,
        };

        let result = gravity_funding_rate_to_funding_rate(gravity_fr, "BTC".to_string()).unwrap();
        assert_eq!(result.symbol, "BTC");
        assert_eq!(result.funding_rate, Decimal::from_str("0.0001").unwrap());
        assert_eq!(result.predicted_rate, Decimal::from_str("0.00008").unwrap());
        assert_eq!(result.funding_interval, 4);
    }

    #[test]
    fn test_gravity_kline_conversion() {
        let gravity_kline = GravityKline {
            open_time: "1702641000000000000".to_string(),
            close_time: "1702641060000000000".to_string(),
            open: "50000000000000".to_string(),
            high: "51000000000000".to_string(),
            low: "49000000000000".to_string(),
            close: "50500000000000".to_string(),
            volume_b: "100".to_string(),
            volume_q: "5000000000000".to_string(),
            trades: Some(50),
            instrument: "BTC_USDT_Perp".to_string(),
        };

        let result = gravity_kline_to_kline(gravity_kline, "BTC".to_string(), "5m").unwrap();
        assert_eq!(result.symbol, "BTC");
        assert_eq!(result.interval, "5m");
        assert_eq!(result.close, Decimal::from_str("50500000000000").unwrap());
        assert_eq!(result.volume, Decimal::from_str("100").unwrap());
    }

    #[test]
    fn test_gravity_trade_conversion_buy() {
        let gravity_trade = GravityTrade {
            trade_id: "12345".to_string(),
            instrument: "BTC_USDT_Perp".to_string(),
            is_taker_buyer: true,
            size: "1.5".to_string(),
            price: "50000000000000".to_string(),
            mark_price: "50001000000000".to_string(),
            index_price: "49999750000000".to_string(),
            interest_rate: None,
            forward_price: None,
            venue: Some("ORDERBOOK".to_string()),
            is_rpi: None,
            event_time: "1702641000000000000".to_string(),
        };

        let result = gravity_trade_to_trade(gravity_trade, "BTC".to_string()).unwrap();
        assert_eq!(result.id, "12345");
        assert_eq!(result.side, OrderSide::Buy);
        assert_eq!(result.quantity, Decimal::from_str("1.5").unwrap());
    }

    #[test]
    fn test_gravity_trade_conversion_sell() {
        let gravity_trade = GravityTrade {
            trade_id: "12346".to_string(),
            instrument: "BTC_USDT_Perp".to_string(),
            is_taker_buyer: false,
            size: "2.0".to_string(),
            price: "50100000000000".to_string(),
            mark_price: "50101000000000".to_string(),
            index_price: "50099750000000".to_string(),
            interest_rate: None,
            forward_price: None,
            venue: Some("ORDERBOOK".to_string()),
            is_rpi: None,
            event_time: "1702641000000000000".to_string(),
        };

        let result = gravity_trade_to_trade(gravity_trade, "BTC".to_string()).unwrap();
        assert_eq!(result.id, "12346");
        assert_eq!(result.side, OrderSide::Sell);
        assert_eq!(result.quantity, Decimal::from_str("2.0").unwrap());
    }

    #[test]
    fn test_gravity_open_interest_conversion() {
        let gravity_oi = GravityOpenInterest {
            instrument: "BTC_USDT_Perp".to_string(),
            open_interest: "50000".to_string(),
            timestamp: 1702641000,
            mark_price: Some("45000".to_string()),
        };

        let result = gravity_open_interest_to_open_interest(gravity_oi, "BTC".to_string()).unwrap();
        assert_eq!(result.symbol, "BTC");
        assert_eq!(result.open_interest, Decimal::from_str("50000").unwrap());
        // open_value = open_interest * mark_price = 50000 * 45000
        assert_eq!(result.open_value, Decimal::from_str("2250000000").unwrap());
    }
}
