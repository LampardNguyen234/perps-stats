use super::api::Api;
use super::conversions::{to_trade, txflow_parse_symbol, BookState};
use super::types::{BookFrame, TradeData};
use anyhow::{anyhow, bail, Context, Result};
use async_trait::async_trait;
use futures::{SinkExt, StreamExt};
use perps_core::streaming::*;
use perps_core::types::*;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::{interval, Instant};
use tokio_tungstenite::{connect_async, tungstenite::Message};

const WS_URL: &str = "wss://rpc.txflow.com/ws";
/// The server closes connections that send nothing for about 16s, however much data it is
/// sending.
const PING_INTERVAL: Duration = Duration::from_secs(10);
/// Every ping is answered, so a longer silence means a dead connection.
const INACTIVITY_TIMEOUT: Duration = Duration::from_secs(30);
/// Beyond 100 subscriptions in a short window (per IP, over all connections) the server
/// rejects the rest.
const SUBSCRIBE_INTERVAL: Duration = Duration::from_millis(50);

#[derive(Deserialize)]
#[serde(tag = "channel", content = "data")]
enum Update {
    #[serde(rename = "l2BookDepth")]
    Book(BookFrame),
    #[serde(rename = "trades")]
    Trades(Vec<TradeData>),
}

/// Decodes one frame and applies it to `books`. Fails if the server rejected something or a
/// book update was missed: only a new connection recovers from either.
fn handle_frame(text: &str, books: &mut HashMap<String, BookState>) -> Result<Vec<StreamEvent>> {
    #[derive(Deserialize)]
    struct Header {
        #[serde(rename = "type")]
        kind: Option<String>,
        channel: Option<String>,
        message: Option<String>,
    }
    let header: Header = serde_json::from_str(text).context("unreadable TxFlow WS frame")?;
    if header.kind.as_deref() == Some("error") {
        bail!("TxFlow WS error: {}", header.message.unwrap_or_default());
    }
    if !matches!(header.channel.as_deref(), Some("l2BookDepth" | "trades")) {
        return Ok(vec![]); // `{"method":"PONG"}`
    }
    match serde_json::from_str(text).context("unexpected TxFlow WS update")? {
        Update::Book(frame) => {
            let book = books.entry(frame.coin.clone()).or_default().apply(frame)?;
            Ok(vec![StreamEvent::Orderbook(book)])
        }
        Update::Trades(trades) => trades
            .into_iter()
            .map(|t| Ok(StreamEvent::Trade(to_trade(t)?)))
            .collect(),
    }
}

fn channel(data_type: &StreamDataType) -> Result<&'static str> {
    Ok(match data_type {
        StreamDataType::Orderbook => "l2BookDepth",
        StreamDataType::Trade => "trades",
        other => bail!("TxFlow does not support streaming {other:?} (supported: trade, orderbook)"),
    })
}

fn subscribe_message(channel: &str, id: u32) -> String {
    // The server silently ignores the message unless `type` is also at the top level.
    serde_json::json!({
        "method": "subscribe",
        "type": channel,
        "subscription": {"type": channel, "coin": id.to_string()},
    })
    .to_string()
}

/// WebSocket client for TxFlow market data.
///
/// Accepts global or TxFlow symbols and always emits global ones. A stream ends when its
/// connection does; reconnecting is up to the consumer (e.g. `WsOrderbookManager`).
#[derive(Clone)]
pub struct TxflowWsClient {
    api: Arc<Api>,
}

impl TxflowWsClient {
    pub fn new() -> Self {
        Self::with_api(Arc::new(Api::new()))
    }

    pub(super) fn with_api(api: Arc<Api>) -> Self {
        Self { api }
    }

