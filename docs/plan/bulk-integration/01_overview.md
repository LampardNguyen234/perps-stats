# Phase 1: Overview, Bulk Integration

## Scope

- **New module:** `crates/perps-exchanges/src/bulk/` with `mod.rs`, `types.rs`, `conversions.rs`, `client.rs`, `ws_client.rs`
- **Modified:**
  - `crates/perps-exchanges/src/lib.rs`, `crates/perps-exchanges/src/factory.rs`
  - `crates/perps-core/src/rate_limiter.rs` (one preset)
  - `src/commands/stream.rs` (accept `bulk`)
  - `symbol_aliases.toml`, `README.md`
- **New migration:** `migrations/13_add_bulk_exchange.sql`
- **Not touched:** `IPerps`, `IPerpsStream`, `perps-aggregator`, `perps-database`, DB schema

## Closest analogues

- **StandX** (`crates/perps-exchanges/src/standx/`): main template. Same `BTC-USD` format, no bid/ask on the ticker, raw-body response cache, shared symbol functions for REST and WS, full-snapshot WS books, `prewarm_streams`.
- **QFEX** (`crates/perps-exchanges/src/qfex/client.rs`): error for the missing REST trades endpoint.
- **Bitget** (`crates/perps-exchanges/src/bitget/ws_client.rs`): the `select!` to enum pattern for `try_stream!`. Do not copy its symbol handling (see Risks).

## Architectural decisions

### REST
- **Two hosts, one limiter.** Trading API for everything except funding history, which lives on the portfolio host.
- **One `/ticker` call feeds** ticker, funding rate, open interest and market stats. `/stats` is rejected: 600s cache, missing fields, doubled OI.
- **Bid/ask comes from the shared orderbook path**, requested at full depth and truncated locally. Ticker and orderbook then share one cache entry.
- **5s response cache**, justified by real repeats:
  - `market` needs the ticker three times and the book twice.
  - `top-markets` reads all stats, then open interest per symbol.
  - `start` reads the book from both the ticker and liquidity tasks.
- **All-market methods** fan out per symbol; failures are logged and skipped.

### Rate limit
- Documented bucket: 150 burst, refill 5 per second.
- Preset: **120 requests per 30s** (average 4 per second).
  - Uses the burst, so a cold 58 to 87 request cycle does not queue.
  - Any 30s window stays under the bucket, with room for a second process on the same IP.
- `start` builds more than one client per exchange, each with its own limiter. The margin and the existing 429 retry cover this.

### Numbers and time
- Parse JSON numbers from their text form, never through `f64`, so `47137.94` stays exact.
- Accept strings as well as numbers.
- Values needing more than 28 decimals (seen: `1.6342482922482304e-13`) must round, not fail.
- Two separate time converters, nanoseconds and milliseconds, so units cannot be mixed silently.

### Klines
- The API ignores `limit`, so the client applies it:
  - `start` given: keep the first `limit` rows, because callers page forward.
  - no `start`: derive one from `end`, `limit` and the interval, to avoid 20000-row downloads.
- Intervals: pass the 16 documented values through; reject others locally with a clear message.

### WebSocket
- **`l2Snapshot` with `nlevels=200`**, not `l2Delta`. Deltas have no sequence number, so a gap would corrupt the book unnoticed. Snapshots replace the whole book.
- Fits `FullOrderbookAdapter` and `WsOrderbookManager` unchanged. 29 symbols use 2 connections; the limit is 15 per IP.
- **`prewarm_streams` is required**: the manager only subscribes to symbols it was told about.
- The WS client converts symbols both ways itself, and always emits global symbols.
- Server sends protocol pings; reply with pongs. No client ping needed.
- WS tickers have no bid/ask; those fields stay zero, documented in code. `start` uses REST tickers, so stored reports are unaffected.
- **Trade ID** is built from time, maker, taker, price and size. `standx` also builds its own IDs, but from symbol and nanosecond time; Bulk trade times are only milliseconds, so time alone could collide.

### Symbols
- Strip `-USD`, uppercase, resolve alias, append `-USD`. Aliases only in `symbol_aliases.toml`.
- Only `TRADING` markets are listed. `start` rechecks markets, so a reopened market is picked up without a restart.

## Command coverage

| Command | Change needed | Covered by |
|---|---|---|
| `ticker`, `market`, `markets`, `liquidity`, `liq-dist` | none | Phases 1 and 2 |
| `start` | none | Phases 1 and 2; WS books in Phase 3 |
| `serve` | none, database driven | Phase 2 migration |
| `funding-history`, `top-markets`, `volatility`, `backfill` (klines, funding) | none | Phases 1 and 2 |
| `stream` | `bulk` arm | Phase 3 |
| `backfill` (trades) | not possible | No REST trades endpoint |

## Risks

- **Rate limit on short intervals.** 29 symbols at a 10s interval needs about 6 to 9 requests per second over REST. Mitigation: WS books, or an interval of 30s or more.
- **Thin markets.** Some books have 10 to 30 levels per side. Low depth at tight spreads is real, not a bug.
- **PAXG as XAU.** Trades about 0.8% below the gold perp today. Matches `01` and `paradex`, but it is a basis, not an error.
- **One fee per exchange.** Stored taker fee is 2.2 bps, as set by the user. Bulk's docs list 3.5 bps for entry-tier crypto and 1.5 bps for TradFi.
- **API still changing.** `/exchangeInfo` field names changed on 2026-10-04. Deserialize only the fields used.
- **Bitget WS books look broken (existing, out of scope).** From reading the code only: `BitgetWsClient` subscribes with unconverted symbols and the client has no `prewarm_streams`, so streaming mode likely always falls back to REST. Not part of this work.

## Phases

- `02_phase_1_rest_client.md`: module, conversions, all `IPerps` methods
- `02_phase_2_registration.md`: factory, aliases, migration, README
- `02_phase_3_websocket.md`: streams, WS books, `stream` command
- `02_phase_4_testing.md`: integration tests, live CLI checks, reports

## Prioritized todo

- [ ] P0: Phase 1, REST client with unit tests
- [ ] P0: Phase 2, registration; minimum commands work from here
- [ ] P1: Phase 3, WebSocket
- [ ] P1: Phase 4, live checks and test report
- [ ] P2: Retro, and update the stale "Binance only" WebSocket notes in `docs/new_exchange_requirements.md`
