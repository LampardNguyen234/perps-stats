# Phase 4 - Spot Factory & Symbol Aliases

## Goal
Wire both spot clients into a discoverable factory and a dedicated spot alias file, independent of the perp factory/aliases.

## Files to create or modify
- `crates/perps-exchanges/src/spot/spot_factory.rs` (new) - `all_spot_exchanges()`, `get_spot_exchange(name)`.
- `crates/perps-exchanges/src/spot/mod.rs` - module exports (`pub mod binance; pub mod hyperliquid; pub mod spot_factory;`).
- `crates/perps-exchanges/src/lib.rs` - re-export `spot_factory::{all_spot_exchanges, get_spot_exchange}` alongside existing `factory::*` re-exports, and `pub mod spot;`.
- `spot_symbol_aliases.toml` (new, project root) - `[binance]`/`[hyperliquid]` sections, only entries actually needed after Phase 2/3's research (e.g. Hyperliquid `UBTC` → `BTC` if confirmed).
- `crates/perps-exchanges/src/spot_symbol_aliases.rs` (new) or extend `symbol_aliases.rs` with a second table keyed separately - **prefer a new sibling module** over overloading the existing `resolve_alias`/`unresolve_alias` functions with a domain parameter, to keep perp and spot alias resolution fully independent (per Phase 0's confirmed decision) and avoid a signature change on functions every existing perp client already calls.
- `src/main.rs` - add `perps_exchanges::init_spot_aliases(&spot_aliases_path)` call alongside the existing `init_aliases()` call.

## Key decisions
- `get_spot_exchange("binance")` and `get_spot_exchange("hyperliquid")` only - error message lists exactly these two as supported, not a copy-pasted list including perp-only names.
- Factory tests mirror `factory::tests` exactly: `test_get_spot_exchange_binance`, `test_get_spot_exchange_hyperliquid`, `test_all_spot_exchanges_includes_binance`, `test_all_spot_exchanges_includes_hyperliquid`, plus one `test_get_spot_exchange_unsupported` for the error path.
- If `spot_symbol_aliases.toml` ends up empty (no aliases actually needed after Phase 2/3 research), still create the file with just section headers and a comment - keeps the init call and file path valid, avoids a special "file may not exist" branch in `init_spot_aliases`.

## Dependencies on other phases
- Phase 2, Phase 3 (both clients must exist to register).

## Definition of done
- `cargo build` (full workspace) succeeds.
- `cargo test factory::tests` and new spot factory tests pass.
- `init_spot_aliases()` called once in `main.rs`, no panic if the file is present but a section is empty.
- Grep check: no call site anywhere passes a spot alias through `resolve_alias`/`unresolve_alias` (the perp functions) or vice versa.
