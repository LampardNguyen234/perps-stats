use crate::funding::{
    set_intervals_from_gaps, FundingIntervals, HISTORY_OVERLAP, HISTORY_OVERLAP_ROWS,
};
use super::conversions::*;
use super::error::BinanceError;
use super::ticker_calculator::{calculate_ticker_from_klines, parse_timeframe};
use crate::cache::{ContractCache, SymbolsCache};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use perps_core::*;
use perps_core::{execute_with_retry, RetryConfig};
use rust_decimal::Decimal;
use std::collections::HashMap;
use std::sync::Arc;
use tracing::{trace, warn};

/// Binance Futures client implementing the IPerps trait
pub struct BinanceClient {
    /// Optional API key for authenticated requests (future use for private endpoints)
    #[allow(dead_code)]
    api_key: Option<String>,
    /// Optional secret key for authenticated requests (future use for private endpoints)
    #[allow(dead_code)]
    secret_key: Option<String>,
    /// Base URL for the Binance Futures API
    base_url: String,
    /// HTTP client
    client: reqwest::Client,
    /// Cached set of supported symbols (normalized format)
    symbols_cache: SymbolsCache,
    /// Cached per-symbol max leverage (tier-1 bracket), keyed by Binance symbol (e.g. "BTCUSDT").
    /// Populated from the public (unauthenticated) leverage-brackets endpoint; falls back to
    /// Binance's global ceiling of 125x for symbols missing from the cache.
    leverage_cache: ContractCache<Decimal>,
    /// Rate limiter for API calls
    rate_limiter: Arc<RateLimiter>,
    funding_intervals: Arc<FundingIntervals>,
    /// Optional stream manager for WebSocket-based orderbook streaming
    stream_manager: Option<Arc<perps_core::WsOrderbookManager>>,
}

impl Clone for BinanceClient {
    fn clone(&self) -> Self {
        Self {
            api_key: self.api_key.clone(),
            secret_key: self.secret_key.clone(),
            base_url: self.base_url.clone(),
            client: self.client.clone(),
            symbols_cache: self.symbols_cache.clone(),
            leverage_cache: self.leverage_cache.clone(),
            rate_limiter: Arc::clone(&self.rate_limiter),
            funding_intervals: Arc::clone(&self.funding_intervals),
            stream_manager: self.stream_manager.clone(),
        }
    }
}

impl BinanceClient {
    /// Create a new Binance client without authentication (public endpoints only)
    ///
    /// Automatically enables WebSocket streaming if:
    /// - DATABASE_URL environment variable is set
    /// - ENABLE_ORDERBOOK_STREAMING is explicitly set to "true"
    ///
    /// Falls back gracefully to REST-only mode if streaming initialization fails.
    pub async fn new() -> anyhow::Result<Self> {
        // Check if streaming should be enabled
        let should_enable_streaming = std::env::var("DATABASE_URL").is_ok()
            && std::env::var("ENABLE_ORDERBOOK_STREAMING")
                .map(|v| v.to_lowercase() == "true")
                .unwrap_or(false);

        if !should_enable_streaming {
            tracing::debug!("BinanceClient: Streaming disabled, using REST-only mode");
            return Ok(Self::new_rest_only());
        }

        // Try to initialize with streaming
        match Self::try_init_streaming().await {
            Ok(client) => {
                tracing::info!("✓ BinanceClient initialized with WebSocket streaming");
                Ok(client)
            }
            Err(e) => {
                tracing::warn!("Failed to initialize streaming for BinanceClient: {}", e);
                tracing::warn!("Falling back to REST-only mode");
                Ok(Self::new_rest_only())
            }
        }
    }

    /// Create a REST-only client (no streaming)
    pub fn new_rest_only() -> Self {
        Self {
            api_key: None,
            secret_key: None,
            base_url: "https://fapi.binance.com".to_string(),
            client: reqwest::Client::new(),
            symbols_cache: SymbolsCache::new(),
            leverage_cache: ContractCache::new(),
            rate_limiter: Arc::new(RateLimiter::binance()),
            funding_intervals: Arc::default(),
            stream_manager: None,
        }
    }

    /// Try to initialize with streaming support using WsOrderbookManager
    #[cfg(feature = "streaming")]
    async fn try_init_streaming() -> anyhow::Result<Self> {
        use super::ws_client::BinanceWsClient;
        use perps_core::{DeltaOrderbookAdapter, WsOrderbookConfig, WsOrderbookManager};

        tracing::info!("Initializing BinanceClient with WsOrderbookManager");

        // Create WebSocket client
        let ws_client = Arc::new(BinanceWsClient::new());

        // Create WsOrderbookManager with default config
        let stream_manager = Arc::new(WsOrderbookManager::new(
            Arc::new(DeltaOrderbookAdapter(
                ws_client as Arc<dyn perps_core::OrderbookStreamer>,
            )),
            WsOrderbookConfig {
                with_delta: true,
                staleness_threshold: std::time::Duration::from_secs(1),
                ..Default::default()
            },
            vec![],
        ));

        Ok(Self {
            api_key: None,
            secret_key: None,
            base_url: "https://fapi.binance.com".to_string(),
            client: reqwest::Client::new(),
            symbols_cache: SymbolsCache::new(),
            leverage_cache: ContractCache::new(),
            rate_limiter: Arc::new(RateLimiter::binance()),
            funding_intervals: Arc::default(),
            stream_manager: Some(stream_manager),
        })
    }

