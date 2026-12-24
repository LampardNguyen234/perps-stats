# Phase 0: Requirements, Bulk Integration

## Retro warnings applied

- **Live-curl every endpoint during planning.** Done 2026-12-24; findings below come from live responses unless marked "docs".
- **History endpoints can silently ignore params.** `/klines` ignores `limit` (`limit=3` returned the full series). `startTime`/`endTime` do work, checked by comparing responses with and without them. Funding history `from`/`to`/`limit` also work.
- **Resolve percent vs. ratio from related fields.** `priceChange=-215.42`, `lastPrice=47137.94`, `priceChangePercent=-0.457`: it is a percentage, so divide by 100.
- **WS frames can differ from REST.** Live frames captured for `ticker`, `trades`, `l2Snapshot`, `l2Delta`. Ticker and book payloads match REST but are nested under `data.ticker` / `data.book`.
- **Numeric encoding can drift between calls.** All numbers are native JSON today; the deserializer must also accept strings.
- **Check which `IPerps` methods each command calls.** Call graph below comes from `src/commands/`.
- **`orderbook` is Parquet tooling.** `get_orderbook` is verified through `liquidity` and `liq-dist`.

## Restated request

- Add exchange `bulk` (perps DEX, `https://docs.bulk.trade`) as a client in `crates/perps-exchanges/src/bulk/`.
- Follow house conventions: `docs/new_exchange_requirements.md`, `symbol_aliases.toml`, factory registration, fee migration, tests.
- Minimum commands that must work: `start`, `liquidity`, `market`, `ticker`, `serve` (requirements doc), plus `markets` and `liq-dist` (`/plan` checklist).
- This request covers planning only; no code yet.

## Unknowns

| Item | Status | Answer or assumption |
|---|---|---|
| Base URL, auth | known | `https://mainnet-api1.bulk.trade/api/v1`, no auth for market data |
| Funding history host | known | Separate host: `https://portfolio-api.bulk.trade/v1` |
| Rate limit | known (docs) | 5 req/s sustained per IP, burst 150 (token bucket) |
| Portfolio host rate limit | assumed | Not documented; share the same limiter |
| Crates affected | known | `perps-exchanges`, `perps-core` (limiter preset only), `migrations/` |
| `IPerps` changes | known | None; additive and backward compatible |
| Aliasing | known | Entries needed, see below |
| DB | known | One migration, `migrations/13_add_bulk_exchange.sql`; no schema change |
| New CLI command or flag | known | None for REST. WS would add a `bulk` arm in `src/commands/stream.rs` |
| Performance | known | Tight budget, see "Request budget" |
| Recent trades over REST | known | **No endpoint** (`/trades`, `/recentTrades` return 404); WS only |
| WebSocket | **confirmed: in scope** | REST + WS, see "Confirmed answers" |

## REST findings

| Endpoint | Used for | Notes |
|---|---|---|
| `GET /exchangeInfo` | markets | Bare array, 42 markets. `status`: `TRADING`, `SUSPENDED`, `CLOSED` |
| `GET /ticker/{symbol}` | ticker, funding, OI, stats | One symbol per call; **no bid/ask**; unknown symbol gives 404 |
| `GET /stats` | none planned | All markets in one call, but docs state a 600s cache; lacks 24h change, high/low, index; OI is doubled |
| `GET /l2book?type=l2book&coin=X&nlevels=N` | orderbook | Path is lowercase. BTC: 795 bids, 123 asks when uncapped |
| `GET /klines?symbol&interval&startTime&endTime` | klines | `limit` ignored. Max seen: 20000 rows without `startTime`, 5000 oldest-first with it |
| `GET {portfolio}/markets/{symbol}/funding-rates` | funding history | RFC 3339 `from`/`to`, `limit` up to 10000, `nextAfter` cursor |

## Field semantics

