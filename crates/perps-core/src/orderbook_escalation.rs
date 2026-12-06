use crate::types::Orderbook;
use anyhow::Result;
use rust_decimal::Decimal;
use std::future::Future;

/// Thresholds for the sequential fine→mid→coarse orderbook escalation. Tune per
/// exchange/venue: a deep CEX can run a tight `exit_bps`/low `max_trade_notional`
/// (cheap to stop early), a thin DEX may need wider ones to actually catch coverage.
#[derive(Clone, Copy, Debug)]
pub struct EscalationConfig {
    /// Floor: the widest spread band liquidity-depth calc queries. Escalation never
    /// stops short of this on both sides, regardless of notional, or bands go uncovered.
    pub min_bps: Decimal,
    /// Once the floor is met, stop escalating as soon as EITHER side reaches this.
    pub exit_bps: Decimal,
    /// Once the floor is met, stop escalating as soon as EITHER side carries this much notional.
    pub max_trade_notional: Decimal,
}

impl EscalationConfig {
    fn reaches_target(&self, book: &Orderbook) -> bool {
        let min_bps_ok = matches!(book.max_bid_bps(), Some(b) if b >= self.min_bps)
            && matches!(book.max_ask_bps(), Some(a) if a >= self.min_bps);
        if !min_bps_ok {
            return false;
        }
        let exit_bps_ok = matches!(book.max_bid_bps(), Some(b) if b >= self.exit_bps)
            || matches!(book.max_ask_bps(), Some(a) if a >= self.exit_bps);
        let (bid_notional, ask_notional) = book.total_notional();
        let notional_ok =
            bid_notional >= self.max_trade_notional || ask_notional >= self.max_trade_notional;
        exit_bps_ok || notional_ok
    }

    /// A side that hasn't meaningfully widened since the previous (finer) fetch and is
    /// still under `min_bps` has hit its real depth ceiling — escalating further would
    /// cost another request for no new coverage. Requires both an absolute (5bps) and
    /// relative (10%) move to count as real widening, so tiny numbers don't look "stuck"
    /// from rounding alone.
    fn plateaued_below_floor(&self, prev: Option<Decimal>, cur: Option<Decimal>) -> bool {
        let cur = cur.unwrap_or(Decimal::ZERO);
        if cur >= self.min_bps {
            return false;
        }
        let Some(prev) = prev else {
            return false;
        };
        let min_move = (prev / Decimal::from(10)).max(Decimal::from(5));
        (cur - prev).abs() <= min_move
    }
}

/// Fetches orderbooks at each resolution in `levels` (fine→coarse), stopping early once
/// `config`'s target is reached or a side plateaus below the floor. `fetch` maps a
/// resolution (agg_level, nSigFigs, depth bucket — whatever the exchange calls it) to an
/// `Orderbook`, with `exchange_label`/`symbol` used only for tracing. Errors from `fetch`
/// are logged and that resolution is skipped (not fatal) — matches each exchange's prior
/// per-resolution error handling.
pub async fn fetch_orderbooks_escalating<L, F, Fut>(
    levels: &[L],
    config: &EscalationConfig,
    exchange_label: &str,
    symbol: &str,
    mut fetch: F,
) -> Vec<Orderbook>
where
    L: std::fmt::Display + Copy,
    F: FnMut(L) -> Fut,
    Fut: Future<Output = Result<Orderbook>>,
{
    let mut orderbooks = Vec::new();
    let mut prev_bid_bps = None;
    let mut prev_ask_bps = None;

    for level in levels {
        match fetch(*level).await {
            Ok(book) => {
                tracing::debug!(
                    "[{}] ✓ resolution={} orderbook fetched for {} (notional={:?}): {} bids, {} asks",
                    exchange_label,
                    level,
                    symbol,
                    book.total_notional(),
                    book.bids.len(),
                    book.asks.len(),
                );
                let done = config.reaches_target(&book);
                let cur_bid_bps = book.max_bid_bps();
                let cur_ask_bps = book.max_ask_bps();
                let stuck = config.plateaued_below_floor(prev_bid_bps, cur_bid_bps)
                    || config.plateaued_below_floor(prev_ask_bps, cur_ask_bps);
                orderbooks.push(book);
                if done {
                    break;
                }
                if stuck {
                    tracing::debug!(
                        "[{}] {} plateaued below {}bps at resolution={}, stopping early",
                        exchange_label,
                        symbol,
                        config.min_bps,
                        level
                    );
                    break;
                }
                prev_bid_bps = cur_bid_bps;
                prev_ask_bps = cur_ask_bps;
            }
            Err(e) => {
                tracing::warn!(
                    "[{}] resolution={} orderbook failed for {}: {}",
                    exchange_label,
                    level,
                    symbol,
                    e
                );
            }
        }
    }

    orderbooks
}
