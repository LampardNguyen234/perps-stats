use super::conversions::{phoenix_parse_symbol, to_orderbook, to_trade};
use super::types::{BookData, Fill};
use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use futures::{SinkExt, StreamExt};
use perps_core::streaming::*;
use perps_core::types::*;
use serde::Deserialize;
use std::time::Duration;
use tokio_tungstenite::{connect_async, tungstenite::Message};

const WS_URL: &str = "wss://perp-api.phoenix.trade/v1/ws";
/// The heartbeat channel sends a frame about every 5s, so a longer silence means a dead
/// connection.
const INACTIVITY_TIMEOUT: Duration = Duration::from_secs(30);
/// Subscribed on every connection only to tell a dead connection from a quiet market: books
/// are sent on change, which can take a minute.
const HEARTBEAT_CHANNEL: &str = "allMids";

/// Decodes one frame. Heartbeats and subscription confirmations give no events.
fn handle_frame(text: &str) -> Result<Vec<StreamEvent>> {
    #[derive(Deserialize)]
    struct Header {
        channel: String,
        error: Option<String>,
        /// On an error, the subscription that caused it.
        subscription: Option<serde_json::Value>,
    }
    #[derive(Deserialize)]
    struct Fills {
        fills: Vec<Fill>,
    }
    let header: Header = serde_json::from_str(text).context("unreadable Phoenix WS frame")?;
    let unexpected = || format!("unexpected Phoenix WS {} frame", header.channel);
    Ok(match header.channel.as_str() {
        "l2Book" => {
            let book: BookData = serde_json::from_str(text).with_context(unexpected)?;
            vec![StreamEvent::Orderbook(to_orderbook(book)?)]
        }
        "fills" => {
            let frame: Fills = serde_json::from_str(text).with_context(unexpected)?;
            let trades = frame.fills.into_iter().map(to_trade);
            trades.map(StreamEvent::Trade).collect()
        }
        "error" => {
            let error = header.error.unwrap_or_default();
            // One rejected market must not take down the others on this connection.
            match header.subscription {
                Some(subscription) => {
                    tracing::warn!(%subscription, "Phoenix WS: subscription rejected: {error}")
                }
                None => bail!("Phoenix WS error: {error}"),
            }
            vec![]
        }
        _ => vec![],
    })
}

fn subscription(data_type: &StreamDataType, market: &str) -> Result<serde_json::Value> {
    Ok(match data_type {
        StreamDataType::Orderbook => serde_json::json!({"channel": "l2Book", "coin": market}),
        StreamDataType::Trade => serde_json::json!({"channel": "fills", "marketSymbol": market}),
        other => {
            bail!("Phoenix does not support streaming {other:?} (supported: trade, orderbook)")
        }
    })
}

async fn connect(
    symbols: &[String],
    data_types: &[StreamDataType],
) -> Result<DataStream<StreamEvent>> {
    let mut subscriptions = vec![serde_json::json!({"channel": HEARTBEAT_CHANNEL})];
    for symbol in symbols {
        let market = phoenix_parse_symbol(symbol);
        for data_type in data_types {
            subscriptions.push(subscription(data_type, &market)?);
        }
    }
    if subscriptions.len() == 1 {
        bail!("Phoenix stream: no symbols or data types requested");
    }

    let (mut socket, _) = connect_async(WS_URL).await?;
    // No pacing: the server accepted 248 subscriptions sent at once.
    for subscription in &subscriptions {
        let message = serde_json::json!({"type": "subscribe", "subscription": subscription});
        socket.feed(Message::Text(message.to_string())).await?;
    }
    socket.flush().await?;
    tracing::debug!(count = subscriptions.len(), "Phoenix WS: connected");

    Ok(Box::pin(async_stream::try_stream! {
        loop {
            let message = tokio::time::timeout(INACTIVITY_TIMEOUT, socket.next())
                .await
                .with_context(|| format!("Phoenix WS: no data for {INACTIVITY_TIMEOUT:?}"))?;
            match message.transpose()? {
                Some(Message::Text(text)) => {
                    for event in handle_frame(&text)? {
                        yield event;
                    }
                }
                Some(Message::Ping(payload)) => socket.send(Message::Pong(payload)).await?,
                Some(Message::Close(_)) | None => break,
                Some(_) => {}
            }
        }
    }))
}

