//! Live tests against Ondo Perps' public API.
//!
//! An unreachable API only prints a note, as in the other exchange suites, but any response
//! that does arrive must hold sensible values. Each test needs its own client: they run on
//! separate Tokio runtimes, and a shared HTTP/2 connection dies with the runtime that opened it.

use chrono::{Duration, Utc};
use futures::StreamExt;
use perps_core::streaming::IPerpsStream;
use perps_core::IPerps;
use perps_exchanges::ondo::{OndoClient, OndoWsClient};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

/// Checked with a plain TCP connection, so that a TLS or protocol problem on our side counts
/// as a failure instead of looking like an outage.
fn host_is_unreachable() -> bool {
    std::net::TcpStream::connect("api.ondoperps.xyz:443").is_err()
}

/// Unwraps a live result. Only an unreachable host ends the test early.
macro_rules! live {
    ($call:expr) => {
        match $call.await {
            Ok(value) => value,
            Err(e) if host_is_unreachable() => {
                eprintln!("Ondo API unavailable, skipping: {e:#}");
                return;
            }
            Err(e) => panic!("{e:#}"),
        }
    };
}

#[tokio::test]
async fn test_markets() {
    let client = OndoClient::new();
    let markets = live!(client.get_markets());
    assert!(markets.len() > 50);
    assert!(markets.iter().all(|m| m.max_leverage > Decimal::ZERO));

    let btc = live!(client.get_market("BTC"));
    assert_eq!(btc.contract, "BTC-USD.P");
    assert!(live!(client.is_supported("btc")));
    assert!(!live!(client.is_supported("NOTACOIN")));
}

#[tokio::test]
async fn test_ticker() {
    let client = OndoClient::new();
    let t = live!(client.get_ticker("BTC"));
    assert_eq!(t.symbol, "BTC");
    for value in [
        t.last_price,
        t.mark_price,
        t.index_price,
        t.volume_24h,
        t.open_interest,
        t.best_bid_qty,
        t.best_ask_qty,
    ] {
        assert!(value > Decimal::ZERO);
    }
    assert!(t.best_bid_price > Decimal::ZERO && t.best_bid_price < t.best_ask_price);
    assert!(t.price_change_pct.abs() < dec!(0.5), "must be a ratio");
    let implied = t.volume_24h * t.last_price;
    assert!((implied - t.turnover_24h).abs() / t.turnover_24h < dec!(0.01));
    let implied = t.open_interest * t.mark_price;
    assert!((implied - t.open_interest_notional).abs() / implied < dec!(0.02));
    assert!((Utc::now() - t.timestamp).num_minutes().abs() < 5);

    assert!(client.get_ticker("NOTACOIN").await.is_err());
}

#[tokio::test]
async fn test_all_tickers_and_stats_cover_every_market() {
    let client = OndoClient::new();
    let markets = live!(client.get_markets());
    let tickers = live!(client.get_all_tickers());
    let stats = live!(client.get_all_market_stats());
    // `/markets` is cached by the server, so a status change can show up there later.
    assert!(tickers.len().abs_diff(markets.len()) <= 2);
    assert_eq!(stats.len(), tickers.len());
    assert!(tickers.iter().all(|t| t.mark_price > Decimal::ZERO));
}

#[tokio::test]
async fn test_orderbook() {
    let client = OndoClient::new();
    let books = live!(client.get_orderbook("BTC", 20));
    let book = &books.orderbooks[0];
    assert_eq!(book.symbol, "BTC");
    assert_eq!((book.bids.len(), book.asks.len()), (20, 20));
    assert!(book.bids.windows(2).all(|w| w[0].price > w[1].price));
    assert!(book.asks.windows(2).all(|w| w[0].price < w[1].price));
    assert!(book.bids[0].price < book.asks[0].price);
}

