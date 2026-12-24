use super::types::*;
use anyhow::{anyhow, bail, ensure, Result};
use chrono::{DateTime, Duration, Months, Utc};
use perps_core::{
    FundingRate, Kline, Market, MarketStats, OpenInterest, OrderSide, Orderbook, OrderbookLevel,
    Ticker, Trade,
};
use rust_decimal::Decimal;

const MARKET_SUFFIX: &str = "-USD.P";
/// Funding settles on every full UTC hour.
const FUNDING_INTERVAL_HOURS: i32 = 1;
const RATIO_DP: u32 = 8;
const USD_DP: u32 = 2;

// ---- symbols (free functions, shared by the REST and WebSocket clients) ----

/// Global symbol to Ondo market: `"BTC"` -> `"BTC-USD.P"`, `"CL"` -> `"WTI-USD.P"`. Idempotent.
///
/// Ondo markets are case-sensitive (`kPEPE-USD.P`), so an alias keeps its exact spelling.
pub fn ondo_parse_symbol(symbol: &str) -> String {
    let upper = symbol.to_uppercase();
    let base = upper.strip_suffix(MARKET_SUFFIX).unwrap_or(&upper);
    let base = crate::symbol_aliases::resolve_alias("ondo", base);
    format!("{base}{MARKET_SUFFIX}")
}

/// Inverse of [`ondo_parse_symbol`].
pub fn ondo_normalize_symbol(market: &str) -> String {
    let base = market.strip_suffix(MARKET_SUFFIX).unwrap_or(market);
    crate::symbol_aliases::unresolve_alias("ondo", base).to_uppercase()
}

/// `/history` names markets differently from every other endpoint: `BTCUSD.P`, not
/// `BTC-USD.P`. It answers the usual name with an empty result rather than an error.
pub fn to_history_symbol(market: &str) -> String {
    market.replace(MARKET_SUFFIX, "USD.P")
}

/// `/history` resolution and candle length for a project interval. `1M` is an upper bound.
pub fn resolution(interval: &str) -> Result<(&'static str, Duration)> {
    Ok(match interval {
        "1m" => ("1", Duration::minutes(1)),
        "3m" => ("3", Duration::minutes(3)),
        "5m" => ("5", Duration::minutes(5)),
        "15m" => ("15", Duration::minutes(15)),
        "30m" => ("30", Duration::minutes(30)),
        "1h" => ("60", Duration::hours(1)),
        "2h" => ("120", Duration::hours(2)),
        "4h" => ("240", Duration::hours(4)),
        "6h" => ("360", Duration::hours(6)),
        "12h" => ("720", Duration::hours(12)),
        "1d" => ("1D", Duration::days(1)),
        "3d" => ("3D", Duration::days(3)),
        "1w" => ("1W", Duration::weeks(1)),
        "1M" => ("1M", Duration::days(31)),
        other => bail!(
            "Ondo does not support kline interval {other} (supported: 1m, 3m, 5m, 15m, 30m, \
             1h, 2h, 4h, 6h, 12h, 1d, 3d, 1w, 1M)"
        ),
    })
}

/// Applies `limit` to rows sorted oldest first. With a start time the caller is paging
/// forward, so keep the oldest rows; without one it wants the most recent.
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

// ---- domain types ----

/// Keeps only live markets: disabled ones are still listed, with empty books and zero prices.
pub fn to_markets(pairs: &[TradingPair]) -> Vec<Market> {
    let scale = |increment: Decimal| increment.normalize().scale() as i32;
    pairs
        .iter()
        .filter(|p| !p.disabled && p.trading_state == "TRADING")
        .map(|p| Market {
            symbol: ondo_normalize_symbol(&p.market),
            contract: p.market.clone(),
            contract_size: Decimal::ONE,
            price_scale: scale(p.quote_increment),
            quantity_scale: scale(p.base_increment),
            min_order_qty: p.base_increment,
            max_order_qty: Decimal::ZERO,   // Not published
            min_order_value: Decimal::ZERO, // Not published
            max_leverage: p
                .margin_info
                .iter()
                .map(|bracket| bracket.max_leverage)
                .max()
                .unwrap_or_default(),
        })
        .collect()
}

/// 24h change as `(ratio, absolute)`. Ondo only sends the percentage, so the absolute change
/// is derived from the price 24h ago that it implies.
fn price_change(c: &Contract) -> (Decimal, Decimal) {
    let ratio = c.price_change_percent / Decimal::ONE_HUNDRED;
    let absolute = (Decimal::ONE + ratio)
        .is_sign_positive()
        .then(|| c.last_price.checked_div(Decimal::ONE + ratio))
        .flatten()
        .map_or(Decimal::ZERO, |open| c.last_price - open);
    (ratio.round_dp(RATIO_DP), absolute.round_dp(RATIO_DP))
}

