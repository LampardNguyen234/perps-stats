use anyhow::{anyhow, Result};
use chrono::{DurationRound, DateTime, TimeZone, Utc};
use perps_core::{
    FundingRate as CoreFundingRate, Kline, Market as CoreMarket, Orderbook, OrderbookLevel, Ticker,
};
use rust_decimal::prelude::FromPrimitive;
use rust_decimal::Decimal;
use std::str::FromStr;

use super::models::{Candlestick, FundingHistoryEntry, FundingRate, Order, OrderBook, OrderBookDetail};

/// Convert Lighter OrderBook to core Market (basic, no leverage data)
pub fn to_market(orderbook: &OrderBook) -> Result<CoreMarket> {
    Ok(CoreMarket {
        symbol: orderbook.symbol.clone(),
        contract: format!("{}-PERP", orderbook.symbol),
        contract_size: Decimal::from(1),
        price_scale: orderbook.supported_price_decimals as i32,
        quantity_scale: orderbook.supported_size_decimals as i32,
        min_order_qty: Decimal::from_str(&orderbook.min_base_amount)?,
        max_order_qty: Decimal::from(1000000),
        min_order_value: Decimal::from_str(&orderbook.min_quote_amount)?,
        max_leverage: Decimal::from(20),
    })
}

/// Convert Lighter OrderBookDetail to core Market (preferred — includes leverage data).
/// min_initial_margin_fraction is raw basis points ×10 (e.g. 1000 = 10% = 10x max leverage).
pub fn to_market_from_detail(detail: &OrderBookDetail) -> Result<CoreMarket> {
    let max_leverage = if detail.min_initial_margin_fraction > 0 {
        let imf = Decimal::new(detail.min_initial_margin_fraction as i64, 4); // /10000
        (Decimal::ONE / imf).round_dp(0)
    } else {
        Decimal::from(20)
    };
    Ok(CoreMarket {
        symbol: detail.symbol.clone(),
        contract: format!("{}-PERP", detail.symbol),
        contract_size: Decimal::from(1),
        price_scale: detail.supported_price_decimals as i32,
        quantity_scale: detail.supported_size_decimals as i32,
        min_order_qty: Decimal::from_str(&detail.min_base_amount)?,
        max_order_qty: Decimal::from(1000000),
        min_order_value: Decimal::from_str(&detail.min_quote_amount)?,
        max_leverage,
    })
}

/// Convert Lighter OrderBookDetail to core Ticker
pub fn to_ticker(detail: &OrderBookDetail) -> Result<Ticker> {
    let last_price = Decimal::from_f64(detail.last_trade_price).unwrap_or_else(|| Decimal::from(0));

    let price_change_pct_raw =
        Decimal::from_f64(detail.daily_price_change).unwrap_or_else(|| Decimal::from(0));

    // Convert percentage to decimal to match other exchanges (e.g., -1.19% -> -0.0119)
    let price_change_pct = price_change_pct_raw / Decimal::from(100);

    let price_change_24h = if last_price > Decimal::ZERO {
        price_change_pct * last_price
    } else {
        Decimal::ZERO
    };

    Ok(Ticker {
        symbol: detail.symbol.clone(),
        last_price,
        mark_price: last_price,  // Use last price as mark price
        index_price: last_price, // Use last price as index price
        best_bid_price: last_price * Decimal::new(9999, 4), // Approximate (99.99% of last)
        best_bid_qty: Decimal::ZERO, // Not provided
        best_ask_price: last_price * Decimal::new(10001, 4), // Approximate (100.01% of last)
        best_ask_qty: Decimal::ZERO, // Not provided
        volume_24h: Decimal::from_f64(detail.daily_base_token_volume)
            .unwrap_or_else(|| Decimal::from(0)),
        turnover_24h: Decimal::from_f64(detail.daily_quote_token_volume)
            .unwrap_or_else(|| Decimal::from(0)),
        open_interest: Decimal::ZERO,
        open_interest_notional: Decimal::ZERO,
        price_change_24h,
        price_change_pct,
        high_price_24h: Decimal::from_f64(detail.daily_price_high)
            .unwrap_or_else(|| Decimal::from(0)),
        low_price_24h: Decimal::from_f64(detail.daily_price_low)
            .unwrap_or_else(|| Decimal::from(0)),
        timestamp: Utc::now(),
    })
}

