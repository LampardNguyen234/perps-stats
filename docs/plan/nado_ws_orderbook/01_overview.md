# Phase 1 - Architecture & Planning: Nado WebSocket Orderbook Streaming

Exact request/response JSON, field mappings, and the numeric conversion live in
`wire_protocol.md` - this file stays at the architecture level and defers to it for wire detail.

## Scope

- Crate: `crates/perps-exchanges` only.
- New files: `crates/perps-exchanges/src/nado/ws_types.rs`, `crates/perps-exchanges/src/nado/ws_client.rs`.
- New crate dependency: `yawc`, confined to the Nado socket because Nado requires compressed
  WebSocket frames.
- Modified files:
  - `crates/perps-exchanges/src/nado/mod.rs` (relocate `GATEWAY_URL` to `pub(crate)` so both `client.rs` and `ws_client.rs` share one copy - Phase 1, structural only, no behavior change)
  - `crates/perps-exchanges/src/nado/client.rs` (add `stream_manager` field, gate `get_orderbook`, wire `prewarm_streams` - Phase 2)
- No `perps-core` changes - `OrderbookStreamer`, `WsOrderbookManager`, `DeltaOrderbookAdapter`, `DepthUpdate` are all already generic and unchanged by every prior exchange integration (Pacifica, Arcus, EdgeX, Extended, Bybit, Gravity, Aster, Kucoin, Hyperliquid, Paradex, QFEX, Lighter, Risex).
- No `perps-database`, `perps-aggregator`, or `src/` (CLI) changes.

## Trait scope

- Client-specific. This does not touch `IPerps` or `IPerpsStream` signatures - it adds an `OrderbookStreamer` impl private to the `nado` module, following the exact pattern `PacificaWsClient` already established.

## Closest existing analogue

`crates/perps-exchanges/src/pacifica/{client.rs, ws_client.rs, ws_types.rs}` is the direct template:
- `ws_types.rs`: plain serde structs for the subscribe request and push envelope.
- `ws_client.rs`: a standalone struct implementing `OrderbookStreamer`, connecting, subscribing per symbol in a loop, and yielding `DepthUpdate`s from an `async_stream::stream!` block that also owns the ping-tick timer.
- `client.rs`: an `Option<Arc<WsOrderbookManager>>` field built in `new()` when `DATABASE_URL` is set and `ENABLE_ORDERBOOK_STREAMING=true`; `prewarm_streams` forwards to `manager.prewarm(...)`; `get_orderbook` tries the manager first (with a REST closure as fallback/resync source) before falling back to pure REST.

The one structural deviation from that template: Nado's wire protocol subscribes by a numeric `product_id`, not a string symbol, so `NadoWsClient` needs an internal `ticker_id <-> product_id` resolution step that no prior WS client needed (they all only did pure string reformatting). This is additive complexity confined entirely to `ws_client.rs` - it does not change the `OrderbookStreamer` trait shape (`stream_depth_updates` still takes/returns `String` symbols; the numeric ID is purely an internal wire-format detail).

## Key architectural decisions

