use super::types::*;
use anyhow::{anyhow, bail, ensure, Context, Result};
use chrono::{DateTime, Duration, Utc};
use perps_core::{
    FundingRate, Kline, Market, MarketStats, OpenInterest, OrderSide, Orderbook, OrderbookLevel,
    Ticker, Trade,
};
use rust_decimal::Decimal;
use std::collections::BTreeMap;

const MARKET_SUFFIX: &str = "-USDC";
const RATIO_DP: u32 = 8;
const USD_DP: u32 = 2;
/// The server keeps this many levels per side up to date. Deltas can leave a few more behind,
/// which no longer get updates.
const BOOK_LEVELS: usize = 200;

// ---- symbols (free functions, shared by the REST and WebSocket clients) ----

/// Global symbol to TxFlow market: `"BTC"` -> `"BTC-USDC"`, `"BRENTOIL"` -> `"BZ-USDC"`.
/// Idempotent.
pub fn txflow_parse_symbol(symbol: &str) -> String {
    let upper = symbol.to_uppercase();
    let base = upper.strip_suffix(MARKET_SUFFIX).unwrap_or(&upper);
    let base = crate::symbol_aliases::resolve_alias("txflow", base);
    format!("{base}{MARKET_SUFFIX}")
}

/// Inverse of [`txflow_parse_symbol`].
pub fn txflow_normalize_symbol(market: &str) -> String {
    let base = market.strip_suffix(MARKET_SUFFIX).unwrap_or(market);
    crate::symbol_aliases::unresolve_alias("txflow", base).to_uppercase()
}

/// Candle length for a supported interval. TxFlow uses the project's interval names.
pub fn interval_duration(interval: &str) -> Result<Duration> {
    Ok(match interval {
        "1m" => Duration::minutes(1),
        "3m" => Duration::minutes(3),
        "5m" => Duration::minutes(5),
        "15m" => Duration::minutes(15),
        "30m" => Duration::minutes(30),
        "1h" => Duration::hours(1),
        "2h" => Duration::hours(2),
        "4h" => Duration::hours(4),
        "8h" => Duration::hours(8),
        "12h" => Duration::hours(12),
        "1d" => Duration::days(1),
        other => bail!(
            "TxFlow does not support kline interval {other} (supported: 1m, 3m, 5m, 15m, 30m, \
             1h, 2h, 4h, 8h, 12h, 1d)"
        ),
    })
}

fn time(millis: i64) -> Result<DateTime<Utc>> {
    DateTime::from_timestamp_millis(millis).ok_or_else(|| anyhow!("invalid timestamp: {millis}"))
}

// ---- domain types ----

pub fn to_market(i: &Instrument) -> Market {
    let scale = |step: Decimal| step.normalize().scale() as i32;
    Market {
        symbol: txflow_normalize_symbol(&i.name),
        contract: i.name.clone(),
        contract_size: Decimal::ONE,
        price_scale: scale(i.price_tick),
        quantity_scale: scale(i.base_precision),
        min_order_qty: i.base_precision,
        max_order_qty: i.max_limit_order_size.unwrap_or_default(),
        min_order_value: Decimal::ZERO, // Not published
        max_leverage: i.max_leverage.into(),
    }
}

/// 24h change as `(ratio, absolute)`; zero if the market has no price from 24h ago.
fn price_change(c: &AssetCtx) -> (Decimal, Decimal) {
    if c.prev_day_px.is_zero() || c.last_price.is_zero() {
        return (Decimal::ZERO, Decimal::ZERO);
    }
    let absolute = c.last_price - c.prev_day_px;
    ((absolute / c.prev_day_px).round_dp(RATIO_DP), absolute)
}

fn open_interest_notional(c: &AssetCtx) -> Decimal {
    (c.open_interest * c.mark_px).round_dp(USD_DP)
}

/// Funding for the hour in progress as `(ratio, details)`.
fn funding(c: &AssetCtx) -> Result<(Decimal, &NodeCtx)> {
    let node = c.node_ctx.as_ref().context("no funding data")?;
    Ok((node.funding / Decimal::ONE_HUNDRED, node))
}

