# Phase 1: Overview, TxFlow Integration

## Scope

- **New module:** `crates/perps-exchanges/src/txflow/` with `mod.rs`, `types.rs`, `conversions.rs`, `client.rs`, `ws_client.rs`
- **Modified:** `crates/perps-exchanges/src/{lib,factory}.rs`, `crates/perps-core/src/rate_limiter.rs` (one preset), `src/commands/stream.rs`, `symbol_aliases.toml`, `README.md` (one row)
- **New migration:** `migrations/15_add_txflow_exchange.sql`
- **Not touched:** `IPerps`, `IPerpsStream`, `WsOrderbookManager`, DB schema, `exchanges.txt`, `symbols.txt`

## Closest analogues

- **QFEX** (`crates/perps-exchanges/src/qfex/client.rs`): books only from WebSocket, manager always present, `get_orderbook` calls `wait_for_orderbook`.
- **Ondo** (`crates/perps-exchanges/src/ondo/`): client layout, request helper, fixed-schedule ping, live test rules.

## Architectural decisions

### Orderbook
- **The WS client keeps the book itself** and emits complete books through `FullOrderbookAdapter`. The delta adapter would add a REST-snapshot path that TxFlow must never take.
- **Independent of `ENABLE_ORDERBOOK_STREAMING`.** The connection opens on the first book read or prewarm, not when the client is created.
- **No REST fallback.** If no fresh book arrives, return an error and let the caller skip the symbol. A 20-level book would look valid while badly understating BTC and ETH depth.
- **Gap handling:** if `prevSeq` does not match, end the session. The manager clears its books and reconnects, which brings new snapshots.
- **Manager settings:**
  - up to 100 symbols per connection, so all 237 markets need 3 of the 10 connections allowed per IP
  - staleness 15s, because quiet books were silent for up to 5.2s
  - wait timeout 10s, so a missing book does not hold up a cycle for the default 30s
- **Subscribes are paced** at one per 50ms (20 per second per connection). A rejected subscribe ends the session with an error instead of leaving a symbol silently without data.
- **Ping every 10s**, on a fixed schedule.

### REST
- **One `activeAssetCtx` call feeds** ticker, funding, OI and market stats, with a 5s cache because `market` asks for the same data several times.
- **Rate limit 5 req/s**, well below where the scan was cut off. 54 symbols take about 11s per ticker cycle.
- Ticker bid/ask comes from the WS book, so it costs no request.
- `get_market_stats` and `get_all_market_stats` do not need the book.
- Numbers are parsed from strings to `Decimal`, never through `f64`.

### Symbols
- Ids come from cached `perpMeta`. Pure name conversion lives in free functions shared by REST and WS.
- The WS client needs the id map to subscribe, so it shares the REST client's cached lookup.

## Risks

- **API is Beta.** Shapes may change. The version header reduces the risk; only the fields used are deserialized.
- **Limits are per IP.** A second process on the same machine shares both the REST and the subscribe budget.
- **Whole-exchange calls are slow.** `get_all_tickers` and `top-markets` need 237 requests, about 47s at 5 req/s.
- **WS outage means no liquidity rows** for TxFlow during that time. Intended.
- **Thin markets.** Many trade under \$10K per day.

## Phases

- `02_phase_1_rest_client.md`: module, conversions, REST methods
- `02_phase_2_orderbook_ws.md`: WS client, `get_orderbook`, `stream`
- `02_phase_3_registration.md`: factory, aliases, migration, README
- `02_phase_4_testing.md`: live tests, CLI checks, reports

## Prioritized todo

- [x] P0: Confirm the fees to store
- [x] P0: Phase 1, REST client with unit tests
- [x] P0: Phase 2, WS orderbook
- [x] P0: Phase 3, registration
- [x] P1: Phase 4, live checks, test report, retro
