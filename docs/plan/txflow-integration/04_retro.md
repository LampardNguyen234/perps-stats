# Retrospective - txflow-integration

## What went well
- Probing the API before planning found the 20-level REST book, the ignored aggregation parameters and the subscribe limit, all of which shaped the design.
- QFEX already used WebSocket-only books, so the shared manager needed no changes.

## What was harder than expected
- The documented request limit (50 req/s) was not usable in practice.

## Plan vs. reality gaps
- The candle range limit was unknown during planning and was measured before writing the paging.

## Reusable patterns discovered
- `crates/perps-exchanges/src/txflow/ws_client.rs`: paced subscribes, pings and reads in one loop.
- `BookState` in `crates/perps-exchanges/src/txflow/conversions.rs`: rebuilding a book from sequenced deltas inside the client, so `FullOrderbookAdapter` can be used.

## Gotchas to add to project context
- Added to `docs/retro.md`.