    /// Fallback when streaming feature is disabled
    #[cfg(not(feature = "streaming"))]
    async fn try_init_streaming() -> anyhow::Result<Self> {
        Err(anyhow::anyhow!("Streaming feature not enabled"))
    }

    /// Create a new Binance client with API credentials (REST-only, no streaming)
    pub fn with_credentials(api_key: String, secret_key: String) -> Self {
        Self {
            api_key: Some(api_key),
            secret_key: Some(secret_key),
            base_url: "https://fapi.binance.com".to_string(),
            client: reqwest::Client::new(),
            symbols_cache: SymbolsCache::new(),
            leverage_cache: ContractCache::new(),
            rate_limiter: Arc::new(RateLimiter::binance()),
            funding_intervals: Arc::default(),
            stream_manager: None,
        }
    }

    /// Create a new Binance client with custom rate limiter (REST-only, no streaming)
    pub fn with_rate_limiter(rate_limiter: Arc<RateLimiter>) -> Self {
        Self {
            api_key: None,
            secret_key: None,
            base_url: "https://fapi.binance.com".to_string(),
            client: reqwest::Client::new(),
            symbols_cache: SymbolsCache::new(),
            leverage_cache: ContractCache::new(),
            rate_limiter,
            funding_intervals: Arc::default(),
            stream_manager: None,
        }
    }

    /// Create a new Binance client with custom base URL (REST-only, no streaming, useful for testnet)
    pub fn with_base_url(base_url: String) -> Self {
        Self {
            api_key: None,
            secret_key: None,
            base_url,
            client: reqwest::Client::new(),
            symbols_cache: SymbolsCache::new(),
            leverage_cache: ContractCache::new(),
            rate_limiter: Arc::new(RateLimiter::binance()),
            funding_intervals: Arc::default(),
            stream_manager: None,
        }
    }

    /// Ensure the symbols cache is initialized
    async fn ensure_cache_initialized(&self) -> anyhow::Result<()> {
        self.symbols_cache
            .get_or_init(|| async {
                let markets = self.get_markets().await?;
                Ok(markets
                    .into_iter()
                    .map(|m| self.parse_symbol(&m.symbol))
                    .collect())
            })
            .await
    }

    /// Ensure the per-symbol leverage cache is initialized.
    ///
    /// Binance's `/fapi/v1/exchangeInfo` doesn't expose leverage limits (they vary per
    /// notional bracket and require a signed request to `/fapi/v1/leverageBracket`, which
    /// needs API credentials we don't require). Instead, fetch the same data Binance's own
    /// website uses, via the public (unauthenticated) brackets endpoint, and take each
    /// symbol's tier-1 (lowest notional) bracket as its max leverage.
    async fn ensure_leverage_cache_initialized(&self) -> anyhow::Result<()> {
        let client = self.client.clone();
        self.leverage_cache
            .get_or_init(|| async move {
                let url = "https://www.binance.com/bapi/futures/v1/friendly/future/common/brackets";
                let response = client.get(url).send().await?;
                if !response.status().is_success() {
                    let status = response.status();
                    let text = response.text().await?;
                    return Err(BinanceError::ApiError(format!("HTTP {}: {}", status, text)).into());
                }
                let data: serde_json::Value = response.json().await?;
                let brackets = data["data"]["brackets"]
                    .as_array()
                    .ok_or(BinanceError::InvalidResponse)?;

                let mut leverage_by_symbol = HashMap::new();
                for bracket in brackets {
                    let Some(symbol) = bracket["symbol"].as_str() else {
                        continue;
                    };
                    // riskBrackets is ordered by bracketSeq ascending; tier 1 (lowest notional)
                    // carries the symbol's advertised max leverage.
                    let Some(tier1_leverage) = bracket["riskBrackets"]
                        .as_array()
                        .and_then(|tiers| tiers.first())
                        .and_then(|tier| tier["maxOpenPosLeverage"].as_i64())
                    else {
                        continue;
                    };
                    leverage_by_symbol.insert(symbol.to_string(), Decimal::new(tier1_leverage, 0));
                }
                Ok(leverage_by_symbol)
            })
            .await
    }

