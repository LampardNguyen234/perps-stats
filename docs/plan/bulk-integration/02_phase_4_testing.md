# Implementation Phase 4: Testing

## Goal

Prove every method and required command works live, and record the results.

## Files

- **Create:**
  - `crates/perps-exchanges/tests/bulk_integration_tests.rs`
  - `docs/plan/bulk-integration/03_test_report.md`, then `04_retro.md`
- **Modify:** `docs/retro.md` with new gotchas

## Key decisions

- One live test per `IPerps` method. Network failure is tolerated; wrong data is not. Key prices, volume and turnover must be non-zero.
- One WS test: a BTC book within 10s. No trade assertion, because quiet periods are normal (1 BTC trade in 45s).
- Share one client across live tests so they share its limiter and cache.
- **Speed:**
  - Build once, then run independent suites in parallel: core, exchanges, factory, remaining crates.
  - Live Bulk tests run in one process only, since the 5 req/s limit is per IP.
  - Timed runs such as `start` use a 15s interval for about a minute.

## Dependencies

Phases 1 to 3.

## Definition of done

- [ ] `cargo fmt --check` and `cargo clippy` clean for touched files
- [ ] Full `cargo test` run; any failure that predates this work is listed as such
- [ ] Minimum commands verified: `ticker`, `market`, `markets`, `liquidity`, `liq-dist`, `start`, `serve`
- [ ] Extended commands verified: `funding-history`, `top-markets`, `volatility`, `stream`
- [ ] `start` with all 29 markets at a 60s interval: no 429 warnings over several cycles
- [ ] `serve`: `/api/v1/exchanges` returns `bulk` with the right fees
- [ ] Prices compared with another exchange for BTC, SP500, CL and XAU
- [ ] Test report and retro saved

## Needs from the user

- [OPEN] A database for `db migrate`, `start` and `serve`. Without one, these are reported as not verified. `psql-compose.yaml` can provide a local one.