/// `/contracts` has bid/ask prices but no sizes. Pass the orderbook to take price and size
/// from the same snapshot; without one the two sizes are zero.
pub fn to_ticker(c: &Contract, mark: &MarkPrice, book: Option<&Orderbook>) -> Ticker {
    let top = |levels: Option<&Vec<OrderbookLevel>>, fallback: Decimal| {
        levels
            .and_then(|l| l.first())
            .map_or((fallback, Decimal::ZERO), |l| (l.price, l.quantity))
    };
    let (best_bid_price, best_bid_qty) = top(book.map(|b| &b.bids), c.bid);
    let (best_ask_price, best_ask_qty) = top(book.map(|b| &b.asks), c.ask);
    let (price_change_pct, price_change_24h) = price_change(c);

    Ticker {
        symbol: ondo_normalize_symbol(&c.market),
        last_price: c.last_price,
        mark_price: mark.mark_price,
        index_price: mark.oracle_price,
        best_bid_price,
        best_bid_qty,
        best_ask_price,
        best_ask_qty,
        volume_24h: c.base_volume,
        turnover_24h: c.quote_volume.round_dp(USD_DP),
        open_interest: c.open_interest,
        open_interest_notional: c.open_interest_usd,
        price_change_24h,
        price_change_pct,
        high_price_24h: c.high,
        low_price_24h: c.low,
        timestamp: mark.last_updated_time,
    }
}

pub fn to_market_stats(c: &Contract, mark: &MarkPrice) -> MarketStats {
    let (price_change_pct, price_change_24h) = price_change(c);
    MarketStats {
        symbol: ondo_normalize_symbol(&c.market),
        volume_24h: c.base_volume,
        turnover_24h: c.quote_volume.round_dp(USD_DP),
        open_interest: c.open_interest,
        funding_rate: c.next_funding_rate,
        last_price: c.last_price,
        mark_price: mark.mark_price,
        index_price: mark.oracle_price,
        price_change_24h,
        price_change_pct,
        high_price_24h: c.high,
        low_price_24h: c.low,
        timestamp: mark.last_updated_time,
    }
}

pub fn to_open_interest(c: &Contract, mark: &MarkPrice) -> OpenInterest {
    OpenInterest {
        symbol: ondo_normalize_symbol(&c.market),
        open_interest: c.open_interest,
        open_value: c.open_interest_usd,
        timestamp: mark.last_updated_time,
    }
}

pub fn to_funding_rate(c: &Contract, mark: &MarkPrice) -> FundingRate {
    FundingRate {
        symbol: ondo_normalize_symbol(&c.market),
        funding_rate: c.next_funding_rate,
        predicted_rate: c.next_funding_rate,
        funding_time: mark.last_updated_time,
        next_funding_time: c.next_funding_rate_timestamp,
        funding_interval: FUNDING_INTERVAL_HOURS,
        // Caps differ per market and are not part of this response.
        funding_rate_cap_floor: Decimal::ZERO,
    }
}

pub fn history_to_funding_rate(entry: &FundingHistoryEntry, symbol: &str) -> FundingRate {
    FundingRate {
        symbol: symbol.to_string(),
        funding_rate: entry.funding_rate,
        predicted_rate: entry.funding_rate,
        funding_time: entry.time,
        next_funding_time: entry.time + Duration::hours(FUNDING_INTERVAL_HOURS.into()),
        funding_interval: FUNDING_INTERVAL_HOURS,
        funding_rate_cap_floor: Decimal::ZERO,
    }
}

/// Converts and sorts a full book: bids descending, asks ascending.
pub fn to_orderbook(book: BookData) -> Orderbook {
    let levels = |raw: Vec<BookLevel>| {
        raw.into_iter()
            .map(|(price, quantity)| OrderbookLevel { price, quantity })
            .collect::<Vec<_>>()
    };
    let mut orderbook = Orderbook {
        symbol: ondo_normalize_symbol(&book.market),
        bids: levels(book.bids),
        asks: levels(book.asks),
        timestamp: book.time,
    };
    orderbook.bids.sort_by(|a, b| b.price.cmp(&a.price));
    orderbook.asks.sort_by(|a, b| a.price.cmp(&b.price));

    if let (Some(bid), Some(ask)) = (orderbook.bids.first(), orderbook.asks.first()) {
        if bid.price >= ask.price {
            tracing::warn!(
                symbol = %orderbook.symbol, bid = %bid.price, ask = %ask.price,
                "Ondo: crossed orderbook"
            );
        }
    }
    orderbook
}

pub fn to_trade(t: TradeData) -> Trade {
    Trade {
        id: t.id,
        symbol: ondo_normalize_symbol(&t.market),
        price: t.price,
        quantity: t.size,
        side: match t.aggressor_side {
            Side::Buy => OrderSide::Buy,
            Side::Sell => OrderSide::Sell,
        },
        timestamp: t.time,
    }
}

