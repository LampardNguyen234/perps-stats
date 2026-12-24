//! Phoenix API types, shared by the REST and WebSocket clients.
//!
//! Verified against live responses on 2026-12-24. Only the fields in use are declared.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Deserializer};

/// Drops float noise: most numbers arrive as JSON floats such as `47687.99999999999`. The
/// smallest price tick is 1e-7.
fn rounded<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Decimal, D::Error> {
    <Decimal as Deserialize>::deserialize(deserializer).map(|value| value.round_dp(9))
}

/// One entry of `/view/exchange/markets`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketInfo {
    /// `BTC`, `kPEPE`
    pub symbol: String,
    pub market_status: String,
    /// Price step in quote lots (1e-6 USDC) per base lot.
    pub tick_size: i64,
    /// A base lot is `10^-base_lots_decimals` units. Negative when it is more than one unit.
    pub base_lots_decimals: i32,
    pub leverage_tiers: Vec<LeverageTier>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeverageTier {
    pub max_leverage: Decimal,
}

/// `/markets/stats/latest`
#[derive(Debug, Deserialize)]
pub struct StatsResponse {
    pub markets: Vec<MarketState>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MarketState {
    pub symbol: String,
    /// Unix milliseconds, as a string.
    pub timestamp_ms: String,
    #[serde(deserialize_with = "rounded")]
    pub mark_price: Decimal,
    #[serde(deserialize_with = "rounded")]
    pub oracle_price: Decimal,
    #[serde(deserialize_with = "rounded")]
    pub prev_day_mark_price: Decimal,
    /// Base quantity.
    #[serde(deserialize_with = "rounded")]
    pub open_interest: Decimal,
    #[serde(deserialize_with = "rounded")]
    pub day_volume_usd: Decimal,
    /// Base quantity.
    #[serde(deserialize_with = "rounded")]
    pub day_volume_base: Decimal,
    /// Hourly rate as a percentage (`0.00125` means 0.00125%), although the docs show a ratio.
    pub current_funding_rate: Decimal,
}

/// `/funding/{symbol}/rates`
#[derive(Debug, Deserialize)]
pub struct FundingHistory {
    /// Oldest first.
    pub rates: Vec<FundingEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FundingEntry {
    /// Unix **seconds**, unlike the query parameters.
    pub timestamp: i64,
    pub funding_rate_percentage: Decimal,
}

/// `/candles_v2/{symbol}`
#[derive(Debug, Deserialize)]
pub struct CandlePage {
    /// Oldest first.
    pub bars: Vec<Candle>,
    pub page: PageInfo,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageInfo {
    pub next_cursor: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Candle {
    /// Open time, Unix milliseconds.
    pub time: i64,
    #[serde(deserialize_with = "rounded")]
    pub open: Decimal,
    #[serde(deserialize_with = "rounded")]
    pub high: Decimal,
    #[serde(deserialize_with = "rounded")]
    pub low: Decimal,
    #[serde(deserialize_with = "rounded")]
    pub close: Decimal,
    /// Base quantity.
    #[serde(deserialize_with = "rounded")]
    pub volume: Decimal,
    /// USD.
    #[serde(deserialize_with = "rounded")]
    pub volume_quote: Decimal,
}

/// `/trades/{symbol}/fills`
#[derive(Debug, Deserialize)]
pub struct FillsResponse {
    /// Newest first.
    pub data: Vec<Fill>,
}

/// One fill, over REST and WebSocket.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Fill {
    pub market_symbol: String,
    /// Signed from the taker's side: positive is a buy.
    #[serde(deserialize_with = "rounded")]
    pub base_qty: Decimal,
    #[serde(deserialize_with = "rounded")]
    pub price: Decimal,
    pub timestamp: DateTime<Utc>,
    /// Shared by every fill of one transaction.
    pub transaction_signature: String,
}

/// A full orderbook, best levels first, from `/view/orderbook/{symbol}` or `l2Book`.
#[derive(Debug, Deserialize)]
pub struct BookData {
    /// Named `coin` on the WebSocket.
    #[serde(alias = "coin")]
    pub symbol: String,
    /// Unix seconds; WebSocket only.
    pub timestamp: Option<i64>,
    pub bids: Vec<BookLevel>,
    pub asks: Vec<BookLevel>,
}

/// `[price, size]`
#[derive(Debug, Deserialize)]
pub struct BookLevel(
    #[serde(deserialize_with = "rounded")] pub Decimal,
    #[serde(deserialize_with = "rounded")] pub Decimal,
);
