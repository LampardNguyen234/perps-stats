# Phase 4 - Migrate risex + qfex

> Implementation correction (2026-09-12): the active orderbook clients live in the liquidity
> report worker, so prewarm is wired there. The old standalone WS task is not the consumer.
> Adapters use owned typed streams for session state and control writes. Extended and Pacifica
> also referenced the old manager; their plumbing was migrated while preserving their gates
> and Extended's one-symbol connection capacity. See `progress.md` and
> `../../ws-current-subscription.md` for the implemented design and verification results.

## Goal

Move risex and qfex onto the generic engine, relocating each's proven reconstruction/parsing logic
out of its bespoke manager into an adapter trait implementation.

## Files to create or modify

- `crates/perps-exchanges/src/risex/client.rs`: replace `RisexOrderbookManager` construction with the
  generic engine, `with_delta = false` (risex already reconstructs locally - `MarketState` per
  market inside `run_background_task`, `crates/perps-exchanges/src/risex/ws_client.rs:234` area).
- `crates/perps-exchanges/src/risex/ws_client.rs`: `stream_orderbooks`/`stream_multi`'s current stub
  bodies (`crates/perps-exchanges/src/risex/ws_client.rs:779,785`, both `Err(...)` today) become the
  real adapter implementation, built from `RisexOrderbookManager`'s existing
  `run_background_task`/`handle_message`/`build_subscribe_msg` logic - relocated, not reinvented.
  `add_symbols` is **not implemented** (deferred plan-wide, see `00_requirements.md`) even though
  risex's existing code proves the protocol supports it - no call site needs it.
- `crates/perps-exchanges/src/qfex/client.rs`: replace the process-wide singleton
  `static ORDERBOOK_MANAGER: OnceLock<Arc<OrderbookManager>>` and its always-on bootstrap
  (`crates/perps-exchanges/src/qfex/client.rs:20-92`) with the generic engine, `with_delta = false`.
  The singleton exists today *only* because any of `start.rs`'s five independent `QfexClient`
  constructions (validation, WS task, klines/liquidity/ticker report loops - see
  `01_overview.md`'s Risks) could be first, and the old design had no other way to guarantee a single
  connection. The generic engine removes the need for that: engine construction is inert (opens no
  connection) until `prewarm_streams` or `subscribe()` is explicitly called, so `QfexClient::new()`
  stops spawning any bootstrap task - only the one client instance `start.rs`'s WS streaming task
  pins (per `02_phase_2_edgex_arcus.md`'s call-site fix) ever calls `prewarm_streams`, and only it
  ever opens a connection. Its `prewarm_streams` override uses the **validated symbol list passed
  in**, not "every known symbol" - matching every other exchange's shard math, and dropping qfex's
  old over-subscription (which was a workaround for not knowing which caller would be first, not a
  requirement of the QFEX protocol itself).
- `crates/perps-exchanges/src/qfex/ws_client.rs`: `stream_orderbooks`/`stream_multi` stubs
  (`unimplemented!()` at `crates/perps-exchanges/src/qfex/ws_client.rs:520,530`) become the real
  adapter, built from the existing `OrderbookManager::run_background_task` in that file.
  `add_symbols` is **not implemented** (deferred plan-wide) even though qfex's existing code already
  batches incremental subscribes on the open socket - no call site needs it.
- `RisexOrderbookManager` and qfex's own `ws_client::OrderbookManager` struct: deleted once their
  respective clients no longer reference them.

## Key decisions made

- `max_symbols_per_connection` starting value: 20 for both, same default.
- `add_symbols` deferred for both, same as every other exchange in this plan.
- qfex keeps "no runtime gate" (any client can be constructed), but drops "always-on,
  subscribe-to-everything-up-front": construction is now inert, and only the `start.rs`-pinned
  client instance prewarms, with the validated symbol list, same as every other exchange - see
  `01_overview.md`'s Risks for why the old singleton is no longer needed.

## Dependencies on other phases

Depends on Phase 1 (core engine). Independent of Phases 2/3's specific exchanges.

## Definition of done

- `cargo check -p perps-exchanges` and `cargo build --release` clean.
- Live smoke test for both: connection count matches shard math, zero reconnects during warm-up
  (risex/qfex should reproduce their pre-migration "zero thrash" property, now with a cap where
  previously there was none).
- qfex specifically: constructing a client WITHOUT calling `prewarm_streams`/`subscribe()` opens zero
  connections (verify via `perps.log` around `start`'s validation/klines/liquidity/ticker client
  constructions) - confirms the singleton removal didn't reintroduce redundant connections.
- `RisexOrderbookManager` and qfex's `ws_client::OrderbookManager` deleted; no remaining references.
- `docs/plan/ws-orderbook-manager-unification/progress.md` updated.
