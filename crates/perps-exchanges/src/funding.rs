//! Funding period lengths for exchanges whose funding history does not include them.

use anyhow::Result;
use perps_core::FundingRate;
use serde::Deserialize;
use std::collections::HashMap;
use std::future::Future;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

/// Exchanges change a symbol's period rarely, but a collector runs for weeks.
const INTERVALS_TTL: Duration = Duration::from_secs(3600);

/// Request history from this much before the wanted start, so that the settlement before the first
/// wanted one is included and `set_intervals_from_gaps` can measure its period. The longest period
/// is 8 hours; the rest allows for inexact settlement times.
pub const HISTORY_OVERLAP: chrono::Duration = chrono::Duration::minutes(8 * 60 + 5);

/// Most settlements that fit into `HISTORY_OVERLAP`: hourly ones, plus dividend payments.
pub const HISTORY_OVERLAP_ROWS: u32 = 10;

/// One entry of the `fundingInfo` endpoint, which Binance and Aster share.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FundingInfo {
    pub symbol: String,
    pub funding_interval_hours: i32,
}

/// Cached `fundingInfo`: exchange symbol -> hours per funding period.
#[derive(Default)]
pub struct FundingIntervals(Mutex<Option<(Instant, HashMap<String, i32>)>>);

impl FundingIntervals {
    /// Hours per funding period for `symbol`. Unlisted symbols use the exchange default, 8 hours.
    pub async fn get<F>(&self, symbol: &str, fetch: impl FnOnce() -> F) -> Result<i32>
    where
        F: Future<Output = Result<Vec<FundingInfo>>>,
    {
        // Held during the fetch so that concurrent callers share one request.
        let mut cache = self.0.lock().await;
        if !matches!(&*cache, Some((at, _)) if at.elapsed() < INTERVALS_TTL) {
            let map = fetch()
                .await?
                .into_iter()
                .map(|info| (info.symbol, info.funding_interval_hours))
                .collect();
            *cache = Some((Instant::now(), map));
        }
        let (_, map) = cache.as_ref().expect("filled above");
        Ok(map.get(symbol).copied().unwrap_or(8))
    }
}

/// Sort settled rates oldest first and set each one's period to the time since the previous
/// settlement, because a symbol's period may have changed within the range. Any whole number of
/// hours up to 8 is valid: around a stock's dividend, Binance and Aster switch from 8 hours to 1 and
/// back in the middle of a period, which leaves periods of e.g. 5 and 7 hours. A rate keeps the
/// `funding_interval` it came with where that gap is not a plausible period (for example after a
/// trading halt), and if it is the only one.
pub fn set_intervals_from_gaps(rates: &mut [FundingRate]) {
    rates.sort_by_key(|r| r.funding_time);
    let gaps: Vec<Option<i32>> = rates
        .windows(2)
        .map(|w| {
            let seconds = (w[1].funding_time - w[0].funding_time).num_seconds();
            // Settlement timestamps are a few seconds off the hour.
            let hours = (seconds as f64 / 3600.0).round() as i32;
            (1..=8).contains(&hours).then_some(hours)
        })
        .collect();
    for (i, rate) in rates.iter_mut().enumerate() {
        // The oldest rate has no previous settlement; the next gap is the best evidence.
        if let Some(hours) = gaps.get(i.saturating_sub(1)).copied().flatten() {
            rate.funding_interval = hours;
        }
        rate.next_funding_time =
            rate.funding_time + chrono::Duration::hours(rate.funding_interval.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::DateTime;
    use rust_decimal::Decimal;

    fn rates_at(hours: &[i64]) -> Vec<FundingRate> {
        hours
            .iter()
            .map(|h| {
                let t = DateTime::from_timestamp(h * 3600 + h % 3, 0).unwrap();
                FundingRate {
                    symbol: "BTC".into(),
                    funding_rate: Decimal::ONE,
                    predicted_rate: Decimal::ZERO,
                    funding_time: t,
                    next_funding_time: t,
                    funding_interval: 0,
                    funding_rate_cap_floor: Decimal::ZERO,
                }
            })
            .collect()
    }

    fn intervals(hours: &[i64], current: i32) -> Vec<i32> {
        let mut rates = rates_at(hours);
        for rate in &mut rates {
            rate.funding_interval = current;
        }
        set_intervals_from_gaps(&mut rates);
        rates.iter().map(|r| r.funding_interval).collect()
    }

    #[test]
    fn intervals_follow_a_change_of_period() {
        assert_eq!(intervals(&[24, 16, 8, 28, 32], 4), [8, 8, 8, 4, 4]);
    }

    #[test]
    fn intervals_around_a_dividend() {
        // NVDAUSDT on Binance, 2026-12-01 08:00 to 2026-12-02 16:00
        assert_eq!(
            intervals(&[8, 16, 21, 22, 23, 24, 25, 32, 40], 8),
            [8, 8, 5, 1, 1, 1, 1, 7, 8]
        );
    }

    #[test]
    fn implausible_gaps_and_single_rates_use_the_current_period() {
        assert_eq!(intervals(&[8], 4), [4]);
        assert_eq!(intervals(&[8, 16, 80, 88], 8), [8, 8, 8, 8]);
        assert!(intervals(&[], 8).is_empty());
    }
}
