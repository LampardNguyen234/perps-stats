# Phase 7 - Cleanup and full-fleet verification

> Implementation correction (2026-09-12): the active orderbook clients live in the liquidity
> report worker, so prewarm is wired there. The old standalone WS task is not the consumer.
> Adapters use owned typed streams for session state and control writes. Extended and Pacifica
> also referenced the old manager; their plumbing was migrated while preserving their gates
> and Extended's one-symbol connection capacity. See `progress.md` and
> `../../ws-current-subscription.md` for the implemented design and verification results.

## Goal

Remove every now-dead mechanism and prove the unified engine works end-to-end across all 8
in-scope exchanges at once.

## Files to create or modify

- Delete `crates/perps-core/src/stream_manager.rs` (zero remaining callers after Phase 6).
- Confirm and delete any leftover dead code: `RisexOrderbookManager`, `LighterOrderbookManager`,
  qfex's own `ws_client::OrderbookManager` struct (should already be gone from Phases 3 to 4, this
  phase just double-checks via `grep -rl` for each name across the workspace).
- `crates/perps-core/src/lib.rs`: remove now-unused exports (`StreamManager`, `StreamConfig`,
  `StreamStats` if nothing external still needs them - check `crates/perps-exchanges` and `src/` for
  any remaining reference first).
- `docs/ws-current-subscription.md`: update to describe the new, unified state (supersedes the
  "current state" analysis that motivated this plan).

## Key decisions made

- Cleanup is its own phase, not bundled into Phase 6, so a partially-migrated state (e.g. Phase 5
  done, Phase 6 not yet) never has a dangling caller to a deleted type.

## Dependencies on other phases

Depends on every prior phase (2 to 6) being complete - this is explicitly the final phase.

## Definition of done

- `grep -rl "StreamManager\|RisexOrderbookManager\|LighterOrderbookManager" crates/ src/` returns
  nothing.
- `cargo build --release` clean, `cargo test -p perps-core` and `cargo test -p perps-exchanges` pass.
- Full-fleet live smoke test: `start --exchanges binance,aster,kucoin,risex,lighter,qfex,arcus,edgex
  --symbols-file symbols.txt`, using `perps.log` to confirm:
  - total connection count across all 8 matches `sum(ceil(validated_symbols_per_exchange / 20))`,
  - zero reconnects during warm-up for every exchange (not just arcus/edgex as tested in Phase 2),
  - a natural or forced connection error on any one exchange reconnects only that shard, other
    shards/exchanges unaffected.
- `docs/plan/ws-orderbook-manager-unification/progress.md` marks all phases `[x] Done`.
- Ready for Phase 3 (Testing) and Phase 4 (Retrospective) of the `/plan` lifecycle, per this skill's
  own process - not run in this pass.
