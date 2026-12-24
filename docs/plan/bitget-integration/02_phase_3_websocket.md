# Phase 3 — WebSocket

## Goal

Implement `IPerpsStream` for Bitget (ticker/trade/orderbook) and wire orderbook streaming into `WsOrderbookManager`, per the user-confirmed WS-in-scope decision from Phase 0.

## Files to create

- `crates/perps-exchanges/src/bitget/ws_types.rs` — `WsEnvelope<T> { action: String, arg: WsArg, data: Vec<T>, ts: i64 }`, `WsArg { inst_type, topic, symbol }`, `WsTickerData` (all-`String` fields per live-confirmed push shape), `WsBookData { a: Vec<[String;2]>, b: Vec<[String;2]>, seq: serde_json::Value, pseq: serde_json::Value, max_depth: String, ts: String }` (use `serde_json::Value` or a string-or-number-tolerant deserializer for `seq`/`pseq` since the docs/sample disagree on type), `WsTradeData { i, p, v, S, T: String, is_rpi: String }`
- `crates/perps-exchanges/src/bitget/ws_client.rs` — `BitgetWsClient` implementing `IPerpsStream`:
  - `stream_tickers(symbols)` → subscribe `topic:"ticker"` per symbol, map `WsTickerData` → `Ticker` via a conversion shared with (or adapted from) the REST ticker conversion where field sets overlap
  - `stream_trades(symbols)` → subscribe `topic:"publicTrade"`, map `WsTradeData` → `Trade`
  - `stream_orderbooks(symbols)` → subscribe `topic:"books5"` (always-snapshot, per Phase 1 overview decision — no `seq`/`pseq` resync logic needed), map `WsBookData` → `Orderbook`
  - `stream_multi(config)` → dispatch per `config.data_types`, merge into `StreamEvent`, same delegation pattern as `GravityWsClient::stream_multi`
  - Connection: `wss://ws.bitget.com/v3/ws/public`, reconnect-on-close using `ConnectionConfig::default()` (20s ping / 5s reconnect delay / 10 max attempts), send plain-text `"ping"` on the ping interval, don't hard-fail on missing `"pong"` (Phase 0 finding — unconfirmed pong format)

## Files to modify

- `crates/perps-exchanges/src/bitget/mod.rs` — export `ws_client`/`ws_types`
- `crates/perps-exchanges/src/bitget/client.rs` — add `orderbook_manager: Option<Arc<WsOrderbookManager>>` field, gated construction in `BitgetClient::new()` identical to `GravityClient::new()` (`DATABASE_URL` + `ENABLE_ORDERBOOK_STREAMING=true`), wired as `WsOrderbookManager::new(Arc::new(FullOrderbookAdapter(Arc::new(BitgetWsClient::new()))))`; `get_orderbook()` checks `self.orderbook_manager` first, falls back to the Phase 1 REST path when `None` or when the manager has no data yet for the requested symbol

## Key decisions

- `books5` over `books`/`books50`: avoids implementing `seq`/`pseq` incremental-update resync entirely — every push is a full 5-level snapshot, which is sufficient for the project's 1/2.5/5/10/20 bps liquidity-depth calculations (needs confirmation during this phase against a real thin-liquidity symbol; fallback to `books` is a contained follow-up if 5 levels prove too shallow).
- No dedicated funding-rate stream — not applicable, `IPerpsStream` doesn't define `stream_funding_rate` (confirmed against the actual trait in `perps-core/src/streaming.rs`), so there is nothing to implement here regardless of Bitget's channel availability.
- Reconnect-on-close rather than strict pong-timeout detection, since Phase 0's live probe didn't observe a pong reply in its (short) test window — avoids false-positive disconnects from a heartbeat mechanism that may not work as assumed.

## Dependencies

Requires Phase 1 (symbol mapping, `BitgetClient` struct) and benefits from Phase 2 (REST ticker conversion helpers to share with WS ticker mapping) existing first, though it's technically independent of Phase 2's specific endpoints.

## Definition of done

- `cargo check -p perps-exchanges` clean
- Manual smoke test: a short-lived subscriber receives at least one `Ticker`, one `Trade`, and one `Orderbook` event per subscribed symbol within ~10s
- `ENABLE_ORDERBOOK_STREAMING=true DATABASE_URL=... cargo run -- liquidity --exchange bitget --symbols BTC` returns depth values sourced from the live WS book (verify by comparing timestamps/log lines against a REST-only run)
- No panics/unwraps on malformed or control frames (defensive deserialization per the retro's "model optional/control fields defensively" lesson)