/// Convert Lighter OrderBookDetail to core Ticker with orderbook data for best bid/ask
pub fn to_ticker_with_orderbook(detail: &OrderBookDetail, orderbook: &Orderbook) -> Result<Ticker> {
    let last_price = Decimal::from_f64(detail.last_trade_price).unwrap_or_else(|| Decimal::from(0));

    let price_change_pct_raw =
        Decimal::from_f64(detail.daily_price_change).unwrap_or_else(|| Decimal::from(0));

    // Convert percentage to decimal to match other exchanges (e.g., -1.19% -> -0.0119)
    let price_change_pct = price_change_pct_raw / Decimal::from(100);

    let price_change_24h = if last_price > Decimal::ZERO {
        price_change_pct * last_price
    } else {
        Decimal::ZERO
    };

    // Extract best bid/ask from orderbook
    let (best_bid_price, best_bid_qty) = if let Some(best_bid) = orderbook.bids.first() {
        (best_bid.price, best_bid.quantity)
    } else {
        (last_price * Decimal::new(9999, 4), Decimal::ZERO) // Fallback
    };

    let (best_ask_price, best_ask_qty) = if let Some(best_ask) = orderbook.asks.first() {
        (best_ask.price, best_ask.quantity)
    } else {
        (last_price * Decimal::new(10001, 4), Decimal::ZERO) // Fallback
    };

    let open_interest = Decimal::from_f64(detail.open_interest).unwrap();

    Ok(Ticker {
        symbol: detail.symbol.clone(),
        last_price,
        mark_price: last_price,  // Use last price as mark price
        index_price: last_price, // Use last price as index price
        best_bid_price,
        best_bid_qty,
        best_ask_price,
        best_ask_qty,
        volume_24h: Decimal::from_f64(detail.daily_base_token_volume)
            .unwrap_or_else(|| Decimal::from(0)),
        turnover_24h: Decimal::from_f64(detail.daily_quote_token_volume)
            .unwrap_or_else(|| Decimal::from(0)),
        open_interest,
        open_interest_notional: open_interest * last_price,
        price_change_24h,
        price_change_pct,
        high_price_24h: Decimal::from_f64(detail.daily_price_high)
            .unwrap_or_else(|| Decimal::from(0)),
        low_price_24h: Decimal::from_f64(detail.daily_price_low)
            .unwrap_or_else(|| Decimal::from(0)),
        timestamp: Utc::now(),
    })
}

/// Convert Lighter orders to core Orderbook
pub fn to_orderbook(symbol: &str, bids: &[Order], asks: &[Order]) -> Result<Orderbook> {
    let mut bid_levels: Vec<OrderbookLevel> = Vec::new();
    let mut ask_levels: Vec<OrderbookLevel> = Vec::new();

    // Convert bids
    for bid in bids {
        let price = Decimal::from_str(&bid.price)?;
        let quantity = Decimal::from_str(&bid.remaining_base_amount)?;

        bid_levels.push(OrderbookLevel { price, quantity });
    }

    // Convert asks
    for ask in asks {
        let price = Decimal::from_str(&ask.price)?;
        let quantity = Decimal::from_str(&ask.remaining_base_amount)?;

        ask_levels.push(OrderbookLevel { price, quantity });
    }

    // Sort bids descending (highest first)
    bid_levels.sort_by(|a, b| b.price.cmp(&a.price));

    // Sort asks ascending (lowest first)
    ask_levels.sort_by(|a, b| a.price.cmp(&b.price));

    Ok(Orderbook {
        symbol: symbol.to_string(),
        bids: bid_levels,
        asks: ask_levels,
        timestamp: Utc::now(),
    })
}

/// Convert Lighter FundingRate to core FundingRate
///
/// `/funding-rates` quotes every rate per 8 hours, to compare exchanges, while Lighter charges an
/// eighth of it every hour. Return the hourly charge, as the funding history does.
pub fn to_funding_rate(fr: &FundingRate) -> Result<CoreFundingRate> {
    let funding_rate = Decimal::from_f64(fr.rate)
        .ok_or_else(|| anyhow!("Invalid funding rate value '{}'", fr.rate))?
        / Decimal::from(8);
    let now = Utc::now();
    Ok(CoreFundingRate {
        symbol: fr.symbol.clone(),
        funding_rate,
        predicted_rate: funding_rate,
        funding_time: now,
        next_funding_time: now.duration_trunc(chrono::Duration::hours(1))?
            + chrono::Duration::hours(1),
        funding_interval: 1,
        funding_rate_cap_floor: Decimal::from_str("0.75").unwrap_or(Decimal::ZERO),
    })
}

