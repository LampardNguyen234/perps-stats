# Phase 2 - WebSocket Streaming

## Goal

Implement `IPerpsStream` for StandX (ticker, trade, and full-snapshot orderbook channels) and wire orderbook streaming into `WsOrderbookManager` via `FullOrderbookAdapter`, following the Gravity precedent.

## Files to create

- `crates/perps-exchanges/src/standx/ws_types.rs`
- `crates/perps-exchanges/src/standx/ws_client.rs`

## Files to modify

- `crates/perps-exchanges/src/standx/mod.rs` - declare `ws_types`/`ws_client` and re-export `StandxWsClient`.
- `crates/perps-exchanges/src/standx/client.rs` - add the `orderbook_manager: Option<Arc<WsOrderbookManager>>` field and environment gate, implement `prewarm_streams`, and route `get_orderbook` through the manager with REST fallback.

## WS reference (verbatim sample data)

Base URL: `wss://perps.standx.com/ws-stream/v1`. Public channels need no auth. Server sends a Ping frame every 10s (client must Pong); idle 5 minutes with no pong → disconnect (code 408); max connection lifetime 24h (client must reconnect proactively before then, or simply rely on the existing reconnect-on-close loop in `WsOrderbookManager`'s shard/session model).

### Subscribe (one message per channel/symbol pair)

```json
{"subscribe": {"channel": "price", "symbol": "BTC-USD"}}
{"subscribe": {"channel": "depth_book", "symbol": "BTC-USD"}}
{"subscribe": {"channel": "public_trade", "symbol": "BTC-USD"}}
```

Send one documented subscribe frame per `(channel, symbol)` pair, back-to-back on the same socket. Capture the acknowledgements and first data frame in the live test; only adopt a batched wire form if StandX documents or verifies one. `WsOrderbookManager` already bounds orderbook shards to `DEFAULT_MAX_SYMBOLS_PER_CONNECTION` (20).

### `price` channel frame (ticker)

```json
{
  "seq": 13,
  "channel": "price",
  "symbol": "BTC-USD",
  "data": {
    "base": "BTC",
    "index_price": "121890.651250",
    "last_price": "121897.95",
    "mark_price": "121897.56",
    "mid_price": "121898.00",
    "quote": "DUSD",
    "spread": ["121897.95", "121898.05"],
    "symbol": "BTC-USD",
    "time": "2025-08-11T07:23:50.923602474Z"
  }
}
```

- This frame alone cannot populate a full `Ticker` (no volume/OI/high-low) - `stream_tickers` yields a **partial** `Ticker` with those fields zeroed. Document that `Ticker::has_incomplete_24h_stats()` is true and, under the current core implementation, `Ticker::is_empty()` is also true because volume and turnover are both zero. The direct `stream` command still consumes the event, but callers that filter with `is_empty()` will discard it.

### `depth_book` channel frame (orderbook, **full snapshot**)

```json
{
  "seq": 3,
  "channel": "depth_book",
  "symbol": "BTC-USD",
  "data": {
    "asks": [["121896.02", "0.839"], ["121896.32", "1.051"]],
    "bids": [["121884.22", "0.001"], ["121884.52", "0.001"]],
    "symbol": "BTC-USD"
  }
}
```

- Full snapshot every message (confirmed by the docs prose, not just this sample) - every frame stands alone and replaces the book entirely, so `parse_depth_book` maps 1:1 to an `Orderbook`, sorted (never trust wire order, same as the REST path), yielded as `OrderbookUpdate::Full` via `FullOrderbookAdapter` - **no** Rule 1-4 continuity/sequence-checking logic applies here (that machinery is delta-chain-only; see `crates/perps-core/src/orderbook_manager.rs`'s `apply_delta`/`apply_snapshot`, which `FullOrderbookAdapter`-backed exchanges never invoke).
- `[OPEN]` capture one live frame to confirm whether `seq` is monotonic per-symbol or global-per-connection - not required for correctness (full snapshots don't need sequencing to reconstruct state) but worth noting if it's useful for staleness/gap detection later. Do not build any Rule-3/4-style validation around it without a concrete need.
- The frame has no exchange timestamp. Assign `Utc::now()` when the complete frame is decoded, and document that it is local receipt time.

### `public_trade` channel frame (trades)

`[OPEN]` no sample frame was returned by the docs fetch for this channel specifically - capture one live frame before finalizing `ws_types.rs`'s trade-frame struct. Expect a shape parallel to `query_recent_trades`'s REST response (`price`, `qty`, `is_buyer_taker`, `time`) wrapped in the same `{seq, channel, symbol, data}` envelope as `price`/`depth_book`, but do not commit that shape until captured.

## Key decisions

- One `StandxWsClient` struct and one internal `connect_and_subscribe(symbols, data_types)` path. Each public stream call owns exactly one socket and sequential read loop, matching `WsOrderbookManager`'s one-shard/one-connection model.
- Dispatch by the top-level `channel` field before deserializing channel data. Skip valid control/ack frames and unknown future channels with trace/debug logging. A recognized channel whose payload fails to deserialize or convert is an error yielded by the stream so schema drift is observable and the manager can reconnect; do not silently skip malformed known data.
- `stream_multi` calls the shared connection path once, subscribes all requested supported channel/symbol pairs on that socket, and tags decoded items into `StreamEvent`. It must not compose `stream_tickers`/`stream_trades`/`stream_orderbooks`, because that would open three connections.
- Reject configs containing `StreamDataType::FundingRate` or `StreamDataType::Kline` with a clear error before connecting. Reject an empty symbol set or a config with no supported data types rather than returning a permanently idle stream.
- Reuse `standx_parse_symbol`/`standx_normalize_symbol` from `conversions.rs` (Phase 1) - no duplicate symbol logic in the WS client, per the retro warning.
- `WsOrderbookConfig` in `client.rs`: `{ staleness_threshold: Duration::from_secs(30), wait_timeout: Duration::from_secs(30), reconnect_delay: Duration::from_secs(2), ..Default::default() }` - identical to Gravity's, no `with_delta`/`tolerate_snapshot_seam` needed (full-snapshot exchange).
- No entry needed in `ws_orderbook_manager.rs`'s exchange-name match (falls through to `OrderbookManagerConfig::default()`, same as Gravity).
- `IPerps::prewarm_streams` canonicalizes every supplied symbol with `normalize_symbol` and calls `manager.prewarm(...)` when streaming is enabled. This installs the complete symbol set before polling begins and prevents repeated shard rebuilds.
- `get_orderbook` uses the canonical normalized symbol as the manager key. Its REST fallback returns `(Orderbook, 0)` because the manager callback signature requires a sequence even though full-snapshot mode ignores it.

## Dependencies

Phase 1 (`conversions.rs` symbol functions, `types.rs` scaffolding conventions).

## Definition of done

- `cargo check -p perps-exchanges` clean.
- `StandxWsClient` implements all four `IPerpsStream` methods for the three public data types; `stream_multi` explicitly errors when asked for unsupported funding or kline channels.
- Unit tests parse each of the three captured live frame shapes into the correct domain type, plus subscribe-ack/unknown-channel-ignored, malformed-known-channel-error, unsupported-data-type, and one-socket subscription-list tests.
- `client.rs`'s `get_orderbook` uses `orderbook_manager` when present, falls back to REST `query_depth_book` otherwise - identical gating to every other WS-enabled client.
- `prewarm_streams` is covered by a manager-facing test or the live manager smoke test.
