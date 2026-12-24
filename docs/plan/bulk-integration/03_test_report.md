# Test Report, Bulk Integration (2026-12-24)

## Automated tests

- **Bulk:** all pass. Unit tests, factory tests, alias round trips, and 9 live tests covering every `IPerps` method plus a WS orderbook.
- **Clippy and format:** clean for all touched files.
- **Existing failures:** the same tests fail on a clean checkout of `HEAD`, so none come from this work:
  - `perps-core`: 5 unit tests and 5 doc tests
  - `perps-exchanges`: 2 `tradexyz` tests, 1 `aster` test, `extended::alias_googl_roundtrip`
  - `perps-stats` (binary) and `perps-aggregator/tests/liquidity_all.rs`: test code does not compile, so those tests cannot run

## Live command checks

Run against a throwaway database, `perps_bulk_test`, since removed.

| Command | Result |
|---|---|
| `ticker`, `market`, `markets`, `liquidity`, `liq-dist` | Real data; 29 markets listed |
| `start`, REST, 29 markets, 30s interval | 3 cycles, 87 depth rows, no warnings or 429s |
| `start`, WS books, 29 markets, 15s interval | 4 cycles, no warnings. REST books used only in the first 2 seconds. Depth in line with the REST run |
| `serve` | `bulk` returned with fees 0 and 0.00022; ticker endpoint returns data |
| `stream` (ticker, trade, orderbook) | Stored under global symbols |
| `funding-history`, `top-markets`, `stats volatility` | Real data |
| `backfill`, funding rates | 72 rows for 3 days, as expected for hourly funding |
| `backfill`, klines | **Fails on a fresh database, for every exchange** (see below) |

- Price check: BTC 47100 vs 47114 on Hyperliquid.

## Known gaps

- **Klines cannot be stored in a freshly migrated database.** The insert needs a unique constraint on `klines` that no migration creates. Hyperliquid fails the same way. Not changed here. Bulk klines were checked through live tests and `stats volatility`.
- Trades cannot be backfilled: Bulk has no REST trades endpoint.
- Reconnect after a dropped socket relies on the shared `WsOrderbookManager`; it was not tested live.
- Runs lasted about a minute each; no long soak test.
- Docker image not built.