| Domain field | Source | Rule |
|---|---|---|
| `volume_24h` | `volume` | Base quantity |
| `turnover_24h` | `quoteVolume` | USD; exchange computes it as volume x latest price, an estimate |
| `open_interest` | ticker `openInterest` | Base, one-sided. Do not use `/stats` (2x) |
| `open_interest_notional` | derived | `openInterest * markPrice`, rounded to 2 dp |
| `price_change_pct` | `priceChangePercent` | Divide by 100 |
| `funding_rate` | `fundingRate` | Already a decimal ratio, **per hour**; `funding_interval = 1` |
| `index_price` | `oraclePrice` | Direct |
| best bid/ask | `/l2book` | Second call needed |
| `Kline.volume` / `turnover` | `v` / derived | Base / `v * close` |
| Ticker and book `timestamp` | integer | Unix **nanoseconds** |
| Kline `t`, `T`; WS trade `time` | integer | Unix **milliseconds** |

## Symbols

- Format: `BTC` to `BTC-USD`.
- Aliases for `[bulk]`, global = Bulk base:
  - `XAU = "PAXG"` (same choice as `01` and `paradex`), `XAG = "SILVER"`
  - `CL = "WTI"`, `BRENTOIL = "BRENT"`, `NATGAS = "NGAS"`
  - `SP500 = "US500"`, `SPCX = "SPACEX"`
- Price check against Hyperliquid xyz: US500 7366 vs 7378, SPACEX 155.1 vs 155.5, WTI 80.9 vs 81.3, BRENT 88.44 vs 88.45, SKHYNIX 880 vs 884. PAXG 3588 vs GOLD 3617, so expect a small basis.

## Request budget

- `start` calls `get_orderbook` (1 request) and `get_ticker` (2 requests with bid/ask) per symbol.
- All 29 `TRADING` markets: 87 requests per cycle, about 17s at the sustained 5 req/s, less with burst. A 60s interval fits.
- If ticker and orderbook share one cached book response, this drops to about 58.
- `market` calls `get_ticker`, `get_funding_rate`, `get_open_interest`, `get_orderbook`; a short response cache removes the repeated ticker request.

## Command call graph

| Command | `IPerps` methods |
|---|---|
| `ticker` | `is_supported`, `get_ticker` |
| `market` | `get_ticker`, `get_funding_rate`, `get_open_interest`, `get_orderbook` |
| `markets` | `get_markets` |
| `liquidity`, `liq-dist` | `get_orderbook` |
| `start` | `is_supported`, `get_markets`, `get_ticker`, `get_orderbook`, `get_klines`, `prewarm_streams` |
| `serve` | database, plus `get_klines` |

## Assumptions

- [ASSUMPTION] Only `TRADING` markets are listed (29 of 42). `CLOSED` markets have empty books and stale prices. `SILVER` and `NGAS` are `SUSPENDED` today, so they are skipped until reopened.
- [ASSUMPTION] `get_recent_trades` returns a clear error that points to `stream`, matching `qfex` and `edgex`. Trades come from WS only.

## Live WS probe (45s, 2026-12-24)

- `wss://mainnet-ws1.bulk.trade`, no auth. `ticker` and `l2Snapshot` push about 5 times per second.
- `l2Snapshot` with `nlevels=1000` delivers the full book each time, which suits the existing `FullOrderbookAdapter`.
- `l2Delta` has no sequence number, so gaps cannot be detected; avoid it.
- `trades` carries no trade ID.
- Second probe (40s, all 29 `TRADING` markets, `nlevels=200`): every market pushed about 5 books per second, longest gap 366 ms, about 400 KB/s total. Books were sorted and uncrossed in the last frame of each, and reached at least 283 bps on both sides.

## Confirmed answers

- Fees (user, 2026-12-24): **maker `0`, taker `0.00022`** (2.2 bps). In Bulk's docs this is crypto tier 8, the lowest crypto taker rate; tier 1 is 3.5 bps and TradFi is 1.5 bps.
- WebSocket scope (user, 2026-12-24): **REST + WebSocket**. Covers ticker, trade and orderbook streams, `stream --exchange bulk`, and WS-backed `get_orderbook` when `ENABLE_ORDERBOOK_STREAMING=true`.
