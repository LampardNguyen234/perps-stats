# Phase 3 - Migrate lighter

## Goal

Move lighter onto the generic engine; its `IPerpsStream::stream_orderbooks` is already a correct,
multi-symbol, single-connection, self-reconstructing implementation - this phase relocates that
logic behind the adapter trait rather than rewriting it.

## Files to create or modify

- `crates/perps-exchanges/src/lighter/client.rs`: replace `LighterOrderbookManager` construction
  with the generic engine, `with_delta = false` (lighter already reconstructs each market's book
  locally inside its stream and emits ready `Orderbook`s - confirmed in
  `crates/perps-exchanges/src/lighter/ws_client.rs:722`'s existing `stream_orderbooks` body).
- `crates/perps-exchanges/src/lighter/ws_client.rs`: the adapter's `connect_and_subscribe` and
  `parse_message` are extracted from the existing `stream_orderbooks` trait method body and the
  existing `LighterOrderbookManager::run_background_task` - logic is moved, not rewritten. Per
  `02_phase_1_core_engine.md`'s adapter-session contract, the per-connection
  `market_states: HashMap<u64, MarketState>` (`crates/perps-exchanges/src/lighter/ws_client.rs:279`)
  and the 30s keepalive timer (`:293`) move into the adapter's session object as-is - they already
  live for the lifetime of one connection today, this phase just relocates them behind the trait
  rather than redesigning them.
  `add_symbols` is **not implemented** (deferred plan-wide, see `00_requirements.md` - no call site
  ever adds a symbol post-construction); the debounce-batch-reconnect fallback covers shard growth
  in the untested-in-practice case.
- `LighterOrderbookManager` struct: deleted once `LighterClient` no longer references it.

## Key decisions made

- `max_symbols_per_connection` starting value: 20 (same default, correct later if a real limit
  surfaces).
- `add_symbols` deferred, same as every other exchange in this plan.

## Dependencies on other phases

Depends on Phase 1 (core engine). Independent of Phase 2's outcome beyond reusing the same engine
type and the same `start.rs` pre-warm call site (already landed, no further `start.rs` changes
needed here beyond confirming lighter's `prewarm_streams` override is wired).

## Definition of done

- `cargo check -p perps-exchanges` and `cargo build --release` clean.
- Live `start --exchanges lighter --symbols-file symbols.txt` smoke test: one connection at startup
  (or `ceil(symbol_count / 20)` if lighter's validated symbol count exceeds 20), zero reconnects
  during warm-up (full symbol list arrives via prewarm, not lazy discovery).
- `LighterOrderbookManager` deleted; no remaining references.
- `docs/plan/ws-orderbook-manager-unification/progress.md` updated.