- **Symbol resolution inside the WS client, not shared with `NadoClient`.** Every existing WS client (`PacificaWsClient::new()`, etc.) is a dependency-free, no-argument struct - there is no existing channel to inject `NadoClient`'s state into it, and adding one would be a bigger, riskier change than giving `NadoWsClient` its own lazily-initialized `ticker_id <-> product_id` cache via one extra call to the same `/pairs` endpoint `NadoClient::get_markets()` already uses. Consistent with the retro guidance that streaming clients own their own symbol normalization rather than relying on a side channel.
- **Cache shape.** A single `OnceCell`-backed pair of `HashMap<String, u32>` (ticker_id -> product_id) and `HashMap<u32, String>` (product_id -> ticker_id), populated together from one `/pairs` fetch, lazily on the first `stream_depth_updates` call (mirrors `SymbolsCache`/`ContractCache`'s existing `get_or_init` pattern in `crates/perps-exchanges/src/cache.rs`, generalized to two directions instead of a `HashSet`). If a requested `ticker_id` has no matching `product_id`, log a `warn!` and skip that symbol rather than failing the whole batch - matches how `NadoClient::get_all_tickers`/`get_all_market_stats` already tolerate missing per-symbol data.
- **Delta semantics: `is_incremental_delta() -> false`.** Confirmed live: each `[price, qty]` pair in a `book_depth` push is the new absolute resting quantity at that price (`qty == "0"` removes the level), not a value to add/subtract. Same category as Pacifica.
- **Gap detection: real, not degenerate.** Unlike exchanges with no natural sequence field (where `previous_id` is always passed as `0` and gap detection is effectively disabled), Nado's `last_max_timestamp`/`min_timestamp`/`max_timestamp` chain gives a genuine continuity check. Map `first_update_id = min_timestamp`, `final_update_id = max_timestamp`, `previous_id = last_max_timestamp` directly onto `DepthUpdate`. `WsOrderbookManager`'s existing reconstruction logic (`orderbook_manager.rs:apply_update`) already detects a break in this chain and forces a fresh REST snapshot - no new engine logic needed.
- **Fixed-point conversion via `Decimal::from_i128_with_scale`, not division.** `price_x18`/`qty_x18` are decimal strings scaled by 1e18. Parsing the raw digits as `i128` and constructing a `Decimal` with `scale = 18` is exact; dividing a parsed `Decimal` by `10^18` risks an unnecessary rounding step for no benefit. This is a one-line correctness choice, not a new abstraction.
- **Every request needs a client-chosen `id`.** Nado's subscription protocol requires `id` on every message (subscribe/ping), unlike Pacifica which needs none. A plain `u64` counter local to the `async_stream::stream!` body (not shared/atomic - one connection, one task, no concurrent senders) is sufficient; no new shared state.
- **Ping cadence: reuse the existing 30s convention.** `ConnectionConfig::ping_interval` already defaults to 30s server-side-observed behavior for Pacifica; Nado's documented keepalive requirement is also ~30s, so `connection_config()` mirrors Pacifica's values unchanged (`ping_interval: 30s, pong_timeout: 10s, reconnect_delay: 2s, max_reconnect_attempts: 10`).
- **No new env var or CLI flag.** Reuses the established `DATABASE_URL` + `ENABLE_ORDERBOOK_STREAMING=true` gate that every other streaming-capable exchange already checks in its own `new()`.

## Risks

- **Wrong host/path if Nado ever migrates off `gateway.prod.nado.xyz/v1/subscribe`.** Mitigated by hardcoding the live-verified URL (same approach as every other exchange - no exchange client in this codebase reads its WS URL from config) and by the `WsOrderbookManager`'s built-in indefinite-retry/reconnect loop surfacing any future breakage as a visible, non-fatal `warn!` rather than a silent hang.
- **`product_id` drift between REST calls.** If Nado ever reassigns a `product_id` to a different `ticker_id` (unlikely for a live market, but the SDK gives no explicit stability guarantee), a stale cached mapping would silently subscribe to/mislabel the wrong market. Mitigated by fetching `/pairs` fresh once per `NadoWsClient` instance lifetime (i.e., once per process run, same lifetime as the existing `SymbolsCache` in `NadoClient` - not a new risk class, just extended to a second cache).
- **Silent precision loss if a future Nado asset uses a different `_x18` scale.** All captured fields across the SDK (`funding_rate_x18`, `open_x18`, `price_x18`, and the book_depth payload itself) consistently use 18-decimal fixed point with no per-asset override anywhere in the schema, so this is treated as a protocol-wide invariant, not a per-market lookup.
- **Nado requires real `permessage-deflate` support.** A live implementation test proved that
  `tokio-tungstenite` 0.24 neither negotiates nor decodes this extension: adding only the header
  reaches the first frame and then fails on RSV1. Nado therefore uses `yawc` with low-latency
  compression while all existing exchange transports remain unchanged.

## Test impact

- New unit tests in `nado/ws_client.rs` (or a small `#[cfg(test)]` module colocated with the conversion helper): x18-string -> `Decimal` conversion exactness, and gap-detection field mapping.
- No new integration test file is strictly required (no `crates/perps-exchanges/tests/nado_integration_tests.rs` exists today for REST either), but the manual CLI checklist (`start` with `ENABLE_ORDERBOOK_STREAMING=true` for a few cycles, checking logs for `"NadoClient: WebSocket orderbook streaming enabled"` and confirming no `shard disconnected` churn) is the primary verification path, matching how Pacifica's ping-format bug was actually caught in practice.

## Incremental steps

1. `ws_types.rs` + `ws_client.rs` - new, self-contained, compiles independently of `client.rs`.
2. `client.rs` wiring - `stream_manager` field, `prewarm_streams`, `get_orderbook` WS-first branch.
3. Tests - unit tests for the two new pure-conversion pieces (x18 decimal, id mapping), plus the manual CLI checklist.

Each step is reviewable independently and builds on the last; no step requires touching `perps-core` or any other exchange.