#[tokio::test]
async fn test_funding_open_interest_and_stats() {
    let client = OndoClient::new();
    let funding = live!(client.get_funding_rate("BTC"));
    assert!(funding.funding_rate.abs() <= dec!(0.01), "must be a ratio");
    assert_eq!(funding.funding_interval, 1);
    assert!(funding.next_funding_time - funding.funding_time <= Duration::hours(1));

    let oi = live!(client.get_open_interest("BTC"));
    assert!(oi.open_interest > Decimal::ZERO && oi.open_value > oi.open_interest);

    let stats = live!(client.get_market_stats("BTC"));
    assert!(stats.mark_price > Decimal::ZERO && stats.turnover_24h > stats.volume_24h);
}

#[tokio::test]
async fn test_funding_history() {
    let client = OndoClient::new();
    let end = Utc::now();
    let start = end - Duration::days(1);
    let day = live!(client.get_funding_rate_history("BTC", Some(start), Some(end), None));
    assert!((23..=25).contains(&day.len()), "got {}", day.len());
    assert!(day
        .windows(2)
        .all(|w| w[0].funding_time < w[1].funding_time));
    assert!(day
        .iter()
        .all(|r| r.funding_time >= start && r.funding_time <= end));

    let latest = live!(client.get_funding_rate_history("BTC", None, None, Some(3)));
    assert_eq!(latest.len(), 3);
    assert!(end - latest[2].funding_time < Duration::hours(2));

    // Paging forward keeps the oldest rates.
    let first = live!(client.get_funding_rate_history("BTC", Some(start), Some(end), Some(2)));
    assert_eq!(first.len(), 2);
    assert_eq!(first[0].funding_time, day[0].funding_time);

    // More than one page.
    let long = live!(client.get_funding_rate_history("BTC", None, None, Some(1500)));
    assert_eq!(long.len(), 1500);
    assert!(long
        .windows(2)
        .all(|w| w[0].funding_time < w[1].funding_time));
}

#[tokio::test]
async fn test_klines() {
    let client = OndoClient::new();
    let latest = live!(client.get_klines("BTC", "1h", None, None, Some(5)));
    assert_eq!(latest.len(), 5);
    assert!(latest
        .iter()
        .all(|k| k.low <= k.high && k.close > Decimal::ZERO));
    assert!(Utc::now() - latest[4].open_time < Duration::hours(1));

    let end = Utc::now();
    let start = end - Duration::hours(12);
    let first = live!(client.get_klines("BTC", "1h", Some(start), Some(end), Some(3)));
    assert_eq!(first.len(), 3);
    assert!(first[0].open_time >= start && first[0].open_time < start + Duration::hours(1));

    // 5760 minutes need two requests; the shared boundary bar must not appear twice.
    let start = end - Duration::days(4);
    let long = live!(client.get_klines("BTC", "1m", Some(start), Some(end), None));
    assert!(long.len() > 5000, "got {}", long.len());
    assert!(long.windows(2).all(|w| w[0].open_time < w[1].open_time));

    assert!(client
        .get_klines("BTC", "7m", None, None, None)
        .await
        .is_err());
}

#[tokio::test]
async fn test_recent_trades() {
    let client = OndoClient::new();
    let trades = live!(client.get_recent_trades("BTC", 10));
    assert_eq!(trades.len(), 10);
    assert!(trades
        .iter()
        .all(|t| t.symbol == "BTC" && t.price > Decimal::ZERO && t.quantity > Decimal::ZERO));
    assert!(trades[0].timestamp >= trades[9].timestamp);
}

#[tokio::test]
async fn test_ws_orderbook() {
    let mut stream = match OndoWsClient::new()
        .stream_orderbooks(vec!["BTC".to_string()])
        .await
    {
        Ok(stream) => stream,
        Err(e) if host_is_unreachable() => {
            return eprintln!("Ondo WebSocket unavailable, skipping: {e:#}")
        }
        Err(e) => panic!("{e:#}"),
    };
    let book = tokio::time::timeout(std::time::Duration::from_secs(10), stream.next())
        .await
        .expect("no orderbook within 10s")
        .expect("stream ended")
        .unwrap();
    assert_eq!(book.symbol, "BTC");
    assert!(book.bids[0].price < book.asks[0].price);
}
