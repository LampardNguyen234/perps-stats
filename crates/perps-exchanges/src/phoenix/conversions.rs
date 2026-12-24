use super::types::*;
use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Duration, DurationRound, Utc};
use perps_core::{
    FundingRate, Kline, Market, MarketStats, OpenInterest, OrderSide, Orderbook, OrderbookLevel,
    Ticker, Trade,
};
use rust_decimal::Decimal;

const RATIO_DP: u32 = 8;
const USD_DP: u32 = 2;
/// USDC has 6 decimals, so a quote lot is 1e-6 USDC.
const QUOTE_LOT_DECIMALS: i32 = 6;
/// Funding settles every hour, on the hour, on every market.
const FUNDING_INTERVAL_HOURS: i64 = 1;

// ---- symbols (free functions, shared by the REST and WebSocket clients) ----

/// Global symbol to Phoenix market: `"BTC"` -> `"BTC"`, `"XAU"` -> `"GOLD"`, `"KPEPE"` ->
/// `"kPEPE"`. Idempotent. Mixed-case names exist only as aliases.
pub fn phoenix_parse_symbol(symbol: &str) -> String {
    match crate::symbol_aliases::resolve_alias_exact("phoenix", symbol) {
        Some(market) => market.to_string(),
        None => symbol.to_uppercase(),
    }
}

/// Inverse of [`phoenix_parse_symbol`].
pub fn phoenix_normalize_symbol(market: &str) -> String {
    crate::symbol_aliases::unresolve_alias("phoenix", market).to_uppercase()
}

/// Candle length for a supported interval. Phoenix uses the project's interval names.
pub fn interval_duration(interval: &str) -> Result<Duration> {
    Ok(match interval {
        "1m" => Duration::minutes(1),
        "5m" => Duration::minutes(5),
        "15m" => Duration::minutes(15),
        "30m" => Duration::minutes(30),
        "1h" => Duration::hours(1),
        "4h" => Duration::hours(4),
        "1d" => Duration::days(1),
        other => bail!(
            "Phoenix does not support kline interval {other} (supported: 1m, 5m, 15m, 30m, 1h, \
             4h, 1d)"
        ),
    })
}

/// Cuts rows sorted oldest first: with a start time the caller pages forward, so the oldest
/// are kept, otherwise the newest.
pub fn apply_limit<T>(rows: &mut Vec<T>, limit: Option<u32>, has_start: bool) {
    let Some(limit) = limit.map(|l| l as usize) else {
        return;
    };
    if has_start {
        rows.truncate(limit);
    } else {
        rows.drain(..rows.len().saturating_sub(limit));
    }
}

fn seconds(value: i64) -> Result<DateTime<Utc>> {
    DateTime::from_timestamp(value, 0).ok_or_else(|| anyhow!("invalid timestamp: {value}"))
}

fn state_time(s: &MarketState) -> Result<DateTime<Utc>> {
    let millis = s.timestamp_ms.parse().context("invalid timestamp_ms")?;
    DateTime::from_timestamp_millis(millis).ok_or_else(|| anyhow!("invalid timestamp: {millis}"))
}

/// `value * 10^exponent`
fn scaled(value: i64, exponent: i32) -> Decimal {
    if exponent < 0 {
        Decimal::new(value, exponent.unsigned_abs()).normalize()
    } else {
        Decimal::from(value) * Decimal::from(10i64.pow(exponent.unsigned_abs()))
    }
}

// ---- domain types ----

pub fn to_market(m: &MarketInfo) -> Market {
    let price_step = scaled(m.tick_size, m.base_lots_decimals - QUOTE_LOT_DECIMALS);
    Market {
        symbol: phoenix_normalize_symbol(&m.symbol),
        contract: m.symbol.clone(),
        contract_size: Decimal::ONE,
        price_scale: price_step.scale() as i32,
        quantity_scale: m.base_lots_decimals.max(0),
        min_order_qty: scaled(1, -m.base_lots_decimals),
        max_order_qty: Decimal::ZERO,   // Not published
        min_order_value: Decimal::ZERO, // Not published
        // The first tier is the smallest position size, with the highest leverage.
        max_leverage: m
            .leverage_tiers
            .first()
            .map(|t| t.max_leverage)
            .unwrap_or_default(),
    }
}

