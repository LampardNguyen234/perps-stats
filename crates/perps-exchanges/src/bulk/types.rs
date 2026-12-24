//! Bulk API response types, shared by the REST and WebSocket clients.
//!
//! Field names were verified against live responses on 2026-12-24. Only the fields in use are
//! declared, since Bulk still renames fields between releases.

use rust_decimal::Decimal;
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use std::str::FromStr;

/// Bulk sends native JSON numbers; strings are accepted too, in case the encoding changes.
///
/// Numbers go through their shortest text form rather than `Decimal::from_f64`, so a wire
/// value of `47137.94` stays exactly `47137.94`.
fn value_to_decimal(value: &Value) -> Result<Decimal, String> {
    let text = match value {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        other => return Err(format!("expected a number, got {other}")),
    };
    Decimal::from_str(&text)
        .or_else(|_| Decimal::from_scientific(&text))
        .or_else(|_| {
            // Tiny values (seen live: 1.6342482922482304e-13) need more than the 28 decimals
            // a `Decimal` holds, so round them instead of rejecting the whole response.
            let rounded = format!("{:.28}", text.parse::<f64>().map_err(|e| e.to_string())?);
            Decimal::from_str(&rounded).map_err(|e| e.to_string())
        })
        .map_err(|e: String| format!("cannot parse {text:?} as decimal: {e}"))
}

fn de_decimal<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Decimal, D::Error> {
    value_to_decimal(&Value::deserialize(deserializer)?).map_err(serde::de::Error::custom)
}

/// One entry of `GET /exchangeInfo`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketInfo {
    pub symbol: String,
    /// `TRADING`, `SUSPENDED` or `CLOSED`.
    pub status: String,
    pub price_precision: i32,
    pub size_decimals: i32,
    #[serde(deserialize_with = "de_decimal")]
    pub size_increment: Decimal,
    #[serde(deserialize_with = "de_decimal")]
    pub min_notional: Decimal,
    #[serde(deserialize_with = "de_decimal")]
    pub max_leverage: Decimal,
}

/// `GET /ticker/{symbol}`, and `data.ticker` on the WebSocket. Carries no bid/ask.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TickerData {
    pub symbol: String,
    #[serde(deserialize_with = "de_decimal")]
    pub price_change: Decimal,
    /// A percentage (`-0.457` means -0.457%), not a ratio.
    #[serde(deserialize_with = "de_decimal")]
    pub price_change_percent: Decimal,
    #[serde(deserialize_with = "de_decimal")]
    pub last_price: Decimal,
    #[serde(deserialize_with = "de_decimal")]
    pub high_price: Decimal,
    #[serde(deserialize_with = "de_decimal")]
    pub low_price: Decimal,
    /// Base quantity.
    #[serde(deserialize_with = "de_decimal")]
    pub volume: Decimal,
    /// USD. Computed by Bulk as `volume * lastPrice`, so an estimate.
    #[serde(deserialize_with = "de_decimal")]
    pub quote_volume: Decimal,
    #[serde(deserialize_with = "de_decimal")]
    pub mark_price: Decimal,
    #[serde(deserialize_with = "de_decimal")]
    pub oracle_price: Decimal,
    /// One-sided, in base units. (`/stats` reports twice this value.)
    #[serde(deserialize_with = "de_decimal")]
    pub open_interest: Decimal,
    /// Hourly rate as a decimal ratio.
    #[serde(deserialize_with = "de_decimal")]
    pub funding_rate: Decimal,
    /// Unix nanoseconds.
    pub timestamp: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BookLevel {
    #[serde(rename = "px", deserialize_with = "de_decimal")]
    pub price: Decimal,
    #[serde(rename = "sz", deserialize_with = "de_decimal")]
    pub size: Decimal,
}

/// `GET /l2book`, and `data.book` on the WebSocket.
#[derive(Debug, Clone, Deserialize)]
pub struct BookData {
    pub symbol: String,
    /// `[bids, asks]`.
    pub levels: [Vec<BookLevel>; 2],
    /// Unix nanoseconds.
    pub timestamp: i64,
}

/// One entry of `data.trades` on the WebSocket (there is no REST equivalent).
#[derive(Debug, Clone, Deserialize)]
pub struct TradeData {
    #[serde(rename = "s")]
    pub symbol: String,
    #[serde(rename = "px", deserialize_with = "de_decimal")]
    pub price: Decimal,
    #[serde(rename = "sz", deserialize_with = "de_decimal")]
    pub size: Decimal,
    /// Unix milliseconds.
    pub time: i64,
    #[serde(rename = "side")]
    pub taker_is_buyer: bool,
    pub maker: String,
    pub taker: String,
}

/// One entry of `GET /klines`.
#[derive(Debug, Clone, Deserialize)]
pub struct KlineData {
    /// Unix milliseconds.
    #[serde(rename = "t")]
    pub open_time: i64,
    /// Unix milliseconds.
    #[serde(rename = "T")]
    pub close_time: i64,
    #[serde(rename = "o", deserialize_with = "de_decimal")]
    pub open: Decimal,
    #[serde(rename = "h", deserialize_with = "de_decimal")]
    pub high: Decimal,
    #[serde(rename = "l", deserialize_with = "de_decimal")]
    pub low: Decimal,
    #[serde(rename = "c", deserialize_with = "de_decimal")]
    pub close: Decimal,
    /// Base quantity.
    #[serde(rename = "v", deserialize_with = "de_decimal")]
    pub volume: Decimal,
}

/// One page of `GET /markets/{symbol}/funding-rates` (Portfolio API), oldest first.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FundingHistoryPage {
    pub rates: Vec<FundingHistoryEntry>,
    /// Cursor for the next page; `None` on the last one.
    pub next_after: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FundingHistoryEntry {
    pub observed_at: chrono::DateTime<chrono::Utc>,
    #[serde(deserialize_with = "de_decimal")]
    pub funding_rate: Decimal,
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use serde_json::json;

    #[test]
    fn test_numbers_stay_exact_and_strings_are_accepted() {
        assert_eq!(value_to_decimal(&json!(47137.94)).unwrap(), dec!(47137.94));
        assert_eq!(
            value_to_decimal(&json!("47137.94")).unwrap(),
            dec!(47137.94)
        );
        assert_eq!(value_to_decimal(&json!(1e-8)).unwrap(), dec!(0.00000001));
        assert_eq!(value_to_decimal(&json!(40)).unwrap(), dec!(40));
        assert!(value_to_decimal(&json!(null)).is_err());
        assert!(value_to_decimal(&json!("abc")).is_err());
    }

    #[test]
    fn test_value_beyond_decimal_scale_is_rounded_not_rejected() {
        // Live AAVE-USD volume, 2026-12-24.
        let v = value_to_decimal(&json!(1.6342482922482304e-13)).unwrap();
        assert!(v > dec!(0.0000000000001634) && v < dec!(0.0000000000001635));
    }
}
