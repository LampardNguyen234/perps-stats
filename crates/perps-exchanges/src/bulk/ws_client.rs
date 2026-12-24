use super::conversions::{
    bulk_normalize_symbol, bulk_parse_symbol, millis_to_datetime, to_orderbook, to_ticker,
};
use super::types::{BookData, TickerData, TradeData};
use anyhow::{bail, Result};
use async_trait::async_trait;
use futures::{SinkExt, StreamExt};
use perps_core::streaming::*;
use perps_core::types::*;
use serde::Deserialize;
use std::time::Duration;
use tokio_tungstenite::{connect_async, tungstenite::Message};

const WS_URL: &str = "wss://mainnet-ws1.bulk.trade";
/// The server pings idle sockets every 30s, so a longer silence means a dead connection.
const INACTIVITY_TIMEOUT: Duration = Duration::from_secs(60);
/// Levels per side in each snapshot. Measured on all live markets (2026-12-24), this reaches
/// at least 280 bps from mid, far past the 20 bps used for liquidity depth.
const BOOK_LEVELS: u32 = 200;

/// Server frames, told apart by their `type`. Payloads match the REST ones.
#[derive(Deserialize)]
#[serde(tag = "type", content = "data")]
enum Frame {
    #[serde(rename = "ticker")]
    Ticker { ticker: TickerData },
    #[serde(rename = "trades")]
    Trades { trades: Vec<TradeData> },
    #[serde(rename = "l2Snapshot")]
    Book { book: BookData },
    /// Subscription acknowledgements and anything added later.
    #[serde(other)]
    Other,
}

fn to_trade(t: TradeData) -> Result<Trade> {
    Ok(Trade {
        // The feed has no trade ID. Times are only milliseconds, so the parties, price and
        // size are included to keep simultaneous fills apart.
        id: format!("{}-{}-{}-{}-{}", t.time, t.maker, t.taker, t.price, t.size),
        symbol: bulk_normalize_symbol(&t.symbol),
        price: t.price,
        quantity: t.size,
        side: if t.taker_is_buyer {
            OrderSide::Buy
        } else {
            OrderSide::Sell
        },
        timestamp: millis_to_datetime(t.time)?,
    })
}

/// Unreadable frames are logged and skipped, so one bad message cannot end the stream.
fn parse_frame(text: &str) -> Vec<StreamEvent> {
    match serde_json::from_str(text) {
        // WebSocket tickers have no bid/ask, so those fields stay zero.
        Ok(Frame::Ticker { ticker }) => vec![StreamEvent::Ticker(to_ticker(&ticker, None))],
        Ok(Frame::Book { book }) => vec![StreamEvent::Orderbook(to_orderbook(book))],
        Ok(Frame::Trades { trades }) => trades
            .into_iter()
            .filter_map(|t| {
                to_trade(t)
                    .map_err(|e| tracing::debug!("Bulk WS: skipping trade: {e:#}"))
                    .ok()
            })
            .map(StreamEvent::Trade)
            .collect(),
        Ok(Frame::Other) => vec![],
        Err(e) => {
            tracing::debug!("Bulk WS: skipping unreadable frame: {e}");
            vec![]
        }
    }
}

fn subscribe_message(symbols: &[String], data_types: &[StreamDataType]) -> Result<String> {
    let mut subscriptions = Vec::new();
    for data_type in data_types {
        for symbol in symbols {
            let symbol = bulk_parse_symbol(symbol);
            subscriptions.push(match data_type {
                StreamDataType::Ticker => serde_json::json!({"type": "ticker", "symbol": symbol}),
                StreamDataType::Trade => serde_json::json!({"type": "trades", "symbol": symbol}),
                // Full snapshots rather than `l2Delta`: deltas carry no sequence number, so a
                // missed update would silently corrupt the book.
                StreamDataType::Orderbook => {
                    serde_json::json!({"type": "l2Snapshot", "symbol": symbol, "nlevels": BOOK_LEVELS})
                }
                other => bail!(
                    "Bulk does not support streaming {other:?} (supported: ticker, trade, orderbook)"
                ),
            });
        }
    }
    if subscriptions.is_empty() {
        bail!("Bulk stream: no symbols or data types requested");
    }
    Ok(serde_json::json!({"method": "subscribe", "subscription": subscriptions}).to_string())
}