/// 24h change as `(ratio, absolute)`; zero if the market has no price from 24h ago.
fn price_change(s: &MarketState) -> (Decimal, Decimal) {
    if s.prev_day_mark_price.is_zero() {
        return (Decimal::ZERO, Decimal::ZERO);
    }
    let absolute = s.mark_price - s.prev_day_mark_price;
    (
        (absolute / s.prev_day_mark_price).round_dp(RATIO_DP),
        absolute,
    )
}

fn open_interest_notional(s: &MarketState) -> Decimal {
    (s.open_interest * s.mark_price).round_dp(USD_DP)
}

/// Phoenix publishes no last price, so the mark price stands in for it, and no 24h high or low.
/// Without `book`, bid and ask are zero.
pub fn to_ticker(s: &MarketState, book: Option<&Orderbook>) -> Result<Ticker> {
    let (price_change_pct, price_change_24h) = price_change(s);
    Ok(Ticker {
        symbol: phoenix_normalize_symbol(&s.symbol),
        last_price: s.mark_price,
        mark_price: s.mark_price,
        index_price: s.oracle_price,
        best_bid_price: book.and_then(|b| b.best_bid()).unwrap_or_default(),
        best_bid_qty: book.and_then(|b| b.best_bid_qty()).unwrap_or_default(),
        best_ask_price: book.and_then(|b| b.best_ask()).unwrap_or_default(),
        best_ask_qty: book.and_then(|b| b.best_ask_qty()).unwrap_or_default(),
        volume_24h: s.day_volume_base,
        turnover_24h: s.day_volume_usd.round_dp(USD_DP),
        open_interest: s.open_interest,
        open_interest_notional: open_interest_notional(s),
        price_change_24h,
        price_change_pct,
        high_price_24h: Decimal::ZERO,
        low_price_24h: Decimal::ZERO,
        timestamp: state_time(s)?,
    })
}

pub fn to_market_stats(s: &MarketState) -> Result<MarketStats> {
    let (price_change_pct, price_change_24h) = price_change(s);
    Ok(MarketStats {
        symbol: phoenix_normalize_symbol(&s.symbol),
        volume_24h: s.day_volume_base,
        turnover_24h: s.day_volume_usd.round_dp(USD_DP),
        open_interest: s.open_interest,
        funding_rate: s.current_funding_rate / Decimal::ONE_HUNDRED,
        last_price: s.mark_price,
        mark_price: s.mark_price,
        index_price: s.oracle_price,
        price_change_24h,
        price_change_pct,
        high_price_24h: Decimal::ZERO,
        low_price_24h: Decimal::ZERO,
        timestamp: state_time(s)?,
    })
}

pub fn to_open_interest(s: &MarketState) -> Result<OpenInterest> {
    Ok(OpenInterest {
        symbol: phoenix_normalize_symbol(&s.symbol),
        open_interest: s.open_interest,
        open_value: open_interest_notional(s),
        timestamp: state_time(s)?,
    })
}

fn funding_rate(
    symbol: String,
    percentage: Decimal,
    funding_time: DateTime<Utc>,
    next_funding_time: DateTime<Utc>,
) -> FundingRate {
    let rate = percentage / Decimal::ONE_HUNDRED;
    FundingRate {
        symbol,
        funding_rate: rate,
        predicted_rate: rate,
        funding_time,
        next_funding_time,
        funding_interval: FUNDING_INTERVAL_HOURS as i32,
        // Caps differ per market and are not part of these responses.
        funding_rate_cap_floor: Decimal::ZERO,
    }
}

/// The live estimate for the hour in progress.
pub fn to_funding_rate(s: &MarketState) -> Result<FundingRate> {
    let now = state_time(s)?;
    let interval = Duration::hours(FUNDING_INTERVAL_HOURS);
    Ok(funding_rate(
        phoenix_normalize_symbol(&s.symbol),
        s.current_funding_rate,
        now,
        now.duration_trunc(interval)? + interval,
    ))
}