    /// Helper to make GET requests to Binance API with rate limiting and retry
    async fn get<T: serde::de::DeserializeOwned>(&self, endpoint: &str) -> anyhow::Result<T> {
        let config = RetryConfig::default();
        let url = format!("{}{}", self.base_url, endpoint);
        let client = self.client.clone();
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
                            trace!("Requesting: {}", url);

                            let response = client.get(&url).send().await?;

                            if !response.status().is_success() {
                                let status = response.status();
                                let text = response.text().await?;
                                return Err(BinanceError::ApiError(format!(
                                    "HTTP {}: {}",
                                    status, text
                                ))
                                .into());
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

    /// Convert Binance exchange info to our Market type
    async fn convert_exchange_info_to_market(
        &self,
        info: serde_json::Value,
    ) -> anyhow::Result<Market> {
        let symbol = info["symbol"]
            .as_str()
            .ok_or_else(|| BinanceError::ConversionError("Missing symbol".to_string()))?;

        let _contract_type = info["contractType"].as_str().unwrap_or("PERPETUAL");

        let fallback_price_scale = info["pricePrecision"].as_i64().unwrap_or(2) as i32;
        let fallback_qty_scale = info["quantityPrecision"].as_i64().unwrap_or(3) as i32;

        let mut price_scale = fallback_price_scale;
        let mut quantity_scale = fallback_qty_scale;
        let mut min_qty = Decimal::ZERO;
        let mut max_qty = Decimal::MAX;
        let mut min_notional = Decimal::ZERO;
        // 125 is Binance's global ceiling; used only when the symbol is missing from the
        // leverage-brackets cache (e.g. cache fetch failed or symbol not listed there).
        let max_leverage = self
            .leverage_cache
            .get(symbol)
            .await
            .unwrap_or(Decimal::new(125, 0));

        if let Some(filters) = info["filters"].as_array() {
            for filter in filters {
                match filter["filterType"].as_str() {
                    Some("PRICE_FILTER") => {
                        if let Some(tick) = filter["tickSize"].as_str() {
                            if let Ok(tick_size) = str_to_decimal(tick) {
                                if tick_size > Decimal::ZERO {
                                    // normalize() strips trailing zeros so "0.01000" → scale 2, not 5
                                    price_scale = tick_size.normalize().scale() as i32;
                                }
                            }
                        }
                    }
                    Some("LOT_SIZE") => {
                        if let Some(step) = filter["stepSize"].as_str() {
                            if let Ok(step_size) = str_to_decimal(step) {
                                if step_size > Decimal::ZERO {
                                    quantity_scale = step_size.normalize().scale() as i32;
                                }
                            }
                        }
                        if let Some(min) = filter["minQty"].as_str() {
                            min_qty = str_to_decimal(min)?;
                        }
                        if let Some(max) = filter["maxQty"].as_str() {
                            max_qty = str_to_decimal(max)?;
                        }
                    }
                    Some("MIN_NOTIONAL") => {
                        if let Some(notional) = filter["notional"].as_str() {
                            min_notional = str_to_decimal(notional)?;
                        }
                    }
                    _ => {}
                }
            }
        }

        Ok(Market {
            symbol: self.normalize_symbol(symbol),
            contract: symbol.to_string(),
            contract_size: Decimal::ONE, // Binance uses 1:1 contract size for USDT futures
            price_scale,
            quantity_scale,
            min_order_qty: min_qty,
            max_order_qty: max_qty,
            min_order_value: min_notional,
            max_leverage,
        })
    }

    /// Convert Binance ticker to our Ticker type
    /// Combines data from 24hr ticker, premium index, and book ticker endpoints
    fn convert_ticker(
        &self,
        ticker: serde_json::Value,
        premium: serde_json::Value,
        book_ticker: serde_json::Value,
        open_interest: Decimal,
    ) -> anyhow::Result<Ticker> {
        let symbol = ticker["symbol"]
            .as_str()
            .ok_or_else(|| BinanceError::ConversionError("Missing symbol".to_string()))?;

        let last_price = str_to_decimal(ticker["lastPrice"].as_str().unwrap_or("0"))?;
        let volume = str_to_decimal(ticker["volume"].as_str().unwrap_or("0"))?;
        let quote_volume = str_to_decimal(ticker["quoteVolume"].as_str().unwrap_or("0"))?;
        let price_change = str_to_decimal(ticker["priceChange"].as_str().unwrap_or("0"))?;
        let price_change_pct =
            str_to_decimal(ticker["priceChangePercent"].as_str().unwrap_or("0"))?;
        let high_price = str_to_decimal(ticker["highPrice"].as_str().unwrap_or("0"))?;
        let low_price = str_to_decimal(ticker["lowPrice"].as_str().unwrap_or("0"))?;

        // Get mark and index prices from premium index endpoint
        let mark_price = str_to_decimal(premium["markPrice"].as_str().unwrap_or("0"))?;
        let index_price = str_to_decimal(premium["indexPrice"].as_str().unwrap_or("0"))?;

        // Get best bid/ask from book ticker endpoint
        let best_bid = str_to_decimal(book_ticker["bidPrice"].as_str().unwrap_or("0"))?;
        let best_bid_qty = str_to_decimal(book_ticker["bidQty"].as_str().unwrap_or("0"))?;
        let best_ask = str_to_decimal(book_ticker["askPrice"].as_str().unwrap_or("0"))?;
        let best_ask_qty = str_to_decimal(book_ticker["askQty"].as_str().unwrap_or("0"))?;

        let timestamp = Utc::now().timestamp_millis();

        Ok(Ticker {
            symbol: self.normalize_symbol(symbol),
            last_price,
            mark_price,
            index_price,
            best_bid_price: best_bid,
            best_bid_qty,
            best_ask_price: best_ask,
            best_ask_qty,
            volume_24h: volume,
            turnover_24h: quote_volume,
            open_interest,
            open_interest_notional: open_interest * mark_price,
            price_change_24h: price_change,
            price_change_pct: price_change_pct / Decimal::new(100, 0), // Convert percentage to decimal
            high_price_24h: high_price,
            low_price_24h: low_price,
            timestamp: timestamp_to_datetime(timestamp)?,
        })
    }

    /// Convert Binance orderbook to our Orderbook type
    fn convert_orderbook(
        &self,
        symbol: &str,
        data: serde_json::Value,
    ) -> anyhow::Result<Orderbook> {
        let mut bids = Vec::new();
        if let Some(bid_array) = data["bids"].as_array() {
            for bid in bid_array {
                if let Some(price_qty) = bid.as_array() {
                    if price_qty.len() >= 2 {
                        let price = str_to_decimal(price_qty[0].as_str().unwrap_or("0"))?;
                        let quantity = str_to_decimal(price_qty[1].as_str().unwrap_or("0"))?;
                        bids.push(OrderbookLevel { price, quantity });
                    }
                }
            }
        }

        let mut asks = Vec::new();
        if let Some(ask_array) = data["asks"].as_array() {
            for ask in ask_array {
                if let Some(price_qty) = ask.as_array() {
                    if price_qty.len() >= 2 {
                        let price = str_to_decimal(price_qty[0].as_str().unwrap_or("0"))?;
                        let quantity = str_to_decimal(price_qty[1].as_str().unwrap_or("0"))?;
                        asks.push(OrderbookLevel { price, quantity });
                    }
                }
            }
        }

        let timestamp = data["T"]
            .as_i64()
            .or_else(|| data["E"].as_i64())
            .unwrap_or_else(|| Utc::now().timestamp_millis());

        Ok(Orderbook {
            symbol: self.normalize_symbol(symbol),
            bids,
            asks,
            timestamp: timestamp_to_datetime(timestamp)?,
        })
    }

    /// Get orderbook snapshot with lastUpdateId for OrderbookManager initialization
    /// Returns (Orderbook, lastUpdateId)
    async fn get_orderbook_snapshot_with_update_id(
        &self,
        symbol: &str,
        depth: u32,
    ) -> anyhow::Result<(Orderbook, u64)> {
        let binance_symbol = denormalize_symbol(&self.parse_symbol(symbol));
        let endpoint = format!("/fapi/v1/depth?symbol={}&limit={}", binance_symbol, depth);
        let data: serde_json::Value = self.get(&endpoint).await?;

        // Extract lastUpdateId
        let last_update_id = data["lastUpdateId"]
            .as_u64()
            .ok_or_else(|| BinanceError::ConversionError("Missing lastUpdateId".to_string()))?;

        let orderbook = self.convert_orderbook(symbol, data)?;

        Ok((orderbook, last_update_id))
    }

    /// Start background WebSocket task with automatic buffering (following Binance's specification)
    ///
    /// Convert Binance funding rate from premium index endpoint to our FundingRate type
    /// Used by get_funding_rate() which calls /fapi/v1/premiumIndex
    fn convert_funding_rate(&self, data: serde_json::Value) -> anyhow::Result<FundingRate> {
        let symbol = data["symbol"]
            .as_str()
            .ok_or_else(|| BinanceError::ConversionError("Missing symbol".to_string()))?;

        let funding_rate = str_to_decimal(data["lastFundingRate"].as_str().unwrap_or("0"))?;
        let _mark_price = str_to_decimal(data["markPrice"].as_str().unwrap_or("0"))?;

        let funding_time = data["time"]
            .as_i64()
            .unwrap_or_else(|| Utc::now().timestamp_millis());

        let next_funding_time = data["nextFundingTime"]
            .as_i64()
            .unwrap_or(funding_time); // Unknown

        Ok(FundingRate {
            symbol: self.normalize_symbol(symbol),
            funding_rate,
            predicted_rate: funding_rate, // Binance doesn't provide predicted rate separately
            funding_time: timestamp_to_datetime(funding_time)?,
            next_funding_time: timestamp_to_datetime(next_funding_time)?,
            funding_interval: 0, // Differs per symbol; set by the caller
            funding_rate_cap_floor: Decimal::new(75, 4), // ±0.75%
        })
    }

    /// Hours between two settlements of `binance_symbol`
    async fn funding_interval(&self, binance_symbol: &str) -> anyhow::Result<i32> {
        self.funding_intervals
            .get(binance_symbol, || async {
                let data = self.get("/fapi/v1/fundingInfo").await?;
                Ok(serde_json::from_value(data)?)
            })
            .await
    }

    /// Convert Binance funding rate from funding rate history endpoint to our FundingRate type
    /// Used by get_funding_rate_history() which calls /fapi/v1/fundingRate
    /// This endpoint returns different field names: fundingRate instead of lastFundingRate, fundingTime instead of time
    fn convert_funding_rate_history(&self, data: serde_json::Value) -> anyhow::Result<FundingRate> {
        let symbol = data["symbol"]
            .as_str()
            .ok_or_else(|| BinanceError::ConversionError("Missing symbol".to_string()))?;

        // Note: fundingRate field (not lastFundingRate)
        let funding_rate = str_to_decimal(data["fundingRate"].as_str().unwrap_or("0"))?;
        let _mark_price = str_to_decimal(data["markPrice"].as_str().unwrap_or("0"))?;

        // Note: fundingTime field (not time)
        let funding_time = data["fundingTime"]
            .as_i64()
            .unwrap_or_else(|| Utc::now().timestamp_millis());

        Ok(FundingRate {
            symbol: self.normalize_symbol(symbol),
            funding_rate,
            predicted_rate: funding_rate, // Binance doesn't provide predicted rate separately
            funding_time: timestamp_to_datetime(funding_time)?,
            next_funding_time: timestamp_to_datetime(funding_time)?, // Set by the caller
            funding_interval: 0, // Differs per symbol; set by the caller
            funding_rate_cap_floor: Decimal::new(75, 4), // ±0.75%
        })
    }

    /// Convert Binance kline to our Kline type
    fn convert_kline(
        &self,
        symbol: &str,
        interval: &str,
        data: &[serde_json::Value],
    ) -> anyhow::Result<Kline> {
        if data.len() < 11 {
            return Err(BinanceError::ConversionError("Invalid kline data".to_string()).into());
        }

        let open_time = data[0].as_i64().unwrap_or(0);
        let open = str_to_decimal(data[1].as_str().unwrap_or("0"))?;
        let high = str_to_decimal(data[2].as_str().unwrap_or("0"))?;
        let low = str_to_decimal(data[3].as_str().unwrap_or("0"))?;
        let close = str_to_decimal(data[4].as_str().unwrap_or("0"))?;
        let volume = str_to_decimal(data[5].as_str().unwrap_or("0"))?;
        let close_time = data[6].as_i64().unwrap_or(0);
        let quote_volume = str_to_decimal(data[7].as_str().unwrap_or("0"))?;

        Ok(Kline {
            symbol: self.normalize_symbol(symbol),
            interval: interval.to_string(),
            open_time: timestamp_to_datetime(open_time)?,
            close_time: timestamp_to_datetime(close_time)?,
            open,
            high,
            low,
            close,
            volume,
            turnover: quote_volume,
        })
    }

    /// Convert Binance trade to our Trade type
    fn convert_trade(&self, data: serde_json::Value) -> anyhow::Result<Trade> {
        let symbol = data["symbol"]
            .as_str()
            .ok_or_else(|| BinanceError::ConversionError("Missing symbol".to_string()))?;

        let id = data["id"]
            .as_i64()
            .map(|i| i.to_string())
            .or_else(|| data["a"].as_i64().map(|i| i.to_string()))
            .unwrap_or_else(|| "0".to_string());

        let price = str_to_decimal(data["price"].as_str().or(data["p"].as_str()).unwrap_or("0"))?;
        let qty = str_to_decimal(data["qty"].as_str().or(data["q"].as_str()).unwrap_or("0"))?;

        let is_buyer_maker = data["isBuyerMaker"]
            .as_bool()
            .or(data["m"].as_bool())
            .unwrap_or(false);

        let side = if is_buyer_maker {
            OrderSide::Sell
        } else {
            OrderSide::Buy
        };

        let time = data["time"]
            .as_i64()
            .or(data["T"].as_i64())
            .unwrap_or_else(|| Utc::now().timestamp_millis());

        Ok(Trade {
            id,
            symbol: self.normalize_symbol(symbol),
            price,
            quantity: qty,
            side,
            timestamp: timestamp_to_datetime(time)?,
        })
    }

    /// Get ticker with custom timeframe support
    /// For "24h" or "1d", uses Binance's native 24hr ticker endpoint (more efficient)
    /// For other timeframes (5m, 15m, 30m, 1h, 4h), calculates statistics from klines
    pub async fn get_ticker_with_timeframe(
        &self,
        symbol: &str,
        timeframe: &str,
    ) -> anyhow::Result<Ticker> {
        let normalized_timeframe = timeframe.to_lowercase();

        // For 24h, use the native endpoint for better efficiency
        if normalized_timeframe == "24h" || normalized_timeframe == "1d" {
            return self.get_ticker(symbol).await;
        }

        // Parse the timeframe
        let (binance_interval, duration) = parse_timeframe(&normalized_timeframe)?;

        // Calculate the time range
        let end_time = Utc::now();
        let start_time = end_time - duration;

        // Fetch klines for the timeframe
        let klines = self
            .get_klines(
                symbol,
                &binance_interval,
                Some(start_time),
                Some(end_time),
                None,
            )
            .await?;

        if klines.is_empty() {
            return Err(anyhow::anyhow!(
                "No klines data available for {} in timeframe {}",
                symbol,
                timeframe
            ));
        }

        // Get current prices from ticker for accurate current state
        let current_ticker = self.get_ticker(symbol).await?;

        // Calculate ticker statistics from klines
        calculate_ticker_from_klines(
            symbol,
            &klines,
            current_ticker.last_price,
            current_ticker.mark_price,
            current_ticker.index_price,
            current_ticker.best_bid_price,
            current_ticker.best_bid_qty,
            current_ticker.best_ask_price,
            current_ticker.best_ask_qty,
        )
    }
}

// Note: Cannot implement Default trait because new() is async

#[async_trait]
impl IPerps for BinanceClient {
    async fn prewarm_streams(&self, symbols: &[String]) -> anyhow::Result<()> {
        #[cfg(feature = "streaming")]
        if let Some(manager) = &self.stream_manager {
            manager
                .prewarm(
                    symbols
                        .iter()
                        .map(|s| denormalize_symbol(&self.parse_symbol(s)))
                        .collect(),
                )
                .await?;
        }
        #[cfg(not(feature = "streaming"))]
        let _ = symbols;
        Ok(())
    }

    fn get_name(&self) -> &str {
        "Binance"
    }

    fn parse_symbol(&self, symbol: &str) -> String {
        let symbol = crate::symbol_aliases::resolve_alias("binance", symbol);
        let upper_symbol = symbol.to_uppercase();
        if upper_symbol.contains('-') {
            // Assumes format "BASE-QUOTE"
            upper_symbol
        } else if upper_symbol.ends_with("USDT") {
            // Assumes format "BASEQUOTE" like "BTCUSDT"
            normalize_symbol(&upper_symbol)
        } else {
            // Assumes format "BASE" like "BTC"
            format!("{}-USDT", upper_symbol)
        }
    }

    fn normalize_symbol(&self, exchange_symbol: &str) -> String {
        // Handle both "BTC-USDT" (internal) and "BTCUSDT" (API) formats
        let upper = exchange_symbol.to_uppercase();
        let base = if let Some(s) = upper.strip_suffix("-USDT") {
            s.to_string()
        } else if let Some(s) = upper.strip_suffix("USDT") {
            s.to_string()
        } else {
            upper
        };
        crate::symbol_aliases::unresolve_alias("binance", &base).to_string()
    }

    async fn get_markets(&self) -> anyhow::Result<Vec<Market>> {
        let data: serde_json::Value = self.get("/fapi/v1/exchangeInfo").await?;

        if let Err(e) = self.ensure_leverage_cache_initialized().await {
            warn!(
                "Failed to fetch Binance leverage brackets, falling back to 125x: {}",
                e
            );
        }

        let symbols = data["symbols"]
            .as_array()
            .ok_or(BinanceError::InvalidResponse)?;

        let mut markets = Vec::new();
        for symbol_info in symbols {
            // Include perpetual futures (both crypto and TradFi commodities like XAU, XAG)
            if matches!(
                symbol_info["contractType"].as_str(),
                Some("PERPETUAL") | Some("TRADIFI_PERPETUAL")
            ) && symbol_info["status"].as_str() == Some("TRADING")
            {
                match self
                    .convert_exchange_info_to_market(symbol_info.clone())
                    .await
                {
                    Ok(market) => markets.push(market),
                    Err(e) => warn!("Failed to convert market: {}", e),
                }
            }
        }

        Ok(markets)
    }

    async fn get_market(&self, symbol: &str) -> anyhow::Result<Market> {
        let binance_symbol = denormalize_symbol(&self.parse_symbol(symbol));
        let data: serde_json::Value = self.get("/fapi/v1/exchangeInfo").await?;

        if let Err(e) = self.ensure_leverage_cache_initialized().await {
            warn!(
                "Failed to fetch Binance leverage brackets, falling back to 125x: {}",
                e
            );
        }

        let symbols = data["symbols"]
            .as_array()
            .ok_or(BinanceError::InvalidResponse)?;

        for symbol_info in symbols {
            if symbol_info["symbol"].as_str() == Some(&binance_symbol) {
                return self
                    .convert_exchange_info_to_market(symbol_info.clone())
                    .await;
            }
        }

        Err(BinanceError::SymbolNotSupported(symbol.to_string()).into())
    }

    async fn get_ticker(&self, symbol: &str) -> anyhow::Result<Ticker> {
        let binance_symbol = denormalize_symbol(&self.parse_symbol(symbol));

        // Fetch 24hr ticker data
        let ticker_endpoint = format!("/fapi/v1/ticker/24hr?symbol={}", binance_symbol);
        let ticker_data: serde_json::Value = self.get(&ticker_endpoint).await?;

        // Fetch premium index data for mark and index prices
        let premium_endpoint = format!("/fapi/v1/premiumIndex?symbol={}", binance_symbol);
        let premium_data: serde_json::Value = self.get(&premium_endpoint).await?;

        // Fetch book ticker data for best bid/ask
        let book_ticker_endpoint = format!("/fapi/v1/ticker/bookTicker?symbol={}", binance_symbol);
        let book_ticker_data: serde_json::Value = self.get(&book_ticker_endpoint).await?;

        // Fetch open interest
        let oi = self.get_open_interest(symbol).await?;

        self.convert_ticker(
            ticker_data,
            premium_data,
            book_ticker_data,
            oi.open_interest,
        )
    }

    async fn get_all_tickers(&self) -> anyhow::Result<Vec<Ticker>> {
        // Fetch 24hr ticker data, premium index data, and book ticker data.
        // Binance futures has no bulk open-interest endpoint (/fapi/v1/openInterest
        // requires a single `symbol`), so open interest is left at zero here;
        // callers needing OI per-symbol should use get_open_interest().
        let ticker_data: serde_json::Value = self.get("/fapi/v1/ticker/24hr").await?;
        let premium_data: serde_json::Value = self.get("/fapi/v1/premiumIndex").await?;
        let book_ticker_data: serde_json::Value = self.get("/fapi/v1/ticker/bookTicker").await?;

        let tickers_array = ticker_data
            .as_array()
            .ok_or(BinanceError::InvalidResponse)?;
        let premium_array = premium_data
            .as_array()
            .ok_or(BinanceError::InvalidResponse)?;
        let book_ticker_array = book_ticker_data
            .as_array()
            .ok_or(BinanceError::InvalidResponse)?;

        // Create maps of symbol -> data for fast lookup
        let mut premium_map = std::collections::HashMap::new();
        for premium_item in premium_array {
            if let Some(symbol) = premium_item["symbol"].as_str() {
                premium_map.insert(symbol.to_string(), premium_item.clone());
            }
        }

        let mut book_ticker_map = std::collections::HashMap::new();
        for book_item in book_ticker_array {
            if let Some(symbol) = book_item["symbol"].as_str() {
                book_ticker_map.insert(symbol.to_string(), book_item.clone());
            }
        }

        let mut tickers = Vec::new();
        for ticker_item in tickers_array {
            if let Some(symbol) = ticker_item["symbol"].as_str() {
                if let (Some(premium_item), Some(book_item)) =
                    (premium_map.get(symbol), book_ticker_map.get(symbol))
                {
                    match self.convert_ticker(
                        ticker_item.clone(),
                        premium_item.clone(),
                        book_item.clone(),
                        Decimal::ZERO,
                    ) {
                        Ok(ticker) => tickers.push(ticker),
                        Err(e) => warn!("Failed to convert ticker for {}: {}", symbol, e),
                    }
                }
            }
        }

        Ok(tickers)
    }

    async fn get_orderbook(
        &self,
        symbol: &str,
        depth: u32,
    ) -> anyhow::Result<MultiResolutionOrderbook> {
        // Check if WsOrderbookManager is available
        if let Some(ref manager) = self.stream_manager {
            let binance_symbol = denormalize_symbol(&self.parse_symbol(symbol));

            // Subscribe (idempotent, auto-starts streaming)
            manager.subscribe(binance_symbol.clone()).await?;

            // Get orderbook (auto cache + fallback)
            let client_clone = self.clone();
            let symbol_clone = symbol.to_string();
            let orderbook = manager
                .get_orderbook(&binance_symbol, depth, || async move {
                    // REST fallback returns (Orderbook, lastUpdateId) for snapshot initialization
                    client_clone
                        .get_orderbook_snapshot_with_update_id(&symbol_clone, depth)
                        .await
                })
                .await?;

            return Ok(MultiResolutionOrderbook::from_single(orderbook));
        }

        // Fallback when WsOrderbookManager is not available: direct REST API call
        let binance_symbol = denormalize_symbol(&self.parse_symbol(symbol));
        let endpoint = format!("/fapi/v1/depth?symbol={}&limit={}", binance_symbol, depth);
        let data: serde_json::Value = self.get(&endpoint).await?;
        let orderbook = self.convert_orderbook(symbol, data)?;
        Ok(MultiResolutionOrderbook::from_single(orderbook))
    }

    async fn get_funding_rate(&self, symbol: &str) -> anyhow::Result<FundingRate> {
        let binance_symbol = denormalize_symbol(&self.parse_symbol(symbol));
        let endpoint = format!("/fapi/v1/premiumIndex?symbol={}", binance_symbol);
        let data: serde_json::Value = self.get(&endpoint).await?;
        let mut rate = self.convert_funding_rate(data)?;
        rate.funding_interval = self.funding_interval(&binance_symbol).await?;
        Ok(rate)
    }

    async fn get_funding_rate_history(
        &self,
        symbol: &str,
        start_time: Option<DateTime<Utc>>,
        end_time: Option<DateTime<Utc>>,
        limit: Option<u32>,
    ) -> anyhow::Result<Vec<FundingRate>> {
        let binance_symbol = denormalize_symbol(&self.parse_symbol(symbol));
        let mut endpoint = format!("/fapi/v1/fundingRate?symbol={}", binance_symbol);

        if let Some(start) = start_time {
            let start = start - HISTORY_OVERLAP;
            endpoint.push_str(&format!("&startTime={}", start.timestamp_millis()));
        }
        if let Some(end) = end_time {
            endpoint.push_str(&format!("&endTime={}", end.timestamp_millis()));
        }
        if let Some(lim) = limit {
            let extra = start_time.map_or(0, |_| HISTORY_OVERLAP_ROWS);
            endpoint.push_str(&format!("&limit={}", lim.saturating_add(extra).min(1000)));
        }

        let data: serde_json::Value = self.get(&endpoint).await?;
        let rates_array = data.as_array().ok_or(BinanceError::InvalidResponse)?;

        let mut rates = Vec::new();
        // Dividend payments, charged one second after a regular settlement. They are one-off
        // amounts, not rates over a period, so they keep interval 0 and are not stored.
        let mut dividends = Vec::new();
        for rate_data in rates_array {
            // Use convert_funding_rate_history for the /fapi/v1/fundingRate endpoint
            match self.convert_funding_rate_history(rate_data.clone()) {
                Ok(rate) if rate_data["rateType"] == "Special" => dividends.push(rate),
                Ok(rate) => rates.push(rate),
                Err(e) => warn!("Failed to convert funding rate: {}", e),
            }
        }
        let current = self.funding_interval(&binance_symbol).await?;
        for rate in &mut rates {
            rate.funding_interval = current;
        }
        set_intervals_from_gaps(&mut rates);
        rates.extend(dividends);
        rates.sort_by_key(|r| r.funding_time);
        if let Some(start) = start_time {
            rates.retain(|r| r.funding_time >= start);
        }
        if let Some(lim) = limit {
            rates.truncate(lim as usize);
        }

        Ok(rates)
    }

    async fn get_open_interest(&self, symbol: &str) -> anyhow::Result<OpenInterest> {
        let binance_symbol = denormalize_symbol(&self.parse_symbol(symbol));
        let endpoint = format!("/fapi/v1/openInterest?symbol={}", binance_symbol);
        let data: serde_json::Value = self.get(&endpoint).await?;

        let oi = str_to_decimal(data["openInterest"].as_str().unwrap_or("0"))?;
        let timestamp = data["time"]
            .as_i64()
            .unwrap_or_else(|| Utc::now().timestamp_millis());

        // Get mark price to calculate open value
        let mark_price_endpoint = format!("/fapi/v1/premiumIndex?symbol={}", binance_symbol);
        let mark_data: serde_json::Value = self.get(&mark_price_endpoint).await?;
        let mark_price = str_to_decimal(mark_data["markPrice"].as_str().unwrap_or("0"))?;

        Ok(OpenInterest {
            symbol: normalize_symbol(&binance_symbol),
            open_interest: oi,
            open_value: oi * mark_price,
            timestamp: timestamp_to_datetime(timestamp)?,
        })
    }

    async fn get_klines(
        &self,
        symbol: &str,
        interval: &str,
        start_time: Option<DateTime<Utc>>,
        end_time: Option<DateTime<Utc>>,
        limit: Option<u32>,
    ) -> anyhow::Result<Vec<Kline>> {
        let binance_symbol = denormalize_symbol(&self.parse_symbol(symbol));
        let mut endpoint = format!(
            "/fapi/v1/klines?symbol={}&interval={}",
            binance_symbol, interval
        );

        if let Some(start) = start_time {
            endpoint.push_str(&format!("&startTime={}", start.timestamp_millis()));
        }
        if let Some(end) = end_time {
            endpoint.push_str(&format!("&endTime={}", end.timestamp_millis()));
        }
        if let Some(lim) = limit {
            endpoint.push_str(&format!("&limit={}", lim));
        }

        let data: serde_json::Value = self.get(&endpoint).await?;
        let klines_array = data.as_array().ok_or(BinanceError::InvalidResponse)?;

        let mut klines = Vec::new();
        for kline_data in klines_array {
            if let Some(kline_array) = kline_data.as_array() {
                match self.convert_kline(symbol, interval, kline_array) {
                    Ok(kline) => klines.push(kline),
                    Err(e) => warn!("Failed to convert kline: {}", e),
                }
            }
        }

        Ok(klines)
    }

    async fn get_recent_trades(&self, symbol: &str, limit: u32) -> anyhow::Result<Vec<Trade>> {
        let binance_symbol = denormalize_symbol(&self.parse_symbol(symbol));
        let endpoint = format!("/fapi/v1/trades?symbol={}&limit={}", binance_symbol, limit);
        let data: serde_json::Value = self.get(&endpoint).await?;

        let trades_array = data.as_array().ok_or(BinanceError::InvalidResponse)?;

        let mut trades = Vec::new();
        for trade_data in trades_array {
            match self.convert_trade(trade_data.clone()) {
                Ok(trade) => trades.push(trade),
                Err(e) => warn!("Failed to convert trade: {}", e),
            }
        }

        Ok(trades)
    }

    async fn get_market_stats(&self, symbol: &str) -> anyhow::Result<MarketStats> {
        // Get ticker for price data
        let ticker = self.get_ticker(symbol).await?;

        // Get funding rate
        let funding = self.get_funding_rate(symbol).await?;

        // Get open interest
        let oi = self.get_open_interest(symbol).await?;

        Ok(MarketStats {
            symbol: ticker.symbol.clone(),
            volume_24h: ticker.volume_24h,
            turnover_24h: ticker.turnover_24h,
            open_interest: oi.open_interest,
            funding_rate: funding.funding_rate,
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

    async fn get_all_market_stats(&self) -> anyhow::Result<Vec<MarketStats>> {
        // This is less efficient but works with public API.
        // Binance has no bulk open-interest endpoint (/fapi/v1/openInterest is
        // per-symbol only), and with 400+ futures symbols fetching it for all
        // of them here would be too slow/unpredictable to run on every call.
        // Open interest is left at zero; callers that need it should fetch it
        // per symbol via get_open_interest() for just the symbols they care about.
        let tickers = self.get_all_tickers().await?;

        let stats = tickers
            .into_iter()
            .map(|ticker| MarketStats {
                symbol: ticker.symbol.clone(),
                volume_24h: ticker.volume_24h,
                turnover_24h: ticker.turnover_24h,
                open_interest: Decimal::ZERO,
                funding_rate: Decimal::ZERO,
                last_price: ticker.last_price,
                mark_price: ticker.mark_price,
                index_price: ticker.index_price,
                price_change_24h: ticker.price_change_24h,
                price_change_pct: ticker.price_change_pct,
                high_price_24h: ticker.high_price_24h,
                low_price_24h: ticker.low_price_24h,
                timestamp: ticker.timestamp,
            })
            .collect();

        Ok(stats)
    }

    async fn is_supported(&self, symbol: &str) -> anyhow::Result<bool> {
        self.ensure_cache_initialized().await?;
        Ok(self
            .symbols_cache
            .contains(&self.parse_symbol(symbol))
            .await)
    }
}
