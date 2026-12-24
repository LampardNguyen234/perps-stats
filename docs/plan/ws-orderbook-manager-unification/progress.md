# Progress Log - ws-orderbook-manager-unification

> Verified 2026-09-12 against the working tree (all changes uncommitted). Code for phases 1-7
> already existed when this log was checked - this pass verified it against each phase file's
> definition of done and brought this log in sync. See `../../ws-current-subscription.md` for the
> as-built design description.

## Phase 1 - Core generic engine + adapter trait
- Status: [x] Done
- Started: (not recorded before implementation)
- Completed: 2026-09-12 (verified)
- Notes: `crates/perps-core/src/ws_orderbook_manager.rs` implements `WsOrderbookManager`,
  `WsOrderbookConfig`, adapter trait, `FullOrderbookAdapter`/`DeltaOrderbookAdapter`. Adapter
  sessions are owned typed streams (not a stateless `parse_message` free function), matching the
  session-object fix from this plan's review pass. Engine construction is inert/lazy (no runtime
  needed, no connections until `prewarm`/`subscribe`). Shared `get_orderbook(symbol, depth,
  rest_fallback)` cache contract reused from the old `StreamManager`, unchanged.
- Blockers: none.

## Phase 2 - Migrate edgex + arcus, wire start.rs pre-warm
- Status: [x] Done
- Completed: 2026-09-12 (verified)
- Notes: **Implementation correction vs. plan**: prewarm is wired into the clients constructed
  inside the liquidity report worker (`start.rs`'s `spawn_liquidity_report_task`), not the
  standalone WS streaming task the plan file names - the liquidity worker turned out to be the
  actual `get_orderbook` caller. `OrderbookPushCache` deleted, zero remaining references
  (`grep -rl OrderbookPushCache` clean). edgex's app-level JSON pong relocated behind the adapter
  session, not dropped.
- Blockers: none.

## Phase 3 - Migrate lighter
- Status: [x] Done
- Completed: 2026-09-12 (verified)
- Notes: `LighterOrderbookManager` deleted, zero remaining references. Per-connection
  `market_states` and 30s keepalive relocated into the adapter session object as planned.
- Blockers: none.

## Phase 4 - Migrate risex + qfex
- Status: [x] Done
- Completed: 2026-09-12 (verified)
- Notes: qfex's `static ORDERBOOK_MANAGER: OnceLock<...>` singleton removed; construction is inert,
  only the pinned prewarm caller connects. `RisexOrderbookManager` and qfex's own
  `ws_client::OrderbookManager` deleted, zero remaining references.
- Blockers: none.

## Phase 5 - Migrate binance + aster
- Status: [x] Done
- Completed: 2026-09-12 (verified)
- Notes: Both use the generic engine with `with_delta = true`, one shared `Arc<OrderbookManager>`
  per exchange instance (`OrderbookManagerConfig::for_binance_aster()`), reconstruction logic
  untouched. Dead reconnect path replaced by the engine's uniform per-shard reconnect handling.
- Blockers: none.

## Phase 6 - kucoin new adapter
- Status: [x] Done
- Completed: 2026-09-12 (verified)
- Notes: `stream_depth_updates`'s single-symbol restriction removed; topic-to-symbol dispatch and
  per-symbol contract lookup added (previously one contract lookup per connection - the review-flagged
  bug). Deterministic test `kucoin::ws_client::tests::interleaved_topics_use_their_own_contract_and_book`
  (`crates/perps-exchanges/src/kucoin/ws_client.rs:812`) covers two contracts with different quantity
  multipliers interleaved on one connection, asserts no cross-symbol leakage - passes. This was the
  last exchange depending on `StreamManager`.
- Blockers: none.

## Phase 7 - Cleanup and full-fleet verification
- Status: [~] In progress (code cleanup done; live full-fleet smoke test not yet run)
- Completed: partial - see notes.
- Notes:
  - `crates/perps-core/src/stream_manager.rs` deleted. `grep -rl
    "StreamManager\|RisexOrderbookManager\|LighterOrderbookManager"` across `crates/` and `src/`
    returns nothing - definition-of-done grep passes.
  - `cargo check --workspace` and `cargo build` (dev profile): clean, 3 pre-existing warnings
    (unused lighter dead code), no errors.
  - `cargo test -p perps-core --lib`: 61 passed, 5 failed. All 11 new `ws_orderbook_manager` tests
    pass. The 5 failures (`orderbook_manager::test_to_orderbook_with_depth`,
    `rate_limiter::test_preset_rate_limiters`, `types::test_max_ask_bps`, `test_max_bid_bps`,
    `test_multi_resolution_max_bps`) are **pre-existing** - confirmed via `git diff` showing zero
    changes to any of their source files this session. `test_to_orderbook_with_depth` is a real bug
    (`to_orderbook(&self, _depth: usize)` never applies the depth parameter) but predates this plan
    and is out of scope (Phase 5's own decision: binance/aster's `OrderbookManager` reconstruction
    logic is reused "unchanged").
  - `cargo test -p perps-exchanges --lib`: 205 passed, 8 failed. All 8 (`nado::*`, `tradexyz::*`,
    `aster::test_try_parse_ticker_valid_data`) are **pre-existing** - confirmed via `git diff`
    showing zero changes to `nado`/`tradexyz` source at all, and the failing aster assertion/test
    body untouched by this session's mechanical `StreamManager` -> `WsOrderbookManager` rename in
    that file.
  - `cargo test --workspace`: two test binaries fail to compile - `tests/batch_task_integration.rs`
    (untracked scratch file predating this session; `MockExchange` never implemented
    `normalize_symbol`, missing `use std::collections::HashMap`) and
    `crates/perps-aggregator/tests/liquidity_all.rs` / `src/commands/{liquidity,run}.rs` test cfg
    blocks (missing `max_ask_bps`/`max_bid_bps` fields, from an unrelated earlier commit). Zero
    session diff on any of these files - not caused by this plan, but they block a clean
    `cargo test --workspace` run.
  - **Not done**: the full-fleet live smoke test against real exchange connections (`start
    --exchanges binance,aster,kucoin,risex,lighter,qfex,arcus,edgex --symbols-file symbols.txt`)
    called for in this phase's definition of done has not been run in this verification pass -
    static/unit-test verification only.
  - `docs/ws-current-subscription.md` already updated to describe the unified end-state.
- Blockers: none blocking further progress, but the live full-fleet smoke test and the pre-existing
  broken tests above should be resolved/run before calling this plan fully closed.
