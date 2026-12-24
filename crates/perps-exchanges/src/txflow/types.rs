//! TxFlow API types, shared by the REST and WebSocket clients.
//!
//! Verified against live responses on 2026-12-24. Only the fields in use are declared.
//! Prices and sizes are JSON strings.

use rust_decimal::Decimal;
use serde::{Deserialize, Deserializer};

/// Wrapper around every `/info` response, sent only with the `x-api-version` header.
#[derive(Debug, Deserialize)]
pub struct Envelope<T> {
    pub success: bool,
    pub data: Option<T>,
    /// Set on failure.
    pub message: Option<String>,
}

/// `perpMeta`
#[derive(Debug, Deserialize)]
pub struct PerpMeta {
    pub universe: Vec<Instrument>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Instrument {
    /// `BTC-USDC`
    pub name: String,
    /// Every other call names a market by this id.
    pub index: u32,
    pub price_tick: Decimal,
    /// Smallest size step.
    pub base_precision: Decimal,
    pub max_leverage: u32,
    /// Base units; left out when uncapped.
    pub max_limit_order_size: Option<Decimal>,
    pub halt_trading: bool,
    pub delisted: bool,
}

/// `activeAssetCtx`. An unknown id gives empty strings rather than an error, and markets that
/// never traded can lack a last price; both read as zero.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetCtx {
    /// USD.
    #[serde(deserialize_with = "empty_as_zero")]
    pub day_ntl_vlm: Decimal,
    /// Base quantity.
    #[serde(deserialize_with = "empty_as_zero")]
    pub coin_vlm: Decimal,
    #[serde(deserialize_with = "empty_as_zero")]
    pub prev_day_px: Decimal,
    #[serde(deserialize_with = "empty_as_zero")]
    pub last_price: Decimal,
    #[serde(deserialize_with = "empty_as_zero")]
    pub day_high_px: Decimal,
    #[serde(deserialize_with = "empty_as_zero")]
    pub day_low_px: Decimal,
    /// Base quantity.
    #[serde(deserialize_with = "empty_as_zero")]
    pub open_interest: Decimal,
    #[serde(deserialize_with = "empty_as_zero")]
    pub oracle_px: Decimal,
    #[serde(deserialize_with = "empty_as_zero")]
    pub mark_px: Decimal,
    /// Unix milliseconds.
    pub block_time: i64,
    pub node_ctx: Option<NodeCtx>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeCtx {
    /// A percentage (`0.00125` means 0.00125%), not a ratio.
    pub funding: Decimal,
    /// Unix milliseconds.
    pub next_funding_time: i64,
    /// Unix milliseconds.
    pub prev_funding_time: i64,
}

fn empty_as_zero<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Decimal, D::Error> {
    let text = String::deserialize(deserializer)?;
    if text.is_empty() {
        return Ok(Decimal::ZERO);
    }
    text.parse().map_err(serde::de::Error::custom)
}

/// One entry of `trades`, over REST and WebSocket.
#[derive(Debug, Deserialize)]
pub struct TradeData {
    pub tid: u64,
    /// `BTC-USDC`. The `coin` field is not used: REST and WebSocket fill it differently.
    pub symbol: String,
    pub px: Decimal,
    pub sz: Decimal,
    /// Taker side.
    pub side: Side,
    /// Unix milliseconds.
    pub time: i64,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub enum Side {
    #[serde(rename = "B")]
    Buy,
    #[serde(rename = "A")]
    Sell,
}

/// One entry of `candleSnapshot`.
#[derive(Debug, Deserialize)]
pub struct Candle {
    /// Open time, Unix milliseconds.
    #[serde(rename = "t")]
    pub open_time: i64,
    #[serde(rename = "o")]
    pub open: Decimal,
    #[serde(rename = "h")]
    pub high: Decimal,
    #[serde(rename = "l")]
    pub low: Decimal,
    #[serde(rename = "c")]
    pub close: Decimal,
    /// Base quantity.
    #[serde(rename = "v")]
    pub volume: Decimal,
}

/// `data` of an `l2BookDepth` frame.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookFrame {
    /// `BTC-USDC`
    pub coin: String,
    #[serde(rename = "type")]
    pub kind: BookFrameKind,
    pub seq: u64,
    /// `seq` of the previous frame; null on snapshots.
    pub prev_seq: Option<u64>,
    /// Unix milliseconds.
    pub time: i64,
    /// Bids, then asks.
    pub levels: [Vec<BookLevel>; 2],
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BookFrameKind {
    Snapshot,
    Delta,
}

#[derive(Debug, Deserialize)]
pub struct BookLevel {
    pub px: Decimal,
    /// Total size at this price. Zero in a delta removes the level.
    pub sz: Decimal,
}
