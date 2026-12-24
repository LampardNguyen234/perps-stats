//! Live tests against TxFlow's public API.
//!
//! An unreachable API only prints a note, as in the other exchange suites, but any response
//! that does arrive must hold sensible values. Each test needs its own client: they run on
//! separate Tokio runtimes, and a shared HTTP/2 connection dies with the runtime that opened it.

use chrono::{Duration, Utc};
use futures::StreamExt;
use perps_core::streaming::{IPerpsStream, StreamConfig, StreamDataType, StreamEvent};
use perps_core::IPerps;
use perps_exchanges::txflow::{TxflowClient, TxflowWsClient};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

/// Checked with a plain TCP connection, so that a TLS or protocol problem on our side counts
/// as a failure instead of looking like an outage.
fn host_is_unreachable() -> bool {
    std::net::TcpStream::connect("rpc.txflow.com:443").is_err()
}

/// Unwraps a live result. Only an unreachable host ends the test early.
macro_rules! live {
    ($call:expr) => {
        match $call.await {
            Ok(value) => value,
            Err(e) if host_is_unreachable() => {
                eprintln!("TxFlow API unavailable, skipping: {e:#}");
                return;
            }
            Err(e) => panic!("{e:#}"),
        }
    };
}

#[tokio::test]
async fn test_markets() {
    let client = TxflowClient::new();
    let markets = live!(client.get_markets());
    assert!(markets.len() > 100);
    assert!(markets.iter().all(|m| m.max_leverage > Decimal::ZERO));

    let btc = live!(client.get_market("BTC"));
    assert_eq!(btc.contract, "BTC-USDC");
    assert!(live!(client.is_supported("btc")));
    assert!(!live!(client.is_supported("NOTACOIN")));
}

#[tokio::test]
async fn test_ticker() {
    let client = TxflowClient::new();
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
}

/// The point of using the WebSocket: the REST book ends about 1 bps from mid on BTC.
#[tokio::test]
async fn test_orderbook_reaches_every_reported_spread() {
    let client = TxflowClient::new();
    for symbol in ["BTC", "ETH"] {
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
async fn test_unknown_symbol_fails_without_waiting() {
    let client = TxflowClient::new();
    live!(client.get_markets());
    let started = std::time::Instant::now();
    assert!(client.get_ticker("NOTACOIN").await.is_err());
    assert!(client.get_orderbook("NOTACOIN", 10).await.is_err());
    assert!(started.elapsed().as_secs() < 5);
}

#[tokio::test]
async fn test_funding_open_interest_and_stats() {
    let client = TxflowClient::new();
    let funding = live!(client.get_funding_rate("BTC"));
    // TxFlow caps BTC at 0.03% per hour, so a rate left as a percentage would exceed this.
    assert!(funding.funding_rate.abs() <= dec!(0.0003));
    assert_eq!(funding.funding_interval, 1);
    assert!(funding.next_funding_time - funding.funding_time <= Duration::hours(1));
    let history = live!(client.get_funding_rate_history("BTC", None, None, None));
    assert_eq!(history.len(), 1);

    let oi = live!(client.get_open_interest("BTC"));
    assert!(oi.open_interest > Decimal::ZERO && oi.open_value > oi.open_interest);

    let stats = live!(client.get_market_stats("BTC"));
    assert!(stats.mark_price > Decimal::ZERO && stats.turnover_24h > stats.volume_24h);
}

#[tokio::test]
async fn test_klines() {
    let client = TxflowClient::new();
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

    // 4320 minutes need two requests; one request that wide would come back empty.
    let start = end - Duration::days(3);
    let long = live!(client.get_klines("BTC", "1m", Some(start), Some(end), None));
    assert!((4319..=4321).contains(&long.len()), "got {}", long.len());
    assert!(long
        .windows(2)
        .all(|w| w[1].open_time - w[0].open_time == Duration::minutes(1)));

    assert!(client
        .get_klines("BTC", "1w", None, None, None)
        .await
        .is_err());
}

#[tokio::test]
async fn test_recent_trades() {
    let client = TxflowClient::new();
    let trades = live!(client.get_recent_trades("BTC", 10));
    assert_eq!(trades.len(), 10);
    assert!(trades
        .iter()
        .all(|t| t.symbol == "BTC" && t.price > Decimal::ZERO && t.quantity > Decimal::ZERO));
    assert!(trades[0].timestamp >= trades[9].timestamp);
}

/// Runs past the server's 16s limit for silent clients, so it also proves the pings work.
#[tokio::test]
async fn test_ws_stream_stays_connected() {
    let config = StreamConfig {
        symbols: vec!["BTC".to_string(), "NOTACOIN".to_string()],
        data_types: vec![StreamDataType::Orderbook, StreamDataType::Trade],
        auto_reconnect: false,
        kline_interval: None,
    };
    let mut stream = live!(TxflowWsClient::new().stream_multi(config));
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(40);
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
    assert!(books > 10, "got {books} books in 40s");
}
