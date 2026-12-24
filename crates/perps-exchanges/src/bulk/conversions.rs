use super::types::*;
use anyhow::{anyhow, bail, Result};
use chrono::{DateTime, Duration, TimeZone, Utc};
use perps_core::{
    FundingRate, Kline, Market, MarketStats, OpenInterest, Orderbook, OrderbookLevel, Ticker,
};
use rust_decimal::Decimal;

/// Bulk settles funding every hour (docs, verified against the history endpoint 2026-12-24).
const FUNDING_INTERVAL_HOURS: i32 = 1;
/// Order sizes have at most 8 decimals; more digits in aggregated sizes are float noise.
const SIZE_DP: u32 = 8;
const USD_DP: u32 = 2;

// ---- symbols (free functions, shared by the REST and WebSocket clients) ----

/// Global symbol to Bulk format: `"BTC"` -> `"BTC-USD"`, `"XAU"` -> `"PAXG-USD"`. Idempotent.
pub fn bulk_parse_symbol(symbol: &str) -> String {
    let upper = symbol.to_uppercase();
    let base = upper.strip_suffix("-USD").unwrap_or(&upper);
    format!("{}-USD", crate::symbol_aliases::resolve_alias("bulk", base))
}

/// Inverse of [`bulk_parse_symbol`].
pub fn bulk_normalize_symbol(exchange_symbol: &str) -> String {
    let upper = exchange_symbol.to_uppercase();
    let base = upper.strip_suffix("-USD").unwrap_or(&upper);
    crate::symbol_aliases::unresolve_alias("bulk", base).to_string()
}

// ---- time: Bulk mixes units, so each has its own explicit converter ----

pub(super) fn nanos_to_datetime(nanos: i64) -> DateTime<Utc> {
    DateTime::from_timestamp_nanos(nanos)
}

pub(super) fn millis_to_datetime(millis: i64) -> Result<DateTime<Utc>> {
    Utc.timestamp_millis_opt(millis)
        .single()
        .ok_or_else(|| anyhow!("invalid millisecond timestamp: {millis}"))
}

