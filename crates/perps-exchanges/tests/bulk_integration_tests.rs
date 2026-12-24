//! Live tests against Bulk's public API.
//!
//! An unreachable API only prints a note, as in the other exchange suites, but any response
//! that does arrive must hold sensible values. All REST checks share one client, so they
//! share its rate limiter (Bulk allows 5 requests/second per IP).

use chrono::{Duration, Utc};
use futures::StreamExt;
use perps_core::streaming::IPerpsStream;
use perps_core::IPerps;
use perps_exchanges::bulk::{BulkClient, BulkWsClient};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use std::sync::OnceLock;

fn client() -> &'static BulkClient {
    static CLIENT: OnceLock<BulkClient> = OnceLock::new();
    CLIENT.get_or_init(BulkClient::new)
}

/// Unwraps a live result. Only transport failures end the test early; anything else, such as
/// a response that no longer parses, is a real failure.
macro_rules! live {
    ($call:expr) => {
        match $call.await {
            Ok(value) => value,
            Err(e) if e.chain().any(|c| c.is::<reqwest::Error>()) => {
                eprintln!("Bulk API unavailable, skipping: {e:#}");
                return;
            }
            Err(e) => panic!("{e:#}"),
        }
    };
}

#[tokio::test]
async fn test_markets() {
    let markets = live!(client().get_markets());
    assert!(markets.iter().any(|m| m.symbol == "BTC"));
    assert!(markets.iter().all(|m| m.max_leverage > Decimal::ZERO));

    let btc = live!(client().get_market("BTC"));
    assert_eq!(btc.contract, "BTC-USD");
    assert!(live!(client().is_supported("btc")));
    assert!(!live!(client().is_supported("NOTACOIN")));
}

#[tokio::test]
async fn test_ticker() {
    let t = live!(client().get_ticker("BTC"));
    assert_eq!(t.symbol, "BTC");
    for value in [
        t.last_price,
        t.mark_price,
        t.index_price,
        t.volume_24h,
        t.open_interest,
    ] {
        assert!(value > Decimal::ZERO);
    }
    assert!(t.best_bid_price > Decimal::ZERO && t.best_bid_price < t.best_ask_price);
    assert!(t.price_change_pct.abs() < dec!(0.5), "must be a ratio");
    let implied = t.volume_24h * t.last_price;
    assert!((implied - t.turnover_24h).abs() / t.turnover_24h < dec!(0.01));
    assert!((Utc::now() - t.timestamp).num_minutes().abs() < 5);
}

#[tokio::test]
async fn test_all_tickers_and_stats() {
    let markets = live!(client().get_markets());
    let tickers = live!(client().get_all_tickers());
    let stats = live!(client().get_all_market_stats());
    // A few markets may fail or change status in between, but not most of them.
    assert!(tickers.len() * 10 >= markets.len() * 9);
    assert!(stats.len() * 10 >= markets.len() * 9);
    assert!(tickers.iter().all(|t| t.mark_price > Decimal::ZERO));
}

#[tokio::test]
async fn test_orderbook() {
    let books = live!(client().get_orderbook("BTC", 20));
    let book = &books.orderbooks[0];
    assert_eq!(book.symbol, "BTC");
    assert_eq!((book.bids.len(), book.asks.len()), (20, 20));
    assert!(book.bids.windows(2).all(|w| w[0].price > w[1].price));
    assert!(book.asks.windows(2).all(|w| w[0].price < w[1].price));
    assert!(book.bids[0].price < book.asks[0].price);
}

#[tokio::test]
async fn test_funding_open_interest_and_stats() {
    let funding = live!(client().get_funding_rate("BTC"));
    assert!(funding.funding_rate.abs() <= dec!(0.01), "must be a ratio");
    assert_eq!(funding.funding_interval, 1);
    assert!(funding.next_funding_time > funding.funding_time);

    let oi = live!(client().get_open_interest("BTC"));
    assert!(oi.open_interest > Decimal::ZERO && oi.open_value > oi.open_interest);

    let stats = live!(client().get_market_stats("BTC"));
    assert!(stats.mark_price > Decimal::ZERO && stats.turnover_24h > stats.volume_24h);
}

#[tokio::test]
async fn test_funding_history() {
    let end = Utc::now();
    let start = end - Duration::days(1);
    let day = live!(client().get_funding_rate_history("BTC", Some(start), Some(end), None));
    assert!((20..=25).contains(&day.len()), "got {}", day.len());
    assert!(day
        .iter()
        .all(|r| r.funding_time >= start && r.funding_time <= end));

    let latest = live!(client().get_funding_rate_history("BTC", None, None, Some(3)));
    assert!(!latest.is_empty() && latest.len() <= 3);
    assert!(latest
        .iter()
        .all(|r| end - r.funding_time < Duration::hours(5)));

    // Paging forward keeps the oldest rows.
    let first = live!(client().get_funding_rate_history("BTC", Some(start), Some(end), Some(2)));
    assert_eq!(first[0].funding_time, day[0].funding_time);
}

#[tokio::test]
async fn test_klines() {
    let latest = live!(client().get_klines("BTC", "1h", None, None, Some(5)));
    assert_eq!(latest.len(), 5);
    assert!(latest
        .iter()
        .all(|k| k.low <= k.high && k.close > Decimal::ZERO));
    assert!(Utc::now() - latest[4].open_time < Duration::hours(3));

    let end = Utc::now();
    let start = end - Duration::hours(12);
    let first = live!(client().get_klines("BTC", "1h", Some(start), Some(end), Some(3)));
    assert_eq!(first.len(), 3);
    assert!(first[0].open_time >= start && first[0].open_time < start + Duration::hours(2));

    assert!(client()
        .get_klines("BTC", "7m", None, None, None)
        .await
        .is_err());
}

#[tokio::test]
async fn test_recent_trades_error_points_to_streaming() {
    let error = client().get_recent_trades("BTC", 10).await.unwrap_err();
    assert!(error.to_string().contains("stream"));
}

#[tokio::test]
async fn test_ws_orderbook() {
    let mut stream = match BulkWsClient::new()
        .stream_orderbooks(vec!["BTC".to_string()])
        .await
    {
        Ok(stream) => stream,
        Err(e) => return eprintln!("Bulk WebSocket unavailable, skipping: {e:#}"),
    };
    let book = tokio::time::timeout(std::time::Duration::from_secs(10), stream.next())
        .await
        .expect("no orderbook within 10s")
        .expect("stream ended")
        .unwrap();
    assert_eq!(book.symbol, "BTC");
    assert!(book.bids[0].price < book.asks[0].price);
}
