use super::conversions::{ondo_parse_symbol, to_orderbook, to_trade};
use super::types::{BookData, TradeData};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use futures::{SinkExt, StreamExt};
use perps_core::streaming::*;
use perps_core::types::*;
use serde::Deserialize;
use std::time::{Duration, Instant};
use yawc::{Frame, OpCode, Options, WebSocket};

const WS_URL: &str = "wss://api.ondoperps.xyz/ws";
/// The server closes connections that send nothing for 60s, however much data it is sending.
const PING_INTERVAL: Duration = Duration::from_secs(20);
/// Every ping is answered, so a longer silence means a dead connection.
const INACTIVITY_TIMEOUT: Duration = Duration::from_secs(60);

/// Data frames, told apart by their `channel`. Payloads match the REST ones.
#[derive(Deserialize)]
#[serde(tag = "channel", content = "data")]
enum Update {
    /// Every update is a complete 100-level snapshot, so a missed one cannot corrupt the book.
    #[serde(rename = "depthBooksPerps")]
    Books(Vec<BookData>),
    #[serde(rename = "tradesPerps")]
    Trades(Vec<TradeData>),
}

/// Decodes one frame. Only a server-reported error fails, because it means the subscription
/// was rejected. Unreadable frames are logged and skipped.
fn parse_frame(text: &str) -> Result<Vec<StreamEvent>> {
    #[derive(Deserialize)]
    struct Header<'a> {
        #[serde(rename = "type")]
        kind: &'a str,
        msg: Option<String>,
    }
    let kind = match serde_json::from_str::<Header>(text) {
        Ok(Header { kind: "error", msg }) => {
            bail!("Ondo WS error: {}", msg.unwrap_or_default())
        }
        Ok(header) => header.kind,
        Err(e) => {
            tracing::debug!("Ondo WS: skipping unreadable frame: {e}");
            return Ok(vec![]);
        }
    };
    if kind != "update" {
        return Ok(vec![]); // `subscribed`, `pong`
    }
    Ok(match serde_json::from_str(text) {
        Ok(Update::Books(books)) => books
            .into_iter()
            .map(|b| StreamEvent::Orderbook(to_orderbook(b)))
            .collect(),
        Ok(Update::Trades(trades)) => trades
            .into_iter()
            .map(|t| StreamEvent::Trade(to_trade(t)))
            .collect(),
        Err(e) => {
            tracing::debug!("Ondo WS: skipping unreadable update: {e}");
            vec![]
        }
    })
}

/// One message per channel. The server rejects a whole message if any market in it is unknown.
fn subscribe_messages(symbols: &[String], data_types: &[StreamDataType]) -> Result<Vec<String>> {
    // Without a market list the server would subscribe to every market.
    if symbols.is_empty() || data_types.is_empty() {
        bail!("Ondo stream: no symbols or data types requested");
    }
    let markets: Vec<_> = symbols.iter().map(|s| ondo_parse_symbol(s)).collect();
    data_types
        .iter()
        .map(|data_type| {
            let channel = match data_type {
                StreamDataType::Orderbook => "depthBooksPerps",
                StreamDataType::Trade => "tradesPerps",
                other => {
                    bail!("Ondo does not support streaming {other:?} (supported: trade, orderbook)")
                }
            };
            Ok(
                serde_json::json!({"op": "subscribe", "channel": channel, "markets": markets})
                    .to_string(),
            )
        })
        .collect()
}

/// WebSocket client for Ondo Perps market data.
///
/// Accepts global or Ondo symbols and always emits global ones. A stream ends when its
/// connection does; reconnecting is up to the consumer (e.g. `WsOrderbookManager`).
#[derive(Clone, Default)]
pub struct OndoWsClient;

impl OndoWsClient {
    pub fn new() -> Self {
        Self
    }