pub fn to_klines(h: &History, symbol: &str, interval: &str) -> Result<Vec<Kline>> {
    let (_, duration) = resolution(interval)?;
    let rows = h.time.len();
    ensure!(
        [&h.open, &h.high, &h.low, &h.close, &h.volume]
            .iter()
            .all(|column| column.len() == rows),
        "Ondo returned kline columns of different lengths"
    );
    (0..rows)
        .map(|i| {
            let open_time = DateTime::<Utc>::from_timestamp(h.time[i], 0)
                .ok_or_else(|| anyhow!("invalid kline time: {}", h.time[i]))?;
            let close_time = if interval == "1M" {
                open_time + Months::new(1)
            } else {
                open_time + duration
            };
            Ok(Kline {
                symbol: symbol.to_string(),
                interval: interval.to_string(),
                open_time,
                close_time,
                open: h.open[i],
                high: h.high[i],
                low: h.low[i],
                close: h.close[i],
                volume: h.volume[i],
                // Not in the response; approximated with the close price.
                turnover: (h.volume[i] * h.close[i]).round_dp(USD_DP),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    // Bodies below were captured from the live API on 2026-12-24.
    const CONTRACT: &str = r#"{"market":"XAU-USD.P","displayName":"XAUUSD","productType":"perpetual","contractType":"linear","baseCurrency":"XAU","quoteCurrency":"USD","disabled":false,"lastPrice":"3625","baseVolume":"85368.201","quoteVolume":"309459728.625","usdVolume":"309459728.63","bid":"3624.86","ask":"3625.04","high":"3633.03","low":"3565.42","openInterest":"3423.915","openInterestUsd":"12411691.88","indexPrice":"3634.60050000000008185","indexCurrency":"USD","fundingRate":"-0.0000021","nextFundingRate":"0.0000021","nextFundingRateTimestamp":"2026-12-24T04:00:00Z","makerFee":"0.0002","takerFee":"0.0005","priceChangePercent":"0.68633360090437159228839899008135456","isClosed":false,"reduceOnly":false,"tags":["Commodity"]}"#;
    const MARK: &str = r#"{"markPrice":"3625.1","oraclePrice":"3624.9","lastUpdatedTime":"2026-12-24T03:23:40.462682585Z"}"#;
    const BOOK: &str = r#"{"market":"XAU-USD.P","time":"2026-12-24T03:30:43.284681601Z","asks":[["3629.05","4.508"],["3629.18","0.206"]],"bids":[["3628.6","5.411"],["3628.23","0.063"]]}"#;

    fn contract() -> (Contract, MarkPrice) {
        (
            serde_json::from_str(CONTRACT).unwrap(),
            serde_json::from_str(MARK).unwrap(),
        )
    }

    // Aliased symbols are covered in `tests/symbol_parsing_tests.rs`: loading the alias file
    // here would change process-wide state under every other unit test in this crate.
    #[test]
    fn test_symbols_round_trip_and_are_idempotent() {
        assert_eq!(ondo_parse_symbol("btc"), "BTC-USD.P");
        assert_eq!(ondo_parse_symbol("BTC-USD.P"), "BTC-USD.P");
        assert_eq!(ondo_normalize_symbol("BTC-USD.P"), "BTC");
        assert_eq!(ondo_normalize_symbol("BTC"), "BTC");
        // Currency pairs end in "USD" themselves.
        assert_eq!(ondo_parse_symbol("EURUSD"), "EURUSD-USD.P");
        assert_eq!(ondo_normalize_symbol("EURUSD-USD.P"), "EURUSD");
        assert_eq!(to_history_symbol("BTC-USD.P"), "BTCUSD.P");
    }

    #[test]
    fn test_ticker_field_semantics() {
        let (c, mark) = contract();
        let book = to_orderbook(serde_json::from_str(BOOK).unwrap());
        let t = to_ticker(&c, &mark, Some(&book));

        assert_eq!(t.symbol, "XAU");
        assert_eq!(t.last_price, dec!(3625));
        assert_eq!(t.mark_price, dec!(3625.1));
        // Not the frozen `indexPrice` (3634.6) of `/contracts`.
        assert_eq!(t.index_price, dec!(3624.9));
        // Base quantity and USD value must not be swapped.
        assert_eq!(t.volume_24h, dec!(85368.201));
        assert_eq!(t.turnover_24h.round(), dec!(309459729));
        assert_eq!(t.open_interest, dec!(3423.915));
        assert_eq!(t.open_interest_notional, dec!(12411691.88));
        // +0.686% is stored as a ratio, and must agree with the absolute change.
        assert_eq!(t.price_change_pct, dec!(0.00686334));
        assert_eq!(t.price_change_24h.round_dp(2), dec!(24.71));
        assert_eq!(
            (t.best_bid_price, t.best_bid_qty),
            (dec!(3628.6), dec!(5.411))
        );
        assert_eq!(
            (t.best_ask_price, t.best_ask_qty),
            (dec!(3629.05), dec!(4.508))
        );
    }

    #[test]
    fn test_ticker_without_book_keeps_bid_ask_prices() {
        let (c, mark) = contract();
        let t = to_ticker(&c, &mark, None);
        assert_eq!(
            (t.best_bid_price, t.best_ask_price),
            (dec!(3624.86), dec!(3625.04))
        );
        assert_eq!(t.best_bid_qty, Decimal::ZERO);
    }

    #[test]
    fn test_total_price_loss_does_not_panic() {
        let (mut c, mark) = contract();
        c.price_change_percent = dec!(-100);
        c.last_price = Decimal::ZERO;
        assert_eq!(to_ticker(&c, &mark, None).price_change_24h, Decimal::ZERO);
    }

    #[test]
    fn test_funding_uses_the_hour_in_progress() {
        let (c, mark) = contract();
        let f = to_funding_rate(&c, &mark);
        assert_eq!(f.funding_rate, dec!(0.0000021));
        assert_eq!(f.funding_interval, 1);
        assert_eq!(
            f.next_funding_time.to_rfc3339(),
            "2026-12-24T04:00:00+00:00"
        );
        assert_eq!(to_market_stats(&c, &mark).funding_rate, dec!(0.0000021));
    }

    #[test]
    fn test_orderbook_is_sorted() {
        let mut raw: BookData = serde_json::from_str(BOOK).unwrap();
        raw.bids.reverse();
        raw.asks.reverse();
        let book = to_orderbook(raw);
        assert_eq!(book.bids[0].price, dec!(3628.6));
        assert_eq!(book.asks[0].price, dec!(3629.05));
        assert_eq!(book.asks[0].quantity, dec!(4.508));
    }

    #[test]
    fn test_only_live_markets_are_kept() {
        let raw = r#"[
            {"market":"BTC-USD.P","baseIncrement":"0.0001","quoteIncrement":"1","marginInfo":[{"positionBracketUsd":"1000000","maxLeverage":"40","maintenanceMarginRate":"0.0125","maintenanceAmount":"0"}],"tradingState":"TRADING"},
            {"market":"ADBE-USD.P","baseIncrement":"0.01","quoteIncrement":"0.01","marginInfo":[],"disabled":true,"tradingState":"TRADING"},
            {"market":"AAPL-USD.P","baseIncrement":"0.01","quoteIncrement":"0.01","marginInfo":[],"tradingState":"HALTED"}
        ]"#;
        let markets = to_markets(&serde_json::from_str::<Vec<TradingPair>>(raw).unwrap());
        assert_eq!(markets.len(), 1);
        assert_eq!(markets[0].contract, "BTC-USD.P");
        assert_eq!((markets[0].price_scale, markets[0].quantity_scale), (0, 4));
        assert_eq!(markets[0].max_leverage, dec!(40));
    }

    #[test]
    fn test_klines() {
        let raw = r#"{"s":"ok","t":[1793491200,1796083200],"o":[77450,59511],"h":[81091,61406],"l":[55070,40811],"c":[59504,47006],"v":[7098.6422,4187.0975]}"#;
        let h: History = serde_json::from_str(raw).unwrap();
        let k = to_klines(&h, "BTC", "1M").unwrap();
        assert_eq!(k[0].open_time.to_rfc3339(), "2026-11-01T00:00:00+00:00");
        assert_eq!(k[0].close_time, k[1].open_time);
        assert_eq!(k[1].volume, dec!(4187.0975));
        assert_eq!(k[1].turnover, dec!(196818705.08));

        let uneven = r#"{"s":"ok","t":[1],"o":[],"h":[],"l":[],"c":[],"v":[]}"#;
        assert!(to_klines(&serde_json::from_str(uneven).unwrap(), "BTC", "1h").is_err());
    }

    #[test]
    fn test_unsupported_interval_is_rejected() {
        assert!(resolution("8h").is_err());
        assert_eq!(resolution("4h").unwrap(), ("240", Duration::hours(4)));
    }

    #[test]
    fn test_limit_keeps_oldest_when_paging_and_newest_otherwise() {
        let limited = |limit, has_start| {
            let mut rows = vec![1, 2, 3, 4];
            apply_limit(&mut rows, limit, has_start);
            rows
        };
        assert_eq!(limited(Some(2), true), [1, 2]);
        assert_eq!(limited(Some(2), false), [3, 4]);
        assert_eq!(limited(None, true), [1, 2, 3, 4]);
    }
}
