# Phase 1 - Core generic engine + adapter trait

> Implementation correction (2026-09-12): the active orderbook clients live in the liquidity
> report worker, so prewarm is wired there. The old standalone WS task is not the consumer.
> Adapters use owned typed streams for session state and control writes. Extended and Pacifica
> also referenced the old manager; their plumbing was migrated while preserving their gates
> and Extended's one-symbol connection capacity. See `progress.md` and
> `../../ws-current-subscription.md` for the implemented design and verification results.

## Goal

Build the generic, exchange-agnostic engine and its adapter trait in `perps-core`, with no exchange
wired to it yet.

## Files to create or modify

- New module in `crates/perps-core/src/` (replaces the role of `orderbook_cache.rs`; that file's
  existing debounce/driver logic is the starting point, generalized with sharding).
- `crates/perps-core/src/traits.rs`: add the new default-no-op `prewarm_streams` method to `IPerps`.
- `crates/perps-core/src/lib.rs`: export the new engine type, its config struct, and the adapter
  trait.
- No change to `crates/perps-core/src/stream_manager.rs` or `orderbook_manager.rs` yet - both are
  read, not modified, in this phase (their reconstruction logic is reused starting Phase 5).

## Key decisions made

- Engine owns: shard list (append-only bin-packing), the shared `HashMap<String, Orderbook>` cache,
  the debounce-then-connect logic for late-arriving symbols, uniform reconnect-with-stale-marking
  per shard, and the `with_delta` branch (route through `OrderbookManager` or write straight to
  cache) - all exactly as diagrammed in `01_overview.md`.
- Adapter trait owns exactly three responsibilities, no more: `connect_and_subscribe(symbols)`,
  `parse_message(raw)` returning `Full(Orderbook)` or `Delta(DepthUpdate)`, and an optional
  `add_symbols(conn, new_symbols)` for protocols that support incremental subscribe on an open
  socket.
- **Adapter owns a per-connection session, not a stateless parser.** Confirmed against live code:
  edgex sends an application-level JSON `ping`/`pong` the adapter must answer on the same socket
  (`crates/perps-exchanges/src/edgex/ws_client.rs:494-498`, plus transport-level ping/pong at
  `:646-652`), and lighter keeps per-connection reconstruction state
  (`market_states: HashMap<u64, MarketState>`, `crates/perps-exchanges/src/lighter/ws_client.rs:279`)
  and a 30s keepalive timer (`:293`) that must survive across multiple `parse_message` calls on the
  same connection. `parse_message` is therefore a method on an adapter-owned session object created
  fresh by `connect_and_subscribe`, not a free function - it may also emit an outbound control frame
  (e.g. a pong) for the shard driver to write back to the socket, and it owns any heartbeat timer
  itself rather than the engine polling for one. No new engine-level concept needed, just an explicit
  contract: session state and outbound control frames are the adapter's job, never the engine's.
- **Engine's shared cache keeps the exact `get_orderbook(symbol, depth, rest_snapshot_fallback)`
  contract `StreamManager` already implements** (`crates/perps-core/src/stream_manager.rs:183-296`):
  cache-hit-and-fresh returns immediately, cache-miss-or-stale calls the caller-supplied REST
  fallback closure, applies it as a snapshot, and replays any buffered deltas. This is reused
  unchanged, not reinvented - it is what fills an empty book on first read *and* what clears the
  reconnect state diagram's `Stale` state (on the *next* read after that shard reconnects), not any
  new proactive push-driven mechanism. kucoin already uses this exact pattern today
  (`crates/perps-exchanges/src/kucoin/client.rs:364`), so no new design is needed for it either.
- Constructor takes an `initial_symbols: Vec<String>` (possibly empty) - shards and connects
  immediately for a non-empty list; `subscribe()` keeps working exactly like today's
  `OrderbookPushCache.subscribe()` for anything arriving afterward.
- `prewarm_streams` added to `IPerps` as a default no-op - every existing REST-only exchange needs
  zero changes; only exchanges migrated in later phases override it.
- `max_symbols_per_connection` default of 20 lives as a named constant at the call site (each
  exchange's migration phase), not hardcoded inside the generic engine - the engine takes it as a
  config value.

## Dependencies on other phases

None - this is the foundation every later phase builds on.

## Definition of done

- New engine type compiles standalone in `perps-core` with no exchange depending on it yet.
- Unit tests (in the new module, mirroring `orderbook_cache.rs`'s existing test shape) cover: shard
  cap is respected (N+1th symbol opens a second shard), append-only assignment is stable across
  growth, eager pre-warm with a non-empty `initial_symbols` connects once with no debounce wait,
  late-arriving symbol after quiet period follows the debounce-then-shard-assign path, `with_delta`
  routes through a fake `OrderbookManager`-shaped stub correctly, reconnect marks only the affected
  shard's symbols stale, a fake adapter session that emits an outbound control frame gets that frame
  written back to its own socket (not another shard's), a fake adapter session's mutable state
  (e.g. a per-market counter) persists correctly across multiple `parse_message` calls on the same
  connection but resets on reconnect, `get_orderbook(symbol, depth, fallback)` calls the fallback
  exactly once on cache-miss/stale and not at all on a fresh cache-hit.
- `cargo check -p perps-core` and `cargo build --release` both clean.
- `docs/plan/ws-orderbook-manager-unification/progress.md` updated.
