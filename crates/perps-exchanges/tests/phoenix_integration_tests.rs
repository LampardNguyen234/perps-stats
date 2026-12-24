//! Live tests against Phoenix's public API.
//!
//! An unreachable API only prints a note, as in the other exchange suites, but any response
//! that does arrive must hold sensible values. The REST limit (about 1 request per second per
//! IP) is shared by all tests, so they send as few requests as possible.

use chrono::{Duration, Utc};
use futures::StreamExt;
use perps_core::streaming::{IPerpsStream, StreamConfig, StreamDataType, StreamEvent};
use perps_core::IPerps;
use perps_exchanges::phoenix::{PhoenixClient, PhoenixWsClient};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

/// Checked with a plain TCP connection, so that a TLS or protocol problem on our side counts
/// as a failure instead of looking like an outage.
fn host_is_unreachable() -> bool {
    std::net::TcpStream::connect("perp-api.phoenix.trade:443").is_err()
}

/// Unwraps a live result. Only an unreachable host ends the test early.
macro_rules! live {
    ($call:expr) => {
        match $call.await {
            Ok(value) => value,
            Err(e) if host_is_unreachable() => {
                eprintln!("Phoenix API unavailable, skipping: {e:#}");
                return;
            }
            Err(e) => panic!("{e:#}"),
        }
    };
}

#[tokio::test]
async fn test_markets() {
    let client = PhoenixClient::new();
    let markets = live!(client.get_markets());
    assert!(markets.len() > 50);
    assert!(markets
        .iter()
        .all(|m| m.max_leverage > Decimal::ZERO && m.min_order_qty > Decimal::ZERO));
    assert_eq!(live!(client.get_market("BTC")).contract, "BTC");
    assert!(live!(client.is_supported("btc")));
    assert!(!live!(client.is_supported("NOTACOIN")));

    let started = std::time::Instant::now();
    assert!(client.get_ticker("NOTACOIN").await.is_err());
    assert!(client.get_orderbook("NOTACOIN", 10).await.is_err());
    assert!(started.elapsed().as_secs() < 5, "must not wait for a book");
}

#[tokio::test]
async fn test_ticker_funding_and_stats() {
    let client = PhoenixClient::new();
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
    assert!((t.best_bid_price / t.mark_price - Decimal::ONE).abs() < dec!(0.01));
    assert!(t.price_change_pct.abs() < dec!(0.5), "must be a ratio");
    let implied = t.volume_24h * t.last_price;
    assert!((implied - t.turnover_24h).abs() / t.turnover_24h < dec!(0.2));
    assert!((Utc::now() - t.timestamp).num_minutes().abs() < 5);

    let funding = live!(client.get_funding_rate("BTC"));
    // Typical rates are near 0.00125% per hour. Left as a percentage they would fail this.
    assert!(funding.funding_rate.abs() < dec!(0.0003));
    assert_eq!(funding.funding_interval, 1);
    assert!(funding.next_funding_time - funding.funding_time <= Duration::hours(1));

    let oi = live!(client.get_open_interest("BTC"));
    assert!(oi.open_interest > Decimal::ZERO && oi.open_value > oi.open_interest);
    let stats = live!(client.get_market_stats("BTC"));
    assert!(stats.mark_price > Decimal::ZERO && stats.turnover_24h > stats.volume_24h);
    assert!(live!(client.get_all_tickers()).len() > 50);
    assert!(live!(client.get_all_market_stats()).len() > 50);
}

#[tokio::test]
async fn test_orderbook_reaches_every_reported_spread() {
    let client = PhoenixClient::new();
    for symbol in ["BTC", "ETH", "NVDA"] {
        let books = live!(client.get_orderbook(symbol, 1000));
        let book = &books.orderbooks[0];
        assert_eq!(book.symbol, symbol);
        assert!(book.bids.windows(2).all(|w| w[0].price > w[1].price));
        assert!(book.asks.windows(2).all(|w| w[0].price < w[1].price));
        assert!(book.bids[0].price < book.asks[0].price);
        assert!(book.max_bid_bps() > Some(dec!(20)) && book.max_ask_bps() > Some(dec!(20)));
    }
    let top = live!(client.get_orderbook("BTC", 5));
    assert_eq!(top.orderbooks[0].size(), (5, 5));
}