/// The response has no bid/ask, so they come from `book`.
pub fn to_ticker(c: &AssetCtx, book: &Orderbook) -> Result<Ticker> {
    let (price_change_pct, price_change_24h) = price_change(c);
    Ok(Ticker {
        symbol: book.symbol.clone(),
        last_price: c.last_price,
        mark_price: c.mark_px,
        index_price: c.oracle_px,
        best_bid_price: book.best_bid().unwrap_or_default(),
        best_bid_qty: book.best_bid_qty().unwrap_or_default(),
        best_ask_price: book.best_ask().unwrap_or_default(),
        best_ask_qty: book.best_ask_qty().unwrap_or_default(),
        volume_24h: c.coin_vlm.round_dp(RATIO_DP),
        turnover_24h: c.day_ntl_vlm.round_dp(USD_DP),
        open_interest: c.open_interest,
        open_interest_notional: open_interest_notional(c),
        price_change_24h,
        price_change_pct,
        high_price_24h: c.day_high_px,
        low_price_24h: c.day_low_px,
        timestamp: time(c.block_time)?,
    })
}

pub fn to_market_stats(c: &AssetCtx, symbol: String) -> Result<MarketStats> {
    let (price_change_pct, price_change_24h) = price_change(c);
    Ok(MarketStats {
        symbol,
        volume_24h: c.coin_vlm.round_dp(RATIO_DP),
        turnover_24h: c.day_ntl_vlm.round_dp(USD_DP),
        open_interest: c.open_interest,
        funding_rate: funding(c)?.0,
        last_price: c.last_price,
        mark_price: c.mark_px,
        index_price: c.oracle_px,
        price_change_24h,
        price_change_pct,
        high_price_24h: c.day_high_px,
        low_price_24h: c.day_low_px,
        timestamp: time(c.block_time)?,
    })
}

pub fn to_open_interest(c: &AssetCtx, symbol: String) -> Result<OpenInterest> {
    Ok(OpenInterest {
        symbol,
        open_interest: c.open_interest,
        open_value: open_interest_notional(c),
        timestamp: time(c.block_time)?,
    })
}

pub fn to_funding_rate(c: &AssetCtx, symbol: String) -> Result<FundingRate> {
    let (rate, node) = funding(c)?;
    let next_funding_time = time(node.next_funding_time)?;
    let interval = next_funding_time - time(node.prev_funding_time)?;
    Ok(FundingRate {
        symbol,
        funding_rate: rate,
        predicted_rate: rate,
        funding_time: time(c.block_time)?,
        next_funding_time,
        funding_interval: interval.num_hours() as i32,
        // Caps differ per market and are not part of this response.
        funding_rate_cap_floor: Decimal::ZERO,
    })
}

pub fn to_trade(t: TradeData) -> Result<Trade> {
    Ok(Trade {
        id: t.tid.to_string(),
        symbol: txflow_normalize_symbol(&t.symbol),
        price: t.px,
        quantity: t.sz,
        side: match t.side {
            Side::Buy => OrderSide::Buy,
            Side::Sell => OrderSide::Sell,
        },
        timestamp: time(t.time)?,
    })
}

pub fn to_kline(c: &Candle, symbol: &str, interval: &str) -> Result<Kline> {
    let open_time = time(c.open_time)?;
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
        // Not in the response; approximated with the close price.
        turnover: (c.volume * c.close).round_dp(USD_DP),
    })
}

// ---- orderbook ----

/// One market's book, rebuilt from `l2BookDepth` frames: a snapshot, then deltas that each
/// name the frame they follow. The server also repeats snapshots every few seconds.
#[derive(Default)]
pub struct BookState {
    /// `None` until the first snapshot.
    seq: Option<u64>,
    bids: BTreeMap<Decimal, Decimal>,
    asks: BTreeMap<Decimal, Decimal>,
}

