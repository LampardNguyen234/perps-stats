# Phase 3 - Factory & Database Registration

## Goal

Make StandX discoverable to every CLI command and persisted in the `exchanges` table.

## Files to modify

- `crates/perps-exchanges/src/lib.rs` - declare `pub mod standx` and re-export `StandxClient`.
- `crates/perps-exchanges/src/factory.rs` - import, `exchange_names()` entry, `all_exchanges()` entry, `get_exchange()` match arm, unsupported-exchange error text, and factory tests.
- `src/commands/stream.rs` - allow `standx`, normalize symbols through `StandxClient`, construct `StandxWsClient`, and reject StandX funding/kline stream requests with the existing per-exchange validation style.
- `src/commands/start.rs` - add StandX to the currently dormant direct-streaming data-type/client matches for completeness. Active `start` orderbook streaming continues through the factory-created client's `WsOrderbookManager` and `prewarm_streams` path.
- new migration file under `migrations/`.
- `exchanges.txt` (repo root) - append `standx` so it participates in multi-exchange runs.
- `symbols.txt` (repo root) - add `UNI`, which the live overview exposed but the current file omits.

## Key decisions

- Migration fees: `maker_fee: 0.0001`, `taker_fee: 0.0004`. Live calls on 2026-09-13 confirmed the same schedule for BTC and XAU. Before writing the exchange-level row, sample every currently discovered symbol-info record and fail the verification if fee schedules differ; the schema cannot represent per-market fees.
- `ON CONFLICT (name) DO NOTHING`, same pattern as every prior exchange migration.
- StandX must appear in all three factory registries (`exchange_names`, `all_exchanges`, and `get_exchange`) and in the explicit error list. Test each StandX registration explicitly; avoid a test that constructs every exchange because several existing constructors perform fallible network initialization.
- Export `StandxWsClient` from `standx/mod.rs` for the CLI constructors.

## Dependencies

Phase 1 (client must compile and construct before factory can reference it).

## Definition of done

- `cargo run -- db migrate` succeeds against a local Postgres.
- `test_get_exchange_standx`, `test_exchange_names_includes_standx`, and `test_all_exchanges_includes_standx` pass.
- `cargo run -- ticker --exchange standx --symbols BTC,XAU` returns real data (manual smoke check, not just compile).
- `cargo run -- stream --exchange standx --symbols BTC --data-types ticker,trade,orderbook --max-duration 30` connects through the newly registered WS client and emits data.
