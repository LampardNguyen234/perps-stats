//! Ondo Perps API response types, shared by the REST and WebSocket clients.
//!
//! Verified against live responses on 2026-12-24. Only the fields in use are declared.
//! Numbers are JSON strings, except in `/history` where they are JSON numbers; `Decimal`
//! deserializes from both.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;

/// Wrapper around every REST response except `/history`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Envelope<T> {
    pub result: T,
    pub page_info: Option<PageInfo>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageInfo {
    /// Empty on the last page.
    pub next_cursor: String,
}

/// `GET /v1/markets`. The spot section is ignored.
#[derive(Debug, Deserialize)]
pub struct MarketsResult {
    pub perps: PerpsMarkets,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PerpsMarkets {
    pub trading_pairs: Vec<TradingPair>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TradingPair {
    pub market: String,
    pub base_increment: Decimal,
    pub quote_increment: Decimal,
    pub margin_info: Vec<MarginBracket>,
    /// Left out for live markets. Disabled ones still report `tradingState: TRADING`.
    #[serde(default)]
    pub disabled: bool,
    pub trading_state: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarginBracket {
    pub max_leverage: Decimal,
}

/// One entry of `GET /v1/perps/contracts`. Has no mark price and no bid/ask sizes.
///
/// Its `indexPrice` is deliberately left out: it was frozen on every market when checked
/// (2026-12-24). [`MarkPrice::oracle_price`] is the live value.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Contract {
    pub market: String,
    pub disabled: bool,
    pub last_price: Decimal,
    /// Base quantity.
    pub base_volume: Decimal,
    /// USD. Computed by Ondo as `baseVolume * lastPrice`, so an estimate.
    pub quote_volume: Decimal,
    pub bid: Decimal,
    pub ask: Decimal,
    pub high: Decimal,
    pub low: Decimal,
    /// Base quantity.
    pub open_interest: Decimal,
    pub open_interest_usd: Decimal,
    /// Estimate for the hour in progress, as a decimal ratio. The API's `fundingRate` is the
    /// rate of the last settled hour instead, which other exchanges do not report as current.
    pub next_funding_rate: Decimal,
    pub next_funding_rate_timestamp: DateTime<Utc>,
    /// A percentage (`-0.11` means -0.11%), not a ratio.
    pub price_change_percent: Decimal,
}

/// One value of the market-keyed map in `GET /v1/perps/mark_prices`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarkPrice {
    pub mark_price: Decimal,
    pub oracle_price: Decimal,
    pub last_updated_time: DateTime<Utc>,
}

/// `[price, size]`
pub type BookLevel = (Decimal, Decimal);

/// `GET /v1/perps/depth`, and one `data` entry of the `depthBooksPerps` channel.
#[derive(Debug, Deserialize)]
pub struct BookData {
    pub market: String,
    pub time: DateTime<Utc>,
    pub bids: Vec<BookLevel>,
    pub asks: Vec<BookLevel>,
}

/// One entry of `GET /v1/perps/trades`, and of the `tradesPerps` channel's `data`.
#[derive(Debug, Deserialize)]
pub struct TradeData {
    pub id: String,
    pub market: String,
    pub price: Decimal,
    pub size: Decimal,
    /// Taker side.
    pub aggressor_side: Side,
    pub time: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Buy,
    Sell,
}

/// One entry of `GET /v1/perps/funding_rate_history`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FundingHistoryEntry {
    pub time: DateTime<Utc>,
    pub funding_rate: Decimal,
}

/// `GET /v1/perps/history`: parallel arrays, oldest first.
#[derive(Debug, Deserialize)]
pub struct History {
    /// Bar open times, Unix seconds.
    #[serde(rename = "t")]
    pub time: Vec<i64>,
    #[serde(rename = "o")]
    pub open: Vec<Decimal>,
    #[serde(rename = "h")]
    pub high: Vec<Decimal>,
    #[serde(rename = "l")]
    pub low: Vec<Decimal>,
    #[serde(rename = "c")]
    pub close: Vec<Decimal>,
    /// Base quantity.
    #[serde(rename = "v")]
    pub volume: Vec<Decimal>,
}