/// Convert a `/fundings` history entry to a core FundingRate. The resolution
/// used to fetch the entry (1h) doubles as its funding_interval: each entry is
/// one settlement, not an 8h-bucketed rate like the live `/funding-rates` feed.
pub fn to_funding_rate_history(symbol: &str, entry: &FundingHistoryEntry) -> Result<CoreFundingRate> {
    let funding_time = Utc
        .timestamp_opt(entry.timestamp, 0)
        .single()
        .ok_or_else(|| anyhow!("Invalid funding timestamp {}", entry.timestamp))?;
    let rate_pct: f64 = entry
        .rate
        .parse()
        .map_err(|_| anyhow!("Invalid funding rate value '{}'", entry.rate))?;
    let magnitude = Decimal::from_f64(rate_pct / 100.0).unwrap_or(Decimal::ZERO);
    // `rate` has no sign: `direction` names the side that pays.
    let funding_rate = match entry.direction.as_str() {
        "long" => magnitude,
        "short" => -magnitude,
        other => return Err(anyhow!("Unknown funding direction '{}'", other)),
    };

    Ok(CoreFundingRate {
        symbol: symbol.to_string(),
        funding_rate,
        predicted_rate: funding_rate,
        funding_time,
        next_funding_time: funding_time + chrono::Duration::hours(1),
        funding_interval: 1,
        funding_rate_cap_floor: Decimal::from_str("0.75").unwrap_or(Decimal::ZERO),
    })
}

/// Convert millisecond timestamp to DateTime<Utc>
fn timestamp_to_datetime(timestamp_ms: i64) -> DateTime<Utc> {
    Utc.timestamp_millis_opt(timestamp_ms)
        .single()
        .unwrap_or_else(Utc::now)
}

/// Convert Lighter Candlestick to core Kline
pub fn to_kline(symbol: &str, interval: &str, cs: &Candlestick) -> Result<Kline> {
    let open_time = timestamp_to_datetime(cs.timestamp);
    // Estimate close time based on interval
    let close_time = estimate_close_time(&open_time, interval);

    Ok(Kline {
        symbol: symbol.to_string(),
        interval: interval.to_string(),
        open_time,
        close_time,
        open: Decimal::from_f64(cs.open).unwrap_or_else(|| Decimal::from(0)),
        high: Decimal::from_f64(cs.high).unwrap_or_else(|| Decimal::from(0)),
        low: Decimal::from_f64(cs.low).unwrap_or_else(|| Decimal::from(0)),
        close: Decimal::from_f64(cs.close).unwrap_or_else(|| Decimal::from(0)),
        volume: Decimal::from_f64(cs.volume0).unwrap_or_else(|| Decimal::from(0)),
        turnover: Decimal::from_f64(cs.volume1).unwrap_or_else(|| Decimal::from(0)),
    })
}

/// Estimate close time based on interval
fn estimate_close_time(open_time: &DateTime<Utc>, interval: &str) -> DateTime<Utc> {
    let duration = match interval {
        "1m" => chrono::Duration::minutes(1),
        "3m" => chrono::Duration::minutes(3),
        "5m" => chrono::Duration::minutes(5),
        "15m" => chrono::Duration::minutes(15),
        "30m" => chrono::Duration::minutes(30),
        "1h" => chrono::Duration::hours(1),
        "2h" => chrono::Duration::hours(2),
        "4h" => chrono::Duration::hours(4),
        "6h" => chrono::Duration::hours(6),
        "8h" => chrono::Duration::hours(8),
        "12h" => chrono::Duration::hours(12),
        "1d" => chrono::Duration::days(1),
        "1w" => chrono::Duration::weeks(1),
        _ => chrono::Duration::hours(1), // Default to 1 hour
    };

    *open_time + duration
}

#[cfg(test)]
mod tests {
    use super::*;
    fn history(rate: &str, direction: &str) -> Result<CoreFundingRate> {
        let entry = FundingHistoryEntry {
            timestamp: 1798153200,
            value: "0.0001".into(),
            rate: rate.into(),
            direction: direction.into(),
        };
        to_funding_rate_history("BTC", &entry)
    }

    #[test]
    fn funding_history_is_signed_by_direction() {
        let rate = Decimal::from_str("0.000371").unwrap();
        assert_eq!(history("0.0371", "long").unwrap().funding_rate, rate);
        assert_eq!(history("0.0371", "short").unwrap().funding_rate, -rate);
        assert!(history("0.0371", "?").is_err());
    }
}
