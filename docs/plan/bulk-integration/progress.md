# Progress Log - bulk-integration

## Phase 1 - REST client
- Status: [x] Done
- Started: 2026-12-24
- Completed: 2026-12-24
- Notes:
  - `/klines` never returns the candle still in progress, so "latest N" reaches back one extra interval. Found by a live test.
  - Only `/ticker` and `/l2book` are cached. Caching time-ranged queries would grow the map without bound.
  - Decimals are exact at normal precision; values with 16 or more significant digits can differ in the last digit, because `serde_json` parses them as `f64` first.
- Blockers: none

## Phase 2 - Registration
- Status: [x] Done
- Started: 2026-12-24
- Completed: 2026-12-24
- Notes: fees are maker 0, taker 0.00022, as set by the user.
- Blockers: none

## Phase 3 - WebSocket
- Status: [x] Done
- Started: 2026-12-24
- Completed: 2026-12-24
- Notes:
  - One connection routine serves all four trait methods.
  - `docs/new_exchange_requirements.md` no longer says that only Binance has WebSocket support.
- Blockers: none

## Phase 4 - Testing
- Status: [x] Done
- Started: 2026-12-24
- Completed: 2026-12-24
- Notes: see `03_test_report.md`
- Blockers: none