pub fn history_to_funding_rate(entry: &FundingEntry, symbol: &str) -> Result<FundingRate> {
    let settled_at = seconds(entry.timestamp)?;
    Ok(funding_rate(
        symbol.to_string(),
        entry.funding_rate_percentage,
        settled_at,
        settled_at + Duration::hours(FUNDING_INTERVAL_HOURS),
    ))
}

pub fn to_trade(f: Fill) -> Trade {
    Trade {
        // Phoenix has no fill id. One transaction can fill at several prices, so the signature
        // alone is not unique; fills equal in price and size as well are rare (about 1 in 1000).
        id: format!("{}:{}:{}", f.transaction_signature, f.price, f.base_qty),
        symbol: phoenix_normalize_symbol(&f.market_symbol),
        price: f.price,
        quantity: f.base_qty.abs(),
        side: if f.base_qty.is_sign_negative() {
            OrderSide::Sell
        } else {
            OrderSide::Buy
        },
        timestamp: f.timestamp,
    }
}

pub fn to_kline(c: &Candle, symbol: &str, interval: &str) -> Result<Kline> {
    let open_time = DateTime::from_timestamp_millis(c.time)
        .ok_or_else(|| anyhow!("invalid timestamp: {}", c.time))?;
    Ok(Kline {
        symbol: symbol.to_string(),
        interval: interval.to_string(),
        open_time,
        close_time: open_time + interval_duration(interval)?,
        open: c.open,
        high: c.high,
        low: c.low,
        close: c.close,
        volume: c.volume,
        turnover: c.volume_quote.round_dp(USD_DP),
    })
}

