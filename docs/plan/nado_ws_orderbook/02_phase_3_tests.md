# Phase 3 (implementation) - Tests

## Goal

Verify the new conversion/mapping logic in isolation and confirm the end-to-end streaming path behaves correctly against the live exchange.

## Files to modify

- `crates/perps-exchanges/src/nado/ws_client.rs` (`#[cfg(test)]` module)

## Test checklist

- x18 string -> `Decimal` conversion: exact round-trip on a captured real value (e.g. `"77375000000000000000000"` -> `Decimal` `77375`), and on a fractional value with trailing zeros trimmed correctly.
- `ticker_id <-> product_id` mapping: given a small fixture list of `Pair`s, resolving a known `ticker_id` yields the expected `product_id` and the reverse lookup round-trips; an unresolvable `ticker_id` is skipped (not an error) and logs a `warn!`.
- Gap-detection field mapping: given two synthetic push frames where the second's `last_max_timestamp` does not match the first's `max_timestamp`, confirm the resulting `DepthUpdate.previous_id`/`.first_update_id`/`.final_update_id` are passed through unmodified (the actual gap-detection decision lives in `perps-core`'s already-tested `orderbook_manager.rs::apply_update` - this test only needs to confirm the mapping is wired correctly, not re-test the shared engine).
- Manual CLI checklist (since there is no existing `nado_integration_tests.rs` for REST either, this stays manual rather than inventing new live-API integration test infra for one exchange):
  - `DATABASE_URL=... ENABLE_ORDERBOOK_STREAMING=true cargo run -- start --exchanges nado --symbols BTC,ETH,SOL --report-interval 30` for a few cycles.
  - Confirm log line `"NadoClient: WebSocket orderbook streaming enabled"` appears exactly once (per the just-completed shared-client fix in `start.rs`, not once per task).
  - Confirm no repeated `"orderbook shard disconnected; retrying"` churn in steady state.
  - Confirm orderbook rows written to the `orderbooks` table for `nado` have sane, non-zero bid/ask prices matching the live market (not the raw unscaled x18 integers - this is the concrete regression the "milliseconds matter, avoid unnecessary computations" + correctness-first principles are actually protecting against here: a forgotten `/1e18` would silently write astronomically large fake prices).

## Dependencies on other phases

Requires Phase 1 and Phase 2 complete.

## Definition of done

- `cargo test -p perps-exchanges nado` passes, including the new unit tests.
- `cargo clippy` clean, `cargo fmt --check` clean.
- Manual CLI checklist above run at least once against the live Nado endpoint with a real `DATABASE_URL`, with results recorded in `03_test_report.md`.