    async fn connect(
        &self,
        symbols: &[String],
        data_types: &[StreamDataType],
    ) -> Result<DataStream<StreamEvent>> {
        let channels = data_types.iter().map(channel).collect::<Result<Vec<_>>>()?;
        let markets = self.api.cached_instruments().await?;
        let mut subscriptions = Vec::new();
        for symbol in symbols {
            // Skipped rather than failed: one delisted market must not take down the others
            // on this connection.
            let Some(instrument) = markets.get(&txflow_parse_symbol(symbol)) else {
                tracing::warn!(symbol, "TxFlow WS: market is not trading, skipping");
                continue;
            };
            subscriptions.extend(
                channels
                    .iter()
                    .map(|c| subscribe_message(c, instrument.index)),
            );
        }
        if subscriptions.is_empty() {
            bail!("TxFlow stream: no tradable symbols or data types requested");
        }

        let (mut socket, _) = connect_async(WS_URL).await?;
        tracing::debug!(count = subscriptions.len(), "TxFlow WS: connected");

        /// `?` does not work inside `select!` here, so each branch only names what to do.
        enum Step {
            Subscribe,
            Ping,
            Receive(Option<Result<Message, tokio_tungstenite::tungstenite::Error>>),
        }
        Ok(Box::pin(async_stream::try_stream! {
            let mut books = HashMap::new();
            let mut subscriptions = subscriptions.into_iter().peekable();
            let mut subscribe = interval(SUBSCRIBE_INTERVAL);
            let mut ping = interval(PING_INTERVAL);
            let mut last_frame_at = Instant::now();
            loop {
                let step = tokio::select! {
                    _ = subscribe.tick(), if subscriptions.peek().is_some() => Step::Subscribe,
                    _ = ping.tick() => Step::Ping,
                    message = socket.next() => Step::Receive(message),
                };
                match step {
                    Step::Subscribe => {
                        if let Some(message) = subscriptions.next() {
                            socket.send(Message::Text(message)).await?;
                        }
                    }
                    Step::Ping => {
                        if last_frame_at.elapsed() > INACTIVITY_TIMEOUT {
                            Err(anyhow!("TxFlow WS: no data for {INACTIVITY_TIMEOUT:?}"))?;
                        }
                        socket.send(Message::Text(r#"{"method":"ping"}"#.into())).await?;
                    }
                    Step::Receive(None) => break,
                    Step::Receive(Some(message)) => {
                        last_frame_at = Instant::now();
                        match message? {
                            Message::Text(text) => {
                                for event in handle_frame(&text, &mut books)? {
                                    yield event;
                                }
                            }
                            Message::Ping(payload) => socket.send(Message::Pong(payload)).await?,
                            Message::Close(_) => break,
                            _ => {}
                        }
                    }
                }
            }
        }))
    }
}

impl Default for TxflowWsClient {
    fn default() -> Self {
        Self::new()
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
impl IPerpsStream for TxflowWsClient {
    fn get_name(&self) -> &str {
        "txflow"
    }

    /// The all-market channel carries no 24h volume, so tickers come from REST only.
    async fn stream_tickers(&self, _symbols: Vec<String>) -> Result<DataStream<Ticker>> {
        bail!("TxFlow does not support streaming tickers; use `TxflowClient::get_ticker`")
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
    const SNAPSHOT: &str = r#"{"channel":"l2BookDepth","data":{"coin":"CYBER-USDC","id":95,"time":1798090927283,"seq":582353,"prevSeq":null,"type":"snapshot","levels":[[{"px":"0.1620","sz":"1758.7","n":1},{"px":"0.1619","sz":"18645.4","n":2}],[{"px":"0.1623","sz":"12000","n":2}]]}}"#;
    const DELTA: &str = r#"{"channel":"l2BookDepth","data":{"coin":"CYBER-USDC","id":95,"time":1798090928863,"seq":582354,"prevSeq":582353,"type":"delta","levels":[[{"px":"0.1619","sz":"20560.7","n":2}],[{"px":"0.1623","sz":"12776.4","n":2}]]}}"#;

    #[test]
    fn test_book_frames() {
        let mut books = HashMap::new();
        handle_frame(SNAPSHOT, &mut books).unwrap();
        let [StreamEvent::Orderbook(book)] = &handle_frame(DELTA, &mut books).unwrap()[..] else {
            panic!("expected one orderbook");
        };
        assert_eq!(book.symbol, "CYBER");
        assert_eq!(book.bids[0].quantity, dec!(1758.7));
        assert_eq!(book.bids[1].quantity, dec!(20560.7));
        assert_eq!(book.asks[0].quantity, dec!(12776.4));
        // Replaying it is a sequence error.
        assert!(handle_frame(DELTA, &mut books).is_err());
    }

    #[test]
    fn test_trades_frame() {
        let text = r#"{"channel":"trades","data":[{"coin":"BTC-USDC","symbol":"BTC-USDC","instrumentId":1,"side":"A","px":"47403.6","sz":"0.0001","time":1798090931333,"hash":"0x5e","tid":200121100720,"users":["0x38","0x5e"],"takerFee":"0","makerFee":"0.00067550"}]}"#;
        let events = handle_frame(text, &mut HashMap::new()).unwrap();
        let [StreamEvent::Trade(t)] = &events[..] else {
            panic!("expected one trade");
        };
        assert_eq!((t.symbol.as_str(), t.id.as_str()), ("BTC", "200121100720"));
        assert_eq!((t.price, t.quantity), (dec!(47403.6), dec!(0.0001)));
        assert_eq!(t.side, OrderSide::Sell);
    }

    #[test]
    fn test_pong_is_ignored_and_rejection_is_an_error() {
        let mut books = HashMap::new();
        assert!(handle_frame(r#"{"method":"PONG"}"#, &mut books)
            .unwrap()
            .is_empty());
        let text = r#"{"type":"error","code":"RISK_RATE_LIMITED","message":"rate limit exceeded: path=/ws action=l2BookDepth dimension=ip used=100 limit=100 ruleId=28 retryAfterSec=1"}"#;
        let error = handle_frame(text, &mut books).unwrap_err();
        assert!(error.to_string().contains("limit=100"));
    }

    #[test]
    fn test_subscribe_message() {
        let v: serde_json::Value =
            serde_json::from_str(&subscribe_message("l2BookDepth", 1)).unwrap();
        assert_eq!(v["type"], "l2BookDepth");
        assert_eq!(v["subscription"]["type"], "l2BookDepth");
        assert_eq!(v["subscription"]["coin"], "1");
        assert!(channel(&StreamDataType::Ticker).is_err());
    }
}