/// WebSocket client for Bulk market data.
///
/// Accepts global or Bulk symbols and always emits global ones. A stream ends when its
/// connection does; reconnecting is up to the consumer (e.g. `WsOrderbookManager`).
#[derive(Clone, Default)]
pub struct BulkWsClient;

impl BulkWsClient {
    pub fn new() -> Self {
        Self
    }

    async fn connect(
        &self,
        symbols: &[String],
        data_types: &[StreamDataType],
    ) -> Result<DataStream<StreamEvent>> {
        let subscribe = subscribe_message(symbols, data_types)?;
        let (mut socket, _) = connect_async(WS_URL).await?;
        socket.send(Message::Text(subscribe)).await?;
        tracing::debug!(?symbols, ?data_types, "Bulk WS: subscribed");

        Ok(Box::pin(async_stream::try_stream! {
            loop {
                match tokio::time::timeout(INACTIVITY_TIMEOUT, socket.next()).await? {
                    Some(Ok(Message::Text(text))) => {
                        for event in parse_frame(&text) {
                            yield event;
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => socket.send(Message::Pong(payload)).await?,
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Err(error)) => Err(error)?,
                    _ => {}
                }
            }
        }))
    }
}

/// Narrows a mixed stream to one event type, passing errors through.
fn select<T: Send + 'static>(
    stream: DataStream<StreamEvent>,
    pick: fn(StreamEvent) -> Option<T>,
) -> DataStream<T> {
    Box::pin(stream.filter_map(move |item| async move { item.map(pick).transpose() }))
}

#[async_trait]
impl IPerpsStream for BulkWsClient {
    fn get_name(&self) -> &str {
        "bulk"
    }

    async fn stream_tickers(&self, symbols: Vec<String>) -> Result<DataStream<Ticker>> {
        let stream = self.connect(&symbols, &[StreamDataType::Ticker]).await?;
        Ok(select(stream, |event| match event {
            StreamEvent::Ticker(ticker) => Some(ticker),
            _ => None,
        }))
    }

    async fn stream_trades(&self, symbols: Vec<String>) -> Result<DataStream<Trade>> {
        let stream = self.connect(&symbols, &[StreamDataType::Trade]).await?;
        Ok(select(stream, |event| match event {
            StreamEvent::Trade(trade) => Some(trade),
            _ => None,
        }))
    }

    async fn stream_orderbooks(&self, symbols: Vec<String>) -> Result<DataStream<Orderbook>> {
        let stream = self.connect(&symbols, &[StreamDataType::Orderbook]).await?;
        Ok(select(stream, |event| match event {
            StreamEvent::Orderbook(book) => Some(book),
            _ => None,
        }))
    }