/// Candle length for every interval Bulk supports. Intervals use the same names as this
/// project, so they are sent unchanged. `1M` is an upper bound.
pub fn interval_duration(interval: &str) -> Result<Duration> {
    Ok(match interval {
        "10s" => Duration::seconds(10),
        "1m" => Duration::minutes(1),
        "3m" => Duration::minutes(3),
        "5m" => Duration::minutes(5),
        "15m" => Duration::minutes(15),
        "30m" => Duration::minutes(30),
        "1h" => Duration::hours(1),
        "2h" => Duration::hours(2),
        "4h" => Duration::hours(4),
        "6h" => Duration::hours(6),
        "8h" => Duration::hours(8),
        "12h" => Duration::hours(12),
        "1d" => Duration::days(1),
        "3d" => Duration::days(3),
        "1w" => Duration::weeks(1),
        "1M" => Duration::days(31),
        other => bail!(
            "Bulk does not support kline interval {other} (supported: 10s, 1m, 3m, 5m, 15m, \
             30m, 1h, 2h, 4h, 6h, 8h, 12h, 1d, 3d, 1w, 1M)"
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

/// Keeps only `TRADING` markets: `CLOSED` ones have empty books and stale prices, and
/// `SUSPENDED` ones do not accept normal orders.
pub fn to_markets(infos: &[MarketInfo]) -> Vec<Market> {
    infos
        .iter()
        .filter(|info| info.status == "TRADING")
        .map(|info| Market {
            symbol: bulk_normalize_symbol(&info.symbol),
            contract: info.symbol.clone(),
            contract_size: Decimal::ONE,
            price_scale: info.price_precision,
            quantity_scale: info.size_decimals,
            min_order_qty: info.size_increment,
            max_order_qty: Decimal::ZERO, // Not published
            min_order_value: info.min_notional,
            max_leverage: info.max_leverage,
        })
        .collect()
}

fn open_interest_notional(t: &TickerData) -> Decimal {
    (t.open_interest * t.mark_price).round_dp(USD_DP)
}

fn price_change_ratio(t: &TickerData) -> Decimal {
    (t.price_change_percent / Decimal::ONE_HUNDRED).round_dp(SIZE_DP)
}

/// Bulk tickers have no bid/ask. Pass the orderbook to fill them in; without one (WebSocket
/// tickers) those four fields are zero.
pub fn to_ticker(t: &TickerData, book: Option<&Orderbook>) -> Ticker {
    let top = |levels: Option<&Vec<OrderbookLevel>>| {
        levels
            .and_then(|l| l.first())
            .map_or((Decimal::ZERO, Decimal::ZERO), |l| (l.price, l.quantity))
    };
    let (best_bid_price, best_bid_qty) = top(book.map(|b| &b.bids));
    let (best_ask_price, best_ask_qty) = top(book.map(|b| &b.asks));

    Ticker {
        symbol: bulk_normalize_symbol(&t.symbol),
        last_price: t.last_price,
        mark_price: t.mark_price,
        index_price: t.oracle_price,
        best_bid_price,
        best_bid_qty,
        best_ask_price,
        best_ask_qty,
        volume_24h: t.volume.round_dp(SIZE_DP),
        turnover_24h: t.quote_volume.round_dp(USD_DP),
        open_interest: t.open_interest.round_dp(SIZE_DP),
        open_interest_notional: open_interest_notional(t),
        price_change_24h: t.price_change.round_dp(SIZE_DP),
        price_change_pct: price_change_ratio(t),
        high_price_24h: t.high_price,
        low_price_24h: t.low_price,
        timestamp: nanos_to_datetime(t.timestamp),
    }
}

pub fn to_market_stats(t: &TickerData) -> MarketStats {
    MarketStats {
        symbol: bulk_normalize_symbol(&t.symbol),
        volume_24h: t.volume.round_dp(SIZE_DP),
        turnover_24h: t.quote_volume.round_dp(USD_DP),
        open_interest: t.open_interest.round_dp(SIZE_DP),
        funding_rate: t.funding_rate,
        last_price: t.last_price,
        mark_price: t.mark_price,
        index_price: t.oracle_price,
        price_change_24h: t.price_change.round_dp(SIZE_DP),
        price_change_pct: price_change_ratio(t),
        high_price_24h: t.high_price,
        low_price_24h: t.low_price,
        timestamp: nanos_to_datetime(t.timestamp),
    }
}

pub fn to_open_interest(t: &TickerData) -> OpenInterest {
    OpenInterest {
        symbol: bulk_normalize_symbol(&t.symbol),
        open_interest: t.open_interest.round_dp(SIZE_DP),
        open_value: open_interest_notional(t),
        timestamp: nanos_to_datetime(t.timestamp),
    }
}

fn funding_rate(symbol: String, rate: Decimal, at: DateTime<Utc>) -> FundingRate {
    // Settlement happens on every full UTC hour, and Unix time is aligned to it.
    let next_hour = (at.timestamp().div_euclid(3600) + 1) * 3600;
    FundingRate {
        symbol,
        funding_rate: rate,
        predicted_rate: rate,
        funding_time: at,
        next_funding_time: DateTime::from_timestamp(next_hour, 0).unwrap_or(at),
        funding_interval: FUNDING_INTERVAL_HOURS,
        // Caps can be overridden per market and the API does not expose them.
        funding_rate_cap_floor: Decimal::ZERO,
    }
}

pub fn to_funding_rate(t: &TickerData) -> FundingRate {
    funding_rate(
        bulk_normalize_symbol(&t.symbol),
        t.funding_rate,
        nanos_to_datetime(t.timestamp),
    )
}

pub fn history_to_funding_rate(entry: &FundingHistoryEntry, symbol: &str) -> FundingRate {
    funding_rate(symbol.to_string(), entry.funding_rate, entry.observed_at)
}

/// Converts and sorts a full book: bids descending, asks ascending.
pub fn to_orderbook(book: BookData) -> Orderbook {
    let [bids, asks] = book.levels.map(|levels| {
        levels
            .into_iter()
            .map(|l| OrderbookLevel {
                price: l.price,
                quantity: l.size,
            })
            .collect::<Vec<_>>()
    });
    let mut orderbook = Orderbook {
        symbol: bulk_normalize_symbol(&book.symbol),
        bids,
        asks,
        timestamp: nanos_to_datetime(book.timestamp),
    };
    orderbook.bids.sort_by(|a, b| b.price.cmp(&a.price));
    orderbook.asks.sort_by(|a, b| a.price.cmp(&b.price));

    if let (Some(bid), Some(ask)) = (orderbook.bids.first(), orderbook.asks.first()) {
        if bid.price >= ask.price {
            tracing::warn!(
                symbol = %orderbook.symbol, bid = %bid.price, ask = %ask.price,
                "Bulk: crossed orderbook"
            );
        }
    }
    orderbook
}

pub fn to_kline(k: &KlineData, symbol: &str, interval: &str) -> Result<Kline> {
    Ok(Kline {
        symbol: symbol.to_string(),
        interval: interval.to_string(),
        open_time: millis_to_datetime(k.open_time)?,
        close_time: millis_to_datetime(k.close_time)?,
        open: k.open,
        high: k.high,
        low: k.low,
        close: k.close,
        volume: k.volume.round_dp(SIZE_DP),
        // Not in the response; approximated with the close price.
        turnover: (k.volume * k.close).round_dp(USD_DP),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    // Bodies below were captured from the live API on 2026-12-24.
    const TICKER: &str = r#"{"symbol":"BTC-USD","priceChange":-215.41987019747276,"priceChangePercent":-0.45699890618358113,"lastPrice":47137.94,"highPrice":47540.00499582,"lowPrice":46068.56426769,"volume":421.0609834699924,"quoteVolume":19847947.375149492,"markPrice":47127.57487983,"oraclePrice":47142.17350989,"openInterest":27.22124063000002,"fundingRate":0.0000125,"regime":2,"regimeDt":3,"regimeVol":19.52993187480981,"regimeMv":0.0,"fairBookPx":47142.17350989,"fairVol":5.971509188996438,"fairBias":0.0,"timestamp":1798074997000678795}"#;
    const BOOK: &str = r#"{"updateType":"snapshot","symbol":"BTC-USD","levels":[[{"px":47125.63,"sz":2.96144207,"n":12},{"px":47125.62,"sz":0.01349142,"n":1}],[{"px":47125.64,"sz":0.00052229,"n":1},{"px":47126.53,"sz":0.95499606,"n":1}]],"timestamp":1798074997200922544}"#;

    fn ticker() -> TickerData {
        serde_json::from_str(TICKER).unwrap()
    }

    // Aliased symbols are covered in `tests/symbol_parsing_tests.rs`: loading the alias file
    // here would change process-wide state under every other unit test in this crate.
    #[test]
    fn test_symbols_round_trip_and_are_idempotent() {
        assert_eq!(bulk_parse_symbol("btc"), "BTC-USD");
        assert_eq!(bulk_parse_symbol("BTC-USD"), "BTC-USD");
        assert_eq!(bulk_normalize_symbol("BTC-USD"), "BTC");
        assert_eq!(bulk_normalize_symbol("BTC"), "BTC");
    }

    #[test]
    fn test_ticker_field_semantics() {
        let book = to_orderbook(serde_json::from_str(BOOK).unwrap());
        let t = to_ticker(&ticker(), Some(&book));

        assert_eq!(t.symbol, "BTC");
        assert_eq!(t.last_price, dec!(47137.94));
        assert_eq!(t.index_price, dec!(47142.17350989));
        // Base quantity and USD value must not be swapped.
        assert_eq!(t.volume_24h, dec!(421.06098347));
        assert_eq!(t.turnover_24h, dec!(19847947.38));
        assert_eq!(t.open_interest, dec!(27.22124063));
        assert_eq!(t.open_interest_notional, dec!(1282871.06));
        // -0.457% is stored as a ratio.
        assert_eq!(t.price_change_pct, dec!(-0.00456999));
        assert_eq!(
            (t.best_bid_price, t.best_bid_qty),
            (dec!(47125.63), dec!(2.96144207))
        );
        assert_eq!(
            (t.best_ask_price, t.best_ask_qty),
            (dec!(47125.64), dec!(0.00052229))
        );
        assert_eq!(
            t.timestamp.to_rfc3339(),
            "2026-12-24T01:16:37.000678795+00:00"
        );
    }

    #[test]
    fn test_ticker_without_book_has_zero_bid_ask() {
        let t = to_ticker(&ticker(), None);
        assert_eq!(t.best_bid_price, Decimal::ZERO);
        assert_eq!(t.best_ask_price, Decimal::ZERO);
    }

    #[test]
    fn test_funding_is_an_hourly_ratio() {
        let f = to_funding_rate(&ticker());
        assert_eq!(f.funding_rate, dec!(0.0000125));
        assert_eq!(f.funding_interval, 1);
        assert_eq!(
            f.next_funding_time.to_rfc3339(),
            "2026-12-24T02:00:00+00:00"
        );
    }

    #[test]
    fn test_funding_history_page() {
        let page: FundingHistoryPage = serde_json::from_str(r#"{"symbol":"BTC-USD","rates":[{"observedAt":"2026-09-01T03:00:00.007103Z","fundingRate":-9.304843492463489e-6,"openInterest":0.015497}],"nextAfter":null}"#).unwrap();
        assert!(page.next_after.is_none());
        let f = history_to_funding_rate(&page.rates[0], "BTC");
        assert_eq!(f.funding_rate.round_dp(18), dec!(-0.000009304843492463));
        assert_eq!(
            f.funding_time.to_rfc3339(),
            "2026-09-01T03:00:00.007103+00:00"
        );
    }

    #[test]
    fn test_orderbook_is_sorted() {
        let mut raw: BookData = serde_json::from_str(BOOK).unwrap();
        raw.levels.iter_mut().for_each(|l| l.reverse());
        let book = to_orderbook(raw);
        assert_eq!(book.symbol, "BTC");
        assert!(book.bids[0].price > book.bids[1].price);
        assert!(book.asks[0].price < book.asks[1].price);
        assert!(book.bids[0].price < book.asks[0].price);
    }

    #[test]
    fn test_empty_orderbook() {
        let raw = r#"{"updateType":"snapshot","symbol":"AAVE-USD","levels":[[],[]],"timestamp":1794957902904464866}"#;
        let book = to_orderbook(serde_json::from_str(raw).unwrap());
        assert!(book.bids.is_empty() && book.asks.is_empty());
    }

    #[test]
    fn test_kline() {
        let raw = r#"{"t":1798063200000,"T":1798066800000,"o":46891.295,"h":47211.87,"l":46860.505,"c":46996.435,"v":6.122364070000004,"n":365144}"#;
        let k = to_kline(&serde_json::from_str(raw).unwrap(), "BTC", "1h").unwrap();
        assert_eq!(k.close_time - k.open_time, Duration::hours(1));
        assert_eq!(k.open_time.to_rfc3339(), "2026-12-23T22:00:00+00:00");
        assert_eq!(k.volume, dec!(6.12236407));
        assert_eq!(k.turnover, dec!(287729.29));
    }

    #[test]
    fn test_only_trading_markets_are_kept() {
        let raw = r#"[
            {"symbol":"BTC-USD","baseAsset":"BTC","quoteAsset":"USD","status":"TRADING","pricePrecision":2,"sizeDecimals":8,"tickSize":0.01,"sizeIncrement":1e-8,"minNotional":1.0,"maxLeverage":40},
            {"symbol":"AAVE-USD","baseAsset":"AAVE","quoteAsset":"USD","status":"CLOSED","pricePrecision":3,"sizeDecimals":8,"tickSize":0.001,"sizeIncrement":1e-8,"minNotional":50.0,"maxLeverage":10},
            {"symbol":"NGAS-USD","baseAsset":"NGAS","quoteAsset":"USD","status":"SUSPENDED","pricePrecision":3,"sizeDecimals":8,"tickSize":0.001,"sizeIncrement":1e-8,"minNotional":50.0,"maxLeverage":10}
        ]"#;
        let markets = to_markets(&serde_json::from_str::<Vec<MarketInfo>>(raw).unwrap());
        assert_eq!(markets.len(), 1);
        assert_eq!(markets[0].symbol, "BTC");
        assert_eq!(markets[0].contract, "BTC-USD");
        assert_eq!(markets[0].price_scale, 2);
        assert_eq!(markets[0].min_order_qty, dec!(0.00000001));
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
        assert_eq!(limited(Some(9), false), [1, 2, 3, 4]);
        assert_eq!(limited(None, true), [1, 2, 3, 4]);
    }

    #[test]
    fn test_unsupported_interval_is_rejected() {
        assert!(interval_duration("7m").is_err());
        assert_eq!(interval_duration("4h").unwrap(), Duration::hours(4));
    }
}
