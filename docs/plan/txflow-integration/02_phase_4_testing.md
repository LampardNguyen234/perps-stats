# Implementation Phase 4: Testing

## Goal

Prove every method and required command works live, and record the results.

## Files

- **Create:** `crates/perps-exchanges/tests/txflow_integration_tests.rs`, `03_test_report.md`, `04_retro.md`, `progress.md`
- **Modify:** `docs/retro.md`

## Key decisions

- One live test per `IPerps` method, with non-zero checks on key numbers. Skip only if a plain TCP connection fails.
- Independent suites run in parallel; live TxFlow tests run in one process because limits are per IP.
- `start` runs against a throwaway database, never the user's. Do not stop or duplicate the user's collector.

## Dependencies

Phases 1 to 3.

## Definition of done

- [x] `cargo fmt --check` and `cargo clippy` clean for touched files
- [x] Full test run; failures that predate this work listed as such
- [x] Commands verified: `ticker`, `market`, `markets`, `liquidity`, `liq-dist`, `start`, `serve`, `stream`
- [x] `start` with all 54 supported symbols: no 429, no rejected subscribes, no missing liquidity rows over several cycles
- [x] One stream watched for over 60s without a disconnect
- [x] Prices, funding, OI and depth compared with other exchanges using `docs/exchange_sanity_check.sql`
- [x] Test report and retro saved
