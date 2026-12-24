# Phase 1 - Core Types & `ISpot` Trait

## Goal
Define the spot domain's types and trait in `perps-core`, with zero impact on existing `IPerps`/`Market`/`Ticker`.

## Files to create or modify
- `crates/perps-core/src/types.rs` - add `SpotMarket`, `SpotTicker`, `SpotKline` structs (additive, near the bottom of the file or in a clearly separated `// --- Spot domain types ---` block).
- `crates/perps-core/src/traits.rs` - add `ISpot` trait (additive, after `IPerps`).
- `crates/perps-core/src/lib.rs` - re-export `ISpot` alongside existing `IPerps` export, if `lib.rs` re-exports traits explicitly (check current re-export list before adding).

## Key decisions
- `SpotTicker` has no `mark_price`/`index_price`/`open_interest`/`open_interest_notional` fields - spot has one price (`last_price`); no mark/index/OI concept exists.
- `SpotMarket` drops `contract`, `contract_size`, `max_leverage` - adds `base_asset`/`quote_asset` instead (meaningful for spot, not represented on `Market`).
- `ISpot::get_orderbook` returns the existing `MultiResolutionOrderbook`/`Orderbook` types unchanged - no `SpotOrderbook` needed, the shape is identical.
- `ISpot::get_recent_trades` returns the existing `Trade` type unchanged - same reasoning.
- No `get_market_stats`/`get_all_market_stats` on `ISpot` - for perps this exists to bundle ticker + funding + OI; for spot the ticker already is the complete stats picture, so a separate stats type/method would just duplicate `SpotTicker`.
- No `prewarm_streams` default method on `ISpot` - omit entirely rather than add a dead default; add it later only if a spot WS client is ever built.

## Dependencies on other phases
None - this is the foundation phase. Phases 2-6 depend on this one.

## Definition of done
- `cargo build -p perps-core` succeeds.
- `ISpot` trait compiles with all method signatures matching the shapes in `01_overview.md`.
- No changes to any existing `IPerps`/`Market`/`Ticker`/etc. definitions (verify with `git diff` showing only additions, no modified lines in existing structs).
- `cargo test -p perps-core` passes (no new tests expected yet - this phase has no logic, only types).
