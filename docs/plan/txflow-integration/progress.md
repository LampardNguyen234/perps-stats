# Progress Log - txflow-integration

## Phase 1 - REST client
- Status: [x] Done (2026-12-24)
- Notes: `candleSnapshot` returns an empty list, not an error, for ranges over 3000 candles; paged accordingly. HTTP access lives in its own `api.rs`, because the WebSocket client needs the same market id lookup.

## Phase 2 - WebSocket orderbook
- Status: [x] Done (2026-12-24)
- Notes: subscribes and pings run inside the stream loop, so books arrive while later subscribes are still being paced. A symbol that is no longer trading is skipped with a warning, so it cannot block the other books on the connection.

## Phase 3 - Registration
- Status: [x] Done (2026-12-24)

## Phase 4 - Testing
- Status: [x] Done (2026-12-24), see `03_test_report.md`
