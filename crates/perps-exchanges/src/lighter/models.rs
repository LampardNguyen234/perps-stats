use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct LighterResponse<T> {
    pub code: i32,
    #[serde(flatten)]
    pub data: T,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct OrderBooksResponse {
    pub order_books: Vec<OrderBook>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct OrderBook {
    pub symbol: String,
    pub market_id: u64,
    pub status: String,
    pub taker_fee: String,
    pub maker_fee: String,
    pub liquidation_fee: String,
    pub min_base_amount: String,
    pub min_quote_amount: String,
    pub order_quote_limit: String,
    pub supported_size_decimals: u8,
    pub supported_price_decimals: u8,
    pub supported_quote_decimals: u8,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct OrderBookDetailsResponse {
    pub order_book_details: Vec<OrderBookDetail>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct OrderBookDetail {
    pub symbol: String,
    pub market_id: u64,
    pub market_type: String,
    pub status: String,
    pub taker_fee: String,
    pub maker_fee: String,
    pub liquidation_fee: String,
    pub min_base_amount: String,
    pub min_quote_amount: String,
    pub order_quote_limit: String,
    pub supported_size_decimals: u8,
    pub supported_price_decimals: u8,
    pub supported_quote_decimals: u8,
    pub size_decimals: u8,
    pub price_decimals: u8,
    pub quote_multiplier: u64,
    pub default_initial_margin_fraction: u64,
    pub min_initial_margin_fraction: u64,
    pub maintenance_margin_fraction: u64,
    pub closeout_margin_fraction: u64,
    pub last_trade_price: f64,
    pub daily_trades_count: u64,
    pub daily_base_token_volume: f64,
    pub daily_quote_token_volume: f64,
    pub daily_price_low: f64,
    pub daily_price_high: f64,
    pub daily_price_change: f64,
    pub open_interest: f64,
    #[serde(default)]
    pub market_config: MarketConfig,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct MarketConfig {
    #[serde(default)]
    pub force_reduce_only: bool,
}

impl OrderBookDetail {
    /// Eligibility for current market collection, independent of trading activity.
    pub fn exclusion_reason(&self) -> Option<&'static str> {
        if self.market_type != "perp" {
            Some("not_perpetual")
        } else if self.status != "active" {
            Some("inactive")
        } else if self.market_config.force_reduce_only {
            Some("reduce_only")
        } else {
            None
        }
    }

    pub fn is_collectable(&self) -> bool {
        self.exclusion_reason().is_none()
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct OrderBookOrdersResponse {
    pub total_bids: u64,
    pub total_asks: u64,
    #[serde(default)]
    pub bids: Vec<Order>,
    #[serde(default)]
    pub asks: Vec<Order>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Order {
    pub order_index: u64,
    pub order_id: String,
    pub owner_account_index: u64,
    pub initial_base_amount: String,
    pub remaining_base_amount: String,
    pub price: String,
    pub order_expiry: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FundingRatesResponse {
    pub funding_rates: Vec<FundingRate>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FundingRate {
    pub market_id: u64,
    pub exchange: String,
    pub symbol: String,
    pub rate: f64,
}

// GET /fundings (see https://docs.lighter.xyz/api/funding/fundings). Unlike
// /funding-rates above, `rate` here is a plain percentage (e.g. "0.0012" means
// 0.0012%), not a fraction.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FundingsResponse {
    pub resolution: String,
    pub fundings: Vec<FundingHistoryEntry>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FundingHistoryEntry {
    /// Unix seconds (the request's start/end timestamps are milliseconds).
    pub timestamp: i64,
    pub value: String,
    pub rate: String,
    pub direction: String,
}

// Lighter renamed /candlesticks -> /candles and shortened the response field
// names (see https://apidocs.lighter.xyz/reference/candles); the old
// "resolution"/"candlesticks"/"timestamp"/... names 403 at the CDN now.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct CandlesticksResponse {
    #[serde(rename = "r")]
    pub resolution: String,
    #[serde(rename = "c")]
    pub candlesticks: Vec<Candlestick>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Candlestick {
    #[serde(rename = "t")]
    pub timestamp: i64, // milliseconds
    #[serde(rename = "o")]
    pub open: f64,
    #[serde(rename = "h")]
    pub high: f64,
    #[serde(rename = "l")]
    pub low: f64,
    #[serde(rename = "c")]
    pub close: f64,
    #[serde(rename = "v")]
    pub volume0: f64, // base volume
    #[serde(rename = "V")]
    pub volume1: f64, // quote volume
    #[serde(rename = "i")]
    pub last_trade_id: u64,
}
