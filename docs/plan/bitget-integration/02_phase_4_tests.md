# Phase 4 — Tests

## Goal

Cover the new client with unit/integration/factory tests and run the full manual CLI checklist, closing out the implementation lifecycle before Phase 3 (Testing) of the `/plan` process writes up the results.

## Files to create

- `crates/perps-exchanges/tests/bitget_integration_tests.rs` — one `#[tokio::test]` per `IPerps` method (`get_markets`, `get_market`, `get_ticker`, `get_all_tickers`, `get_orderbook`, `get_funding_rate`, `get_funding_rate_history`, `get_open_interest`, `get_klines`, `get_recent_trades`, `get_market_stats`, `get_all_market_stats`), each gracefully handling live-API unavailability but asserting non-zero values on key numeric fields when available (price, volume, OI) — per retro pitfall #21
- (optional, if time allows) a small WS smoke test behind a `#[ignore]`-by-default flag (live network + longer-than-usual timeout), matching the project's convention of not blocking `cargo test` default runs on live WS connections

## Files to modify

- `crates/perps-exchanges/src/bitget/conversions.rs` — add `#[cfg(test)] mod tests` covering (per `docs/new_exchange_requirements.md` §8.1):
  1. `parse_symbol`/`normalize_symbol` round-trip + idempotency (`parse_symbol("BTCUSDT") == "BTCUSDT"`)
  2. volume/turnover explicit pass-through assertions (not swapped)
  3. `open_interest_notional` derivation correctness
  4. `price_change_pct`/`funding_rate` asserted as decimal ratios, not percentages
  5. candle positional-array → `Kline` mapping correctness (index order, not field names)
  6. orderbook sort order + no-crossed-book
- `crates/perps-exchanges/src/factory.rs` — add `test_get_exchange_bitget`, `test_get_exchange_bitget_case_insensitive`, `test_all_exchanges_includes_bitget`, update `test_guaranteed_exchanges_present` if Bitget should be considered guaranteed (it has no async init, so yes — add it to that assertion list)

## Manual CLI checklist (run against live API)

```bash
cargo run -- ticker --exchange bitget --symbols BTC,ETH
cargo run -- market --exchange bitget --symbols BTC
cargo run -- markets --exchange bitget
cargo run -- liquidity --exchange bitget --symbols BTC,ETH
cargo run -- liq-dist --exchange bitget --symbols BTC
cargo run -- orderbook --exchange bitget --symbol BTC
cargo run -- top-markets --exchange bitget --limit 10
cargo run -- funding-history --exchange bitget --symbol BTC --range 7d
DATABASE_URL=... cargo run -- start --exchanges bitget --symbols BTC,ETH --report-interval 30   # few cycles, watch logs
DATABASE_URL=... cargo run -- stats --exchanges bitget --symbols BTC                              # after `start` has written data
cargo run -- serve --port 8080 &
curl http://127.0.0.1:8080/api/v1/exchanges   # confirm bitget appears after migration
```

## Regression check

```bash
cargo test -p perps-core
cargo test factory::tests
cargo test -p perps-exchanges bitget
cargo clippy
cargo fmt --check
```

## Dependencies

Requires Phases 1–3 complete (`[x] Done` in `progress.md`).

## Definition of done

- All items in the Test checklist from `docs/new_exchange_requirements.md` §8 pass
- `cargo test`, `cargo clippy`, `cargo fmt --check` all clean
- Manual CLI checklist above fully run with real output captured for `03_test_report.md`
