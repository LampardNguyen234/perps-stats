# Phase 5 - Migrate binance + aster (connection topology only)

## Goal

Fix the 1-connection-per-symbol behavior and the dead reconnect path for binance and aster, without
touching their existing, presumably-already-correct diff-depth reconstruction logic.

## Files to create or modify

- `crates/perps-exchanges/src/binance/client.rs`, `crates/perps-exchanges/src/aster/client.rs`:
  replace `stream_manager.subscribe()` + `stream_manager.get_orderbook()` call pattern
  (`crates/perps-exchanges/src/binance/client.rs:784`, `crates/perps-exchanges/src/aster/client.rs:405`)
  with the generic engine, `with_delta = true` for both.
- `crates/perps-exchanges/src/binance/ws_client.rs`, `crates/perps-exchanges/src/aster/ws_client.rs`:
  adapter's `connect_and_subscribe(symbols)` calls the existing `stream_depth_updates(symbols)`
  (already multi-symbol-capable via `build_stream_url`/`is_combined_stream` -
  `crates/perps-exchanges/src/binance/ws_client.rs:579`,
  `crates/perps-exchanges/src/aster/ws_client.rs:653` - just never invoked with more than one symbol
  today); `parse_message` wraps the existing per-message parsing, returning `Delta(DepthUpdate)`.
  `add_symbols` is **not implemented** (deferred plan-wide per `00_requirements.md` - verified no
  call site ever adds a symbol post-construction; also, for binance/aster specifically, the symbol
  list is baked into the connect URL today, so building it would additionally need new wire code) -
  shards fall back to debounce-batch-reconnect, bounded to `max_symbols_per_connection`.
- The engine is constructed with **one shared `Arc<OrderbookManager>` per exchange instance**,
  reused byte-for-byte from `crates/perps-core/src/stream_manager.rs:91`'s existing
  `orderbook_config` selection logic (`OrderbookManagerConfig::for_binance_aster()`) - no change to
  reconstruction, gap-detection, or snapshot-replay behavior.
- This phase also fixes the dead reconnect `TODO` (`crates/perps-core/src/stream_manager.rs:445,461`)
  as a direct side effect of moving to the engine's uniform per-shard reconnect handling (retry after
  `reconnect_delay`, re-subscribe that shard's symbols, mark them stale until fresh data lands) -
  today a broken per-symbol task simply dies forever; after this phase it recovers automatically.

## Key decisions made

- Reconstruction logic is reused exactly as today - only the connection-topology (shard assignment
  instead of 1 task per symbol) changes. This was explicitly decided earlier in this conversation to
  avoid risking correctness on the two most-used exchanges.
- `max_symbols_per_connection` starting value: 20 for both (same default; binance/aster may need a
  lower value in practice since Binance's combined-stream URL length has a practical limit - flag
  during this phase's live testing, not decided in advance).
- `add_symbols` deferred, same as every other exchange in this plan (resolved, not open).

## Dependencies on other phases

Depends on Phase 1 (core engine). Should land after Phases 2 to 4 have already proven the engine
against lower-stakes exchanges, per this plan's explicit risk-ordering.

## Definition of done

- `cargo check -p perps-exchanges` and `cargo build --release` clean.
- Live smoke test: connection count drops from "1 per symbol" to `ceil(validated_symbol_count / 20)`
  per exchange; a shard error now actually reconnects (previously silent, permanent death) - verify
  by observing a natural reconnect in `perps.log` over an extended run, or by forcing one.
- Reconstruction correctness spot-check: compare a handful of `get_orderbook()` results against the
  pre-migration `StreamManager` path's output for the same symbols (bid/ask sort order, no crossed
  book, non-stale timestamps) to confirm the topology change didn't disturb reconstruction.
- `docs/plan/ws-orderbook-manager-unification/progress.md` updated.
- `StreamManager` is **not** deleted yet - kucoin still depends on it until Phase 6 completes.