/// WebSocket client for Phoenix market data.
///
/// Accepts global or Phoenix symbols and always emits global ones. Every book is complete, with
/// the levels that can trade now: outside market hours Phoenix leaves out prices beyond its
/// trading band. A stream ends when its connection does; reconnecting is up to the consumer
/// (e.g. `WsOrderbookManager`).
#[derive(Clone, Default)]
pub struct PhoenixWsClient;

impl PhoenixWsClient {
    pub fn new() -> Self {
        Self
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
impl IPerpsStream for PhoenixWsClient {
    fn get_name(&self) -> &str {
        "phoenix"
    }

    /// One REST request already returns the prices of every market.
    async fn stream_tickers(&self, _symbols: Vec<String>) -> Result<DataStream<Ticker>> {
        bail!("Phoenix does not support streaming tickers; use `PhoenixClient::get_ticker`")
    }

    async fn stream_trades(&self, symbols: Vec<String>) -> Result<DataStream<Trade>> {
        let stream = connect(&symbols, &[StreamDataType::Trade]).await?;
        Ok(select(stream, |event| match event {
            StreamEvent::Trade(trade) => Some(trade),
            _ => None,
        }))
    }

    async fn stream_orderbooks(&self, symbols: Vec<String>) -> Result<DataStream<Orderbook>> {
        let stream = connect(&symbols, &[StreamDataType::Orderbook]).await?;
        Ok(select(stream, |event| match event {
            StreamEvent::Orderbook(book) => Some(book),
            _ => None,
        }))
    }

    async fn stream_multi(&self, config: StreamConfig) -> Result<DataStream<StreamEvent>> {
        connect(&config.symbols, &config.data_types).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    // Frames captured live on 2026-12-24 (long ones shortened).

    #[test]
    fn test_book_frame() {
        let text = r#"{"channel":"l2Book","coin":"XRP","timestamp":1798094519,"slot":485302243,"slotIndex":216,"bids":[[0.787,518.31],[0.786,1554.93]],"asks":[[0.789,518.31]]}"#;
        let events = handle_frame(text).unwrap();
        let [StreamEvent::Orderbook(book)] = &events[..] else {
            panic!("expected one orderbook");
        };
        assert_eq!(book.symbol, "XRP");
        assert_eq!(book.bids[1].price, dec!(0.786));
        assert_eq!(book.asks[0].quantity, dec!(518.31));
        assert_eq!(book.timestamp.timestamp(), 1798094519);

        // One side can be empty; readers skip such books.
        let text = r#"{"channel":"l2Book","coin":"XRP","timestamp":1798094519,"slot":1,"bids":[],"asks":[[0.789,518.31]]}"#;
        assert_eq!(handle_frame(text).unwrap().len(), 1);
    }

    #[test]
    fn test_fills_frame() {
        let text = r#"{"channel":"fills","symbol":"SOL","fills":[{"marketSymbol":"SOL","baseQty":"-0.02","quoteQty":"1.1934","price":"59.67","timestamp":"2026-12-24T06:42:32Z","transactionSignature":"5iPX","instructionType":"PlaceMarketOrder"}]}"#;
        let events = handle_frame(text).unwrap();
        let [StreamEvent::Trade(t)] = &events[..] else {
            panic!("expected one trade");
        };
        assert_eq!((t.symbol.as_str(), &t.side), ("SOL", &OrderSide::Sell));
        assert_eq!((t.price, t.quantity), (dec!(59.67), dec!(0.02)));
    }

    #[test]
    fn test_control_frames() {
        for text in [
            r#"{"channel":"subscriptionStatus","status":"subscribed","subscription":{"channel":"l2Book","coin":"XRP"},"clientId":"69cef5ed"}"#,
            r#"{"channel":"allMids","mids":{"BTC":47652.5},"slot":1,"slotIndex":0}"#,
            // A rejected market leaves the others running.
            r#"{"channel":"error","error":"Invalid subscription request: unknown market symbol 'NOPE'","code":400,"subscription":{"channel":"l2Book","coin":"NOPE"}}"#,
        ] {
            assert!(handle_frame(text).unwrap().is_empty());
        }
        assert!(
            handle_frame(r#"{"channel":"error","code":400,"error":"unknown channel"}"#).is_err()
        );
        assert!(subscription(&StreamDataType::Ticker, "BTC").is_err());
    }
}
