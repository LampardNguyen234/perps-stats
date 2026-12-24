# Test Report - ws-orderbook-manager-unification

Verification pass run 2026-09-12 against the uncommitted working tree (`dex/edgex` branch). Static
build + unit-test verification only - no live exchange connections exercised in this pass (see
"Known gaps" below).

## Build

- `cargo check --workspace`: clean. 3 pre-existing warnings (unused dead code in
  `crates/perps-exchanges/src/lighter/{conversions,models}.rs`), no errors.
- `cargo build` (dev profile, workspace): clean.

## Per-phase result

| Phase | Definition-of-done item | Result |
|---|---|---|
| 1 - core engine | Engine construction inert/lazy, no runtime needed when empty | Pass - `ws_orderbook_manager::tests::empty_construction_needs_no_runtime` |
| 1 | Adapter session isolates control writes, resets state on reconnect | Pass - `session_control_writes_are_isolated_and_state_resets_on_reconnect`, `reconnect_invalidates_only_failed_shard_and_resets_session` |
| 1 | `get_orderbook(symbol, depth, fallback)` calls fallback once on miss/stale, not on fresh hit | Pass - `delta_startup_replays_buffer_and_fresh_hit_skips_rest`, `concurrent_reads_share_snapshot_refill_and_depth_zero_keeps_levels` |
| 2 - edgex/arcus | `OrderbookPushCache` deleted, zero references | Pass - `grep -rl OrderbookPushCache` returns nothing |
| 2 | `cargo check -p perps-exchanges` clean | Pass |
| 3 - lighter | `LighterOrderbookManager` deleted, zero references | Pass |
| 4 - risex/qfex | `RisexOrderbookManager`, qfex `ws_client::OrderbookManager` deleted | Pass |
| 4 | qfex singleton removed, construction inert | Pass (code inspection: no `OnceLock` remains in `qfex/client.rs`) |
| 5 - binance/aster | Reconstruction logic reused unchanged, one shared `OrderbookManager` per exchange | Pass (code inspection matches plan) |
| 6 - kucoin | Multi-symbol per connection, per-symbol contract/multiplier dispatch | Pass - `kucoin::ws_client::tests::interleaved_topics_use_their_own_contract_and_book`, two contracts with different multipliers, asserts no cross-symbol leakage |
| 7 - cleanup | `grep -rl "StreamManager\|RisexOrderbookManager\|LighterOrderbookManager"` empty | Pass |
| 7 | Full-fleet live smoke test (all 8 exchanges, connection counts, reconnect isolation) | **Not run this pass** |

## Unit test results

`cargo test -p perps-core --lib`: 61 passed, 5 failed.
`cargo test -p perps-exchanges --lib`: 205 passed, 8 failed.

All 13 failures are pre-existing and unrelated to this plan - verified via `git diff --stat` showing
zero changes this session to any of their source files:

- `perps-core::orderbook_manager::test_to_orderbook_with_depth` - real bug, `to_orderbook(&self,
  _depth: usize)` never applies the depth parameter (already broken in `HEAD`, before this plan's
  changes). Out of scope per Phase 5's explicit decision to leave binance/aster's
  `OrderbookManager` reconstruction untouched, but worth a separate follow-up fix.
- `perps-core::rate_limiter::test_preset_rate_limiters`, `perps-core::types::test_max_ask_bps`,
  `test_max_bid_bps`, `test_multi_resolution_max_bps` - pre-existing, files untouched this session.
- `perps-exchanges::nado::client::tests::*` (5 tests), `tradexyz::client::tests::*` (2 tests) -
  pre-existing, `nado`/`tradexyz` have zero diff this session; neither exchange is in this plan's
  scope.
- `perps-exchanges::aster::client::tests::test_try_parse_ticker_valid_data` - pre-existing; this
  session's `aster/client.rs` diff is a mechanical `StreamManager` -> `WsOrderbookManager` rename
  plus a `prewarm_streams` override, the failing assertion/test body is untouched.

`cargo test --workspace` additionally fails to **compile** two test binaries, both pre-existing
(zero session diff):
- `tests/batch_task_integration.rs` - untracked file, `MockExchange` never implemented
  `normalize_symbol` (no default on that trait method), missing `use std::collections::HashMap`.
- `crates/perps-aggregator/tests/liquidity_all.rs` and `src/commands/{liquidity,run}.rs` test cfg
  blocks - `LiquidityDepthStats` initializers missing `max_ask_bps`/`max_bid_bps`, from an earlier
  unrelated commit (`ac00bc3 feat: add max bps of liquidity depth`).

## Edge cases found and how handled

- kucoin's per-connection-not-per-topic contract lookup (flagged in this plan's own review pass)
  is covered by the interleaved-multiplier test above rather than only a sorted/uncrossed-book
  check, per this plan's stated concern that sorted/uncrossed alone can't catch a mislabeled-symbol
  or wrong-multiplier bug.
- Reconnect-vs-stale-snapshot race (`snapshot_from_old_connection_cannot_initialize_replacement`,
  `missed_delta_requires_new_snapshot_after_reconnect`) both pass.

## Known gaps / not tested this pass

- **No live exchange connections exercised.** Every result above is static analysis or in-process
  deterministic unit tests. Phase 2/5/6/7's live smoke-test criteria (real connection counts in
  `perps.log` matching shard math, zero reconnects during warm-up, a forced reconnect only
  affecting its own shard) are unverified in this pass. `cargo run --example orderbook_shards --
  --symbols-file symbols.txt` (mentioned in `docs/ws-current-subscription.md`) compiles but was not
  executed.
- The 13 pre-existing test failures and 2 non-compiling test binaries above are real gaps in the
  branch's overall test health, independent of this plan; they block a clean `cargo test
  --workspace` and should be triaged separately.
- No `cargo clippy`/`cargo fmt --check` run in this pass.

## Test commands used

```sh
cargo check --workspace
cargo test --workspace --no-run
cargo test -p perps-core -p perps-exchanges --no-run
cargo test -p perps-core --lib
cargo test -p perps-exchanges --lib
cargo check --example orderbook_shards
grep -rl "StreamManager\|OrderbookPushCache\|RisexOrderbookManager\|LighterOrderbookManager" crates/ src/
```