#[tokio::test]
async fn test_funding_history() {
    let client = PhoenixClient::new();
    let latest = live!(client.get_funding_rate_history("BTC", None, None, Some(5)));
    assert_eq!(latest.len(), 5);
    assert!(latest.iter().all(|f| f.funding_rate.abs() < dec!(0.0003)));
    assert!(Utc::now() - latest[4].funding_time < Duration::hours(2));

    // Longer than the one year allowed per request.
    let start = Utc::now() - Duration::days(380);
    let long = live!(client.get_funding_rate_history("BTC", Some(start), None, None));
    assert!(long.len() > 8000, "got {}", long.len());
    assert!(long
        .windows(2)
        .all(|w| w[0].funding_time < w[1].funding_time));
    let first = live!(client.get_funding_rate_history("BTC", Some(start), None, Some(3)));
    assert_eq!(first.len(), 3);
    assert_eq!(first[0].funding_time, long[0].funding_time);
}

#[tokio::test]
async fn test_klines() {
    let client = PhoenixClient::new();
    let latest = live!(client.get_klines("BTC", "1h", None, None, Some(5)));
    assert_eq!(latest.len(), 5);
    assert!(latest
        .iter()
        .all(|k| k.low <= k.high && k.close > Decimal::ZERO));
    assert!(Utc::now() - latest[4].open_time < Duration::hours(1));

    // 11520 minutes need two pages.
    let end = Utc::now();
    let start = end - Duration::days(8);
    let long = live!(client.get_klines("BTC", "1m", Some(start), Some(end), None));
    assert!((11519..=11521).contains(&long.len()), "got {}", long.len());
    assert!(long
        .windows(2)
        .all(|w| w[1].open_time - w[0].open_time == Duration::minutes(1)));
    let first = live!(client.get_klines("BTC", "1m", Some(start), Some(end), Some(3)));
    assert_eq!(first.len(), 3);
    assert_eq!(first[0].open_time, long[0].open_time);

    assert!(client
        .get_klines("BTC", "1w", None, None, None)
        .await
        .is_err());
}

#[tokio::test]
async fn test_recent_trades() {
    let client = PhoenixClient::new();
    let trades = live!(client.get_recent_trades("BTC", 10));
    assert_eq!(trades.len(), 10);
    assert!(trades
        .iter()
        .all(|t| t.symbol == "BTC" && t.price > Decimal::ZERO && t.quantity > Decimal::ZERO));
    assert!(trades[0].timestamp >= trades[9].timestamp);
}

/// Runs longer than a minute to catch servers that drop clients which send nothing.
#[tokio::test]
async fn test_ws_stream_stays_connected() {
    let config = StreamConfig {
        symbols: vec!["BTC".to_string(), "NOTACOIN".to_string()],
        data_types: vec![StreamDataType::Orderbook, StreamDataType::Trade],
        auto_reconnect: false,
        kline_interval: None,
    };
    let mut stream = live!(PhoenixWsClient::new().stream_multi(config));
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(70);
    let mut books = 0;
    while let Ok(event) = tokio::time::timeout_at(deadline, stream.next()).await {
        match event.expect("stream ended early").unwrap() {
            StreamEvent::Orderbook(book) => {
                assert_eq!(book.symbol, "BTC");
                assert!(book.bids[0].price < book.asks[0].price);
                books += 1;
            }
            StreamEvent::Trade(trade) => assert_eq!(trade.symbol, "BTC"),
            _ => panic!("unexpected event"),
        }
    }
    assert!(books > 10, "got {books} books in 70s");
}