    async fn connect(
        &self,
        symbols: &[String],
        data_types: &[StreamDataType],
    ) -> Result<DataStream<StreamEvent>> {
        let messages = subscribe_messages(symbols, data_types)?;
        // `yawc` rather than `tokio_tungstenite`: Ondo accepts only TLS 1.3, which the native
        // TLS used by the latter lacks on macOS. `yawc` uses rustls and answers pings itself.
        let mut socket = WebSocket::connect(WS_URL.parse()?)
            .with_options(Options::default().with_no_delay())
            .await?;
        for message in messages {
            socket.send(Frame::text(message)).await?;
        }
        tracing::debug!(?symbols, ?data_types, "Ondo WS: subscribed");

        Ok(Box::pin(async_stream::try_stream! {
            let mut ping = tokio::time::interval(PING_INTERVAL);
            let mut last_frame_at = Instant::now();
            loop {
                // `None` means it is time to ping. `?` does not work inside `select!` here.
                let frame = tokio::select! {
                    frame = socket.next() => Some(frame),
                    _ = ping.tick() => None,
                };
                let Some(frame) = frame else {
                    if last_frame_at.elapsed() > INACTIVITY_TIMEOUT {
                        Err(anyhow!("Ondo WS: no data for {INACTIVITY_TIMEOUT:?}"))?;
                    }
                    socket.send(Frame::text(r#"{"op":"ping"}"#)).await?;
                    continue;
                };
                last_frame_at = Instant::now();
                match frame {
                    Some(frame) if frame.opcode() == OpCode::Text => {
                        for event in parse_frame(std::str::from_utf8(frame.payload())?)? {
                            yield event;
                        }
                    }
                    Some(frame) if frame.opcode() == OpCode::Close => break,
                    None => break,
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
impl IPerpsStream for OndoWsClient {
    fn get_name(&self) -> &str {
        "ondo"
    }

    /// No Ondo channel carries the last price or 24h volume, so tickers come from REST only.
    async fn stream_tickers(&self, _symbols: Vec<String>) -> Result<DataStream<Ticker>> {
        bail!("Ondo does not support streaming tickers; use `OndoClient::get_ticker`")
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
    fn test_control_and_unknown_frames_are_ignored() {
        for text in [
            r#"{"type":"subscribed","channel":"tradesPerps","timestamp":"2026-12-24T03:31:36.847663045Z","data":{"op":"subscribe","channel":"tradesPerps","markets":["ADBE-USD.P"]}}"#,
            r#"{"type":"pong","timestamp":"2026-12-24T03:32:26.543981813Z"}"#,
            r#"{"type":"update","channel":"somethingNew","data":[]}"#,
            "not json",
        ] {
            assert!(parse_frame(text).unwrap().is_empty(), "{text}");
        }
    }

    #[test]
    fn test_rejected_subscription_is_an_error() {
        let text = r#"{"type":"error","msg":"provided market is invalid","timestamp":"2026-12-24T03:31:36.840645178Z"}"#;
        let error = parse_frame(text).unwrap_err();
        assert!(error.to_string().contains("provided market is invalid"));
    }

    #[test]
    fn test_trades_frame() {
        let text = r#"{"type":"update","channel":"tradesPerps","sequence":7642,"timestamp":"2026-12-24T03:24:20.670867681Z","data":[{"market":"BTC-USD.P","price":"47025","size":"0.0017","cost":"79.9425","aggressor_side":"sell","time":"2026-12-24T03:24:20.670867681Z","id":"dceacf1799824fd0135f5c89fcab122e"}]}"#;
        let [StreamEvent::Trade(t)] = &parse_frame(text).unwrap()[..] else {
            panic!("expected one trade");
        };
        assert_eq!(t.symbol, "BTC");
        assert_eq!((t.price, t.quantity), (dec!(47025), dec!(0.0017)));
        assert_eq!(t.side, OrderSide::Sell);
        assert_eq!(t.id, "dceacf1799824fd0135f5c89fcab122e");
    }

    #[test]
    fn test_book_frame() {
        let text = r#"{"type":"update","channel":"depthBooksPerps","sequence":216971,"timestamp":"2026-12-24T03:24:19.880802609Z","data":[{"market":"BTC-USD.P","time":"2026-12-24T03:24:19.818863799Z","asks":[["47029","1.2841"],["47033","0.0106"]],"bids":[["47026","0.0495"]]}]}"#;
        let [StreamEvent::Orderbook(book)] = &parse_frame(text).unwrap()[..] else {
            panic!("expected one orderbook");
        };
        assert_eq!(book.symbol, "BTC");
        assert_eq!(book.bids[0].price, dec!(47026));
        assert_eq!(book.asks[0].quantity, dec!(1.2841));
    }

    #[test]
    fn test_subscribe_messages() {
        let symbols = ["BTC".to_string(), "ETH-USD.P".to_string()];
        let types = [StreamDataType::Trade, StreamDataType::Orderbook];
        let messages = subscribe_messages(&symbols, &types).unwrap();
        let v: serde_json::Value = serde_json::from_str(&messages[1]).unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(v["channel"], "depthBooksPerps");
        assert_eq!(v["markets"], serde_json::json!(["BTC-USD.P", "ETH-USD.P"]));

        assert!(subscribe_messages(&symbols, &[StreamDataType::Ticker]).is_err());
        assert!(subscribe_messages(&[], &types).is_err());
    }
}