    async fn stream_multi(&self, config: StreamConfig) -> Result<DataStream<StreamEvent>> {
        self.connect(&config.symbols, &config.data_types).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    // Frames captured live on 2026-12-24 (long ones shortened).

    #[test]
    fn test_subscription_ack_and_unknown_frames_are_ignored() {
        for text in [
            r#"{"type":"subscriptionResponse","topics":["ticker.BTC-USD","trades.BTC-USD"]}"#,
            r#"{"type":"somethingNew","data":{"x":1},"topic":"x"}"#,
            r#"{"type":"ticker","data":{"ticker":{"symbol":"BTC-USD"}},"topic":"ticker.BTC-USD"}"#,
            "not json",
        ] {
            assert!(parse_frame(text).is_empty(), "{text}");
        }
    }

    #[test]
    fn test_ticker_frame() {
        let text = r#"{"type":"ticker","data":{"ticker":{"symbol":"BTC-USD","priceChange":-237.611949458127,"priceChangePercent":-0.5040888319774117,"lastPrice":47136.92,"highPrice":47540.00499582,"lowPrice":46068.56426769,"volume":421.1726030199924,"quoteVolume":19852779.29474514,"markPrice":47121.70742958,"oraclePrice":47132.83777011,"openInterest":27.19001748000002,"fundingRate":0.0000125,"regime":2,"regimeDt":10,"regimeVol":19.792125096982765,"regimeMv":0.0,"fairBookPx":47132.83777011,"fairVol":6.511371299213303,"fairBias":0.0,"timestamp":1798075062000331257}},"topic":"ticker.BTC-USD"}"#;
        let [StreamEvent::Ticker(t)] = &parse_frame(text)[..] else {
            panic!("expected one ticker");
        };
        assert_eq!(t.symbol, "BTC");
        assert_eq!(t.last_price, dec!(47136.92));
    }

    #[test]
    fn test_trades_frame_yields_every_trade() {
        let text = r#"{"type":"trades","data":{"trades":[{"s":"BTC-USD","px":47113.48,"sz":0.00052154,"time":1798075084865,"side":true,"maker":"2WpE","taker":"H93e","maker_fee":0.0,"taker_fee":-0.007371,"reason_code":0},{"s":"BTC-USD","px":47113.48,"sz":0.1,"time":1798075084865,"side":false,"maker":"2WpE","taker":"H93e","maker_fee":0.0,"taker_fee":-0.007371,"reason_code":1,"reason":"liquidation"}]},"topic":"trades.BTC-USD"}"#;
        let [StreamEvent::Trade(a), StreamEvent::Trade(b)] = &parse_frame(text)[..] else {
            panic!("expected two trades");
        };
        assert_eq!(a.symbol, "BTC");
        assert_eq!(a.quantity, dec!(0.00052154));
        assert_eq!((&a.side, &b.side), (&OrderSide::Buy, &OrderSide::Sell));
        assert_eq!(a.timestamp.timestamp_millis(), 1798075084865);
        assert_ne!(a.id, b.id);
    }

    #[test]
    fn test_book_frame() {
        let text = r#"{"type":"l2Snapshot","data":{"book":{"updateType":"snapshot","symbol":"BTC-USD","levels":[[{"px":47121.13,"sz":1.46929334,"n":6}],[{"px":47121.14,"sz":0.1,"n":1}]],"timestamp":1798075062000331257}},"topic":"l2snapshot.BTC-USD.200"}"#;
        let [StreamEvent::Orderbook(book)] = &parse_frame(text)[..] else {
            panic!("expected one orderbook");
        };
        assert_eq!(book.symbol, "BTC");
        assert_eq!(book.bids[0].price, dec!(47121.13));
        assert_eq!(book.asks[0].price, dec!(47121.14));
    }

    #[test]
    fn test_subscribe_message() {
        let symbols = ["BTC".to_string(), "ETH-USD".to_string()];
        let text = subscribe_message(
            &symbols,
            &[StreamDataType::Trade, StreamDataType::Orderbook],
        );
        let v: serde_json::Value = serde_json::from_str(&text.unwrap()).unwrap();
        let subscriptions = v["subscription"].as_array().unwrap();
        assert_eq!(subscriptions.len(), 4);
        assert_eq!(subscriptions[0]["symbol"], "BTC-USD");
        assert_eq!(subscriptions[3]["symbol"], "ETH-USD");
        assert_eq!(subscriptions[3]["nlevels"], 200);

        assert!(subscribe_message(&symbols, &[StreamDataType::Kline]).is_err());
        assert!(subscribe_message(&[], &[StreamDataType::Trade]).is_err());
    }
}