/// Levels already come sorted, best first.
pub fn to_orderbook(book: BookData) -> Result<Orderbook> {
    let levels = |side: Vec<BookLevel>| {
        side.into_iter()
            .map(|BookLevel(price, quantity)| OrderbookLevel { price, quantity })
            .collect()
    };
    Ok(Orderbook {
        symbol: phoenix_normalize_symbol(&book.symbol),
        bids: levels(book.bids),
        asks: levels(book.asks),
        timestamp: book.timestamp.map_or_else(|| Ok(Utc::now()), seconds)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    // Captured from the live API on 2026-12-24.
    const BTC: &str = r#"{"symbol":"BTC","timestamp_ms":"1798092106000","mark_price":47665.0,"oracle_price":47685.0,"prev_day_mark_price":47102.0,"open_interest":512.3109,"day_volume_usd":3589348.68,"day_volume_base":76.2773,"current_funding_rate":0.00123107451309,"eight_hour_funding_rate":0.00984859610476,"annualized_funding_rate":10.7842127347,"circulating_supply":20086206.0,"market_cap":957810733110.0}"#;

    fn btc() -> MarketState {
        serde_json::from_str(BTC).unwrap()
    }

    #[test]
    fn test_ticker() {
        let book = r#"{"slot":485291043,"symbol":"BTC","mid":47652.5,"bids":[[47651.0,0.1283],[47645.0,0.4921]],"asks":[[47654.0,0.25]]}"#;
        let book = to_orderbook(serde_json::from_str(book).unwrap()).unwrap();
        let t = to_ticker(&btc(), Some(&book)).unwrap();
        assert_eq!(t.volume_24h, dec!(76.2773));
        assert_eq!(t.turnover_24h, dec!(3589348.68));
        assert_eq!(t.open_interest, dec!(512.3109));
        assert_eq!(t.open_interest_notional, dec!(24419299.05));
        assert_eq!(t.price_change_24h, dec!(563));
        assert_eq!(t.price_change_pct, dec!(0.01195278)); // ratio, not 1.19
        assert_eq!((t.last_price, t.index_price), (dec!(47665), dec!(47685)));
        assert_eq!(
            (t.best_bid_price, t.best_bid_qty),
            (dec!(47651), dec!(0.1283))
        );
        assert_eq!(
            (t.best_ask_price, t.best_ask_qty),
            (dec!(47654), dec!(0.25))
        );
        assert_eq!(t.timestamp.timestamp(), 1798092106);
    }

    #[test]
    fn test_funding_is_converted_from_percent() {
        let f = to_funding_rate(&btc()).unwrap();
        assert_eq!(f.funding_rate, dec!(0.0000123107451309));
        assert_eq!(f.funding_interval, 1);
        assert_eq!(f.next_funding_time.timestamp(), 1798095600);
        assert_eq!(
            to_market_stats(&btc()).unwrap().funding_rate,
            f.funding_rate
        );

        let history = r#"{"marketId":2,"symbol":"BTC","rates":[{"timestamp":1798084800,"fundingRatePercentage":"0.001251"}]}"#;
        let history: FundingHistory = serde_json::from_str(history).unwrap();
        let f = history_to_funding_rate(&history.rates[0], "BTC").unwrap();
        assert_eq!(f.funding_rate, dec!(0.00001251));
        assert_eq!(f.funding_time.timestamp(), 1798084800);
    }

    #[test]
    fn test_trades() {
        let text = r#"{"data":[{"marketSymbol":"BTC","baseQty":"-0.0033","quoteQty":"157.2747","price":"47659","timestamp":"2026-12-24T06:01:33Z","transactionSignature":"3r5y","instructionType":"PlaceMarketOrder"},{"marketSymbol":"BTC","baseQty":"0.0824","quoteQty":"-3927.1016","price":"47687.99999999999","timestamp":"2026-12-24T06:01:33Z","transactionSignature":"3r5y","instructionType":"PlaceMarketOrder"}],"hasMore":true}"#;
        let fills: FillsResponse = serde_json::from_str(text).unwrap();
        let trades: Vec<_> = fills.data.into_iter().map(to_trade).collect();
        assert_eq!(trades[0].side, OrderSide::Sell);
        assert_eq!(trades[0].quantity, dec!(0.0033));
        assert_eq!(trades[1].side, OrderSide::Buy);
        assert_eq!(trades[1].price, dec!(47688));
        assert_ne!(trades[0].id, trades[1].id);
        assert_eq!(trades[0].timestamp.timestamp(), 1798092093);
    }

    #[test]
    fn test_kline() {
        let text = r#"{"bars":[{"time":1798088400000,"open":47191.99999999999,"high":47857.0,"low":47170.0,"close":47746.0,"markOpen":47181.0,"volume":2.8372,"volumeQuote":135090.5698,"tradeCount":255,"isFinal":true}],"page":{"hasMore":false}}"#;
        let page: CandlePage = serde_json::from_str(text).unwrap();
        assert!(page.page.next_cursor.is_none());
        let k = to_kline(&page.bars[0], "BTC", "1h").unwrap();
        assert_eq!((k.open, k.close), (dec!(47192), dec!(47746)));
        assert_eq!((k.volume, k.turnover), (dec!(2.8372), dec!(135090.57)));
        assert_eq!(k.close_time - k.open_time, Duration::hours(1));
        assert!(interval_duration("1w").is_err());
    }

    #[test]
    fn test_market_steps() {
        let market = |tick_size, base_lots_decimals| {
            to_market(&MarketInfo {
                symbol: "X".into(),
                market_status: "active".into(),
                tick_size,
                base_lots_decimals,
                leverage_tiers: vec![LeverageTier {
                    max_leverage: dec!(40),
                }],
            })
        };
        let btc = market(100, 4); // price step 1, size step 0.0001
        assert_eq!((btc.price_scale, btc.quantity_scale), (0, 4));
        assert_eq!(btc.min_order_qty, dec!(0.0001));
        assert_eq!(btc.max_leverage, dec!(40));
        let kpepe = market(100, -2); // price step 0.000001, size step 100
        assert_eq!((kpepe.price_scale, kpepe.quantity_scale), (6, 0));
        assert_eq!(kpepe.min_order_qty, dec!(100));
    }

    #[test]
    fn test_apply_limit() {
        let cut = |has_start| {
            let mut rows = vec![1, 2, 3];
            apply_limit(&mut rows, Some(2), has_start);
            rows
        };
        assert_eq!(cut(true), [1, 2]);
        assert_eq!(cut(false), [2, 3]);
    }
}