impl BookState {
    /// Applies one frame and returns the resulting book. An error means a frame was missed, so
    /// the state is unusable and the caller must start over from a new snapshot.
    pub fn apply(&mut self, frame: BookFrame) -> Result<Orderbook> {
        if frame.kind == BookFrameKind::Snapshot {
            self.bids.clear();
            self.asks.clear();
        } else {
            ensure!(
                self.seq.is_some() && self.seq == frame.prev_seq,
                "TxFlow orderbook gap on {}: have seq {:?}, update follows {:?}",
                frame.coin,
                self.seq,
                frame.prev_seq
            );
        }
        self.seq = Some(frame.seq);

        let [bids, asks] = frame.levels;
        for (side, levels) in [(&mut self.bids, bids), (&mut self.asks, asks)] {
            for level in levels {
                if level.sz.is_zero() {
                    side.remove(&level.px);
                } else {
                    side.insert(level.px, level.sz);
                }
            }
        }

        let level = |(price, quantity): (&Decimal, &Decimal)| OrderbookLevel {
            price: *price,
            quantity: *quantity,
        };
        Ok(Orderbook {
            symbol: txflow_normalize_symbol(&frame.coin),
            bids: self
                .bids
                .iter()
                .rev()
                .take(BOOK_LEVELS)
                .map(level)
                .collect(),
            asks: self.asks.iter().take(BOOK_LEVELS).map(level).collect(),
            timestamp: time(frame.time)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    // Captured from the live API on 2026-12-24.
    const CTX: &str = r#"{"coin":"95","instrumentId":95,"dayNtlVlm":"3293.25069","coinVlm":"21212.700000000004","prevDayPx":"0.1495","lastPrice":"0.1622","dayHighPx":"0.1669","dayLowPx":"0.1493","openInterest":"121611.4","oraclePx":"0.1628","markPx":"0.1621","blockTime":1798090877737,"nodeCtx":{"funding":"-0.01923781","openInterest":"121611.4","oraclePx":"0.1628","markPx":"0.1621","midPx":"0.1621","impactPxs":["0.1619","0.1623"],"lastPrice":"0.1622","nextFundingTime":1798092000000,"prevFundingTime":1798088400000,"blockTime":1798090877737}}"#;

    fn ctx() -> AssetCtx {
        serde_json::from_str(CTX).unwrap()
    }

    fn frame(kind: &str, seq: u64, prev: Option<u64>, bids: &str, asks: &str) -> BookFrame {
        let prev = prev.map_or("null".to_string(), |p| p.to_string());
        serde_json::from_str(&format!(
            r#"{{"coin":"CYBER-USDC","id":95,"time":1798090927283,"seq":{seq},"prevSeq":{prev},"type":"{kind}","levels":[{bids},{asks}]}}"#
        ))
        .unwrap()
    }

    fn state_with_snapshot() -> BookState {
        let mut state = BookState::default();
        let bids = r#"[{"px":"0.1619","sz":"5","n":1},{"px":"0.1620","sz":"7","n":1}]"#;
        let asks = r#"[{"px":"0.1623","sz":"3","n":1},{"px":"0.1622","sz":"2","n":1}]"#;
        let book = state
            .apply(frame("snapshot", 10, None, bids, asks))
            .unwrap();
        assert_eq!(book.symbol, "CYBER");
        assert_eq!(
            (book.bids[0].price, book.bids[1].price),
            (dec!(0.1620), dec!(0.1619))
        );
        assert_eq!(
            (book.asks[0].price, book.asks[1].price),
            (dec!(0.1622), dec!(0.1623))
        );
        state
    }

    // Aliased symbols are covered in `tests/symbol_parsing_tests.rs`: loading the alias file
    // here would change process-wide state under every other unit test in this crate.
    #[test]
    fn test_symbols_round_trip_and_are_idempotent() {
        assert_eq!(txflow_parse_symbol("btc"), "BTC-USDC");
        assert_eq!(txflow_parse_symbol("BTC-USDC"), "BTC-USDC");
        assert_eq!(txflow_normalize_symbol("BTC-USDC"), "BTC");
        assert_eq!(txflow_normalize_symbol("BTC"), "BTC");
        assert_eq!(txflow_parse_symbol("EURUSD"), "EURUSD-USDC");
    }

    #[test]
    fn test_ticker_field_semantics() {
        let mut state = state_with_snapshot();
        let book = state
            .apply(frame("delta", 11, Some(10), "[]", "[]"))
            .unwrap();
        let t = to_ticker(&ctx(), &book).unwrap();
        assert_eq!(t.symbol, "CYBER");
        assert_eq!(t.last_price, dec!(0.1622));
        assert_eq!(t.mark_price, dec!(0.1621));
        assert_eq!(t.index_price, dec!(0.1628));
        // Base quantity and USD value must not be swapped.
        assert_eq!(t.volume_24h, dec!(21212.7));
        assert_eq!(t.turnover_24h, dec!(3293.25));
        assert_eq!(t.open_interest, dec!(121611.4));
        assert_eq!(t.open_interest_notional, dec!(19713.21));
        // +8.49% is stored as a ratio.
        assert_eq!(t.price_change_pct, dec!(0.08494983));
        assert_eq!(t.price_change_24h, dec!(0.0127));
        assert_eq!((t.best_bid_price, t.best_bid_qty), (dec!(0.1620), dec!(7)));
        assert_eq!((t.best_ask_price, t.best_ask_qty), (dec!(0.1622), dec!(2)));
        assert_eq!(t.timestamp.timestamp_millis(), 1798090877737);
    }

    #[test]
    fn test_funding_percentage_becomes_a_ratio() {
        let f = to_funding_rate(&ctx(), "CYBER".into()).unwrap();
        assert_eq!(f.funding_rate, dec!(-0.0001923781));
        assert_eq!(f.funding_interval, 1);
        assert_eq!(f.next_funding_time.timestamp_millis(), 1798092000000);
        let stats = to_market_stats(&ctx(), "CYBER".into()).unwrap();
        assert_eq!(stats.funding_rate, f.funding_rate);
    }

    #[test]
    fn test_empty_fields_read_as_zero() {
        let raw = r#"{"coin":"99999","instrumentId":99999,"dayNtlVlm":"0","coinVlm":"0","prevDayPx":"","lastPrice":"","dayHighPx":"","dayLowPx":"","openInterest":"","oraclePx":"","markPx":"","blockTime":0}"#;
        let c: AssetCtx = serde_json::from_str(raw).unwrap();
        assert_eq!(c.mark_px, Decimal::ZERO);
        assert_eq!(price_change(&c), (Decimal::ZERO, Decimal::ZERO));
        assert!(to_funding_rate(&c, "X".into()).is_err());
    }

    #[test]
    fn test_market() {
        let raw = r#"{"name":"BTC-USDC","currencyType":"usdc","baseCurrency":"BTC","quoteCurrency":"USDC","basePrecision":"0.0001","quotePrecision":"0.01","szDecimals":4,"maxLeverage":75,"tokens":[2,1],"index":1,"priceTick":"0.1","pricePrecision":"0.1","bookTicks":["0.1","1","10"],"maxLimitOrderSize":1000,"maxMarketOrderSize":100,"haltTrading":false,"onlyIsolated":false,"delisted":false,"useNotionalMargin":true}"#;
        let m = to_market(&serde_json::from_str(raw).unwrap());
        assert_eq!(
            (m.symbol.as_str(), m.contract.as_str()),
            ("BTC", "BTC-USDC")
        );
        assert_eq!((m.price_scale, m.quantity_scale), (1, 4));
        assert_eq!((m.max_order_qty, m.max_leverage), (dec!(1000), dec!(75)));
    }

    #[test]
    fn test_kline() {
        let raw = r#"{"t":1798088400000,"o":"47132.7","h":"47531.7","l":"47116.7","c":"47357.6","v":"22.1467","n":709,"s":"1","i":"1h","T":1798091999999,"priceType":"last"}"#;
        let k = to_kline(&serde_json::from_str(raw).unwrap(), "BTC", "1h").unwrap();
        assert_eq!(k.close_time - k.open_time, Duration::hours(1));
        assert_eq!(k.volume, dec!(22.1467));
        assert_eq!(k.turnover, dec!(1048814.56));
        assert!(interval_duration("1w").is_err());
    }

    #[test]
    fn test_book_delta_updates_adds_and_removes_levels() {
        let mut state = state_with_snapshot();
        let bids = r#"[{"px":"0.162","sz":"0","n":0},{"px":"0.1618","sz":"9","n":1}]"#;
        let asks = r#"[{"px":"0.1622","sz":"4","n":2}]"#;
        let book = state
            .apply(frame("delta", 11, Some(10), bids, asks))
            .unwrap();
        let prices: Vec<_> = book.bids.iter().map(|l| l.price).collect();
        // "0.162" removes the level sent earlier as "0.1620".
        assert_eq!(prices, [dec!(0.1619), dec!(0.1618)]);
        assert_eq!(book.asks[0].quantity, dec!(4));
        assert_eq!(book.asks.len(), 2);
    }

    #[test]
    fn test_book_repeated_snapshot_replaces_everything() {
        let mut state = state_with_snapshot();
        let bids = r#"[{"px":"0.15","sz":"1","n":1}]"#;
        let book = state
            .apply(frame("snapshot", 50, None, bids, "[]"))
            .unwrap();
        assert_eq!((book.bids.len(), book.asks.len()), (1, 0));
        assert!(state
            .apply(frame("delta", 51, Some(50), "[]", "[]"))
            .is_ok());
    }

    #[test]
    fn test_book_missed_frame_is_an_error() {
        let mut state = state_with_snapshot();
        assert!(state
            .apply(frame("delta", 12, Some(11), "[]", "[]"))
            .is_err());
        // A delta before any snapshot.
        for prev in [None, Some(10)] {
            assert!(BookState::default()
                .apply(frame("delta", 11, prev, "[]", "[]"))
                .is_err());
        }
    }
}
