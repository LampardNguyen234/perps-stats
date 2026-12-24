# Phase 0 — Requirements: Bitget Integration

## Retro warnings applied

- Live-curl every endpoint during planning, not just Phase 4 verification — done below; several assumptions from the docs catalog page turned out wrong (param name is `interval`, not `granularity`; funding-rate-history path is `/api/v3/market/history-fund-rate`, not a guessable REST-ful name).
- A REST API's envelope shape can vary per endpoint — confirmed: `tickers`/`fills`/`candles` wrap `data` as an array, `orderbook`/`open-interest` wrap `data` as an object, `history-fund-rate` wraps `data` as `{resultList: [...]}`. Each endpoint's wrapper must be modeled independently.
- A docs page's sample JSON can be stale vs. the live API — the public `market-data` catalog page undersells what `/api/v3/market/tickers` returns; live response includes `indexPrice`, `markPrice`, `fundingRate`, `openInterest` directly, collapsing what might otherwise be a 2-endpoint ticker merge into 1.
- WS channel shape is not guaranteed to parallel its REST analogue — confirmed true here too: WS ticker push is all-`String` fields vs. REST tickers using a mix: still mostly strings, but worth re-verifying per-field once a live frame is captured in Phase 1/2.
- Vendor docs site structure changed mid-research (old `/docs/contract/...` paths 404, correct paths are under `/docs/uta/websocket/public/...` and `/docs/catalog/market/...`) — Bitget is migrating to a "UTA" (Unified Trading Account) API generation. Treat `/api/v3/market/*` as the current REST generation and `/docs/uta/websocket/public/*` as the current WS generation; don't trust old `/docs/contract/*` links found via guessing.

## Restated request

- Integrate Bitget (`https://api.bitget.com`, USDT-margined perpetual futures, `category=USDT-FUTURES`) as a new exchange client implementing full `IPerps`, following the standard pattern used by `bybit`/`hibachi`/etc.
- Must work end-to-end for: `start`, `market`/`markets`, `liquidity`, `stats`, `funding-history`, `top-markets`, `liq-dist`, `ticker`, `orderbook`, plus whatever else the factory-driven commands cover for free (`report`, `report_charts`, `volatility`, `serve`, `export`).
- User confirmed via clarifying questions: **WebSocket streaming is in scope** (`IPerpsStream`) and **scope is USDT-FUTURES only** (not COIN-FUTURES/USDC-FUTURES).

## Unknowns table

| Item | Status | Assumption / Answer |
|---|---|---|
| REST base URL, auth, endpoint shapes | known | `https://api.bitget.com`, no auth needed for market-data endpoints, all verified live (see below) |
| Crates affected | known | `perps-exchanges` (new `bitget/` module + `factory.rs`), `perps-database` (migration), no `perps-core`/`perps-aggregator` changes |
| `IPerps` signature changes | known | none — Bitget maps cleanly onto the existing 12 methods |
| Breaking vs. backward-compatible | known | additive only |
| Symbol aliasing | known | none needed — Bitget uses plain `BTCUSDT` style, same base-symbol convention as the project's global symbols; `parse_symbol`/`normalize_symbol` just append/strip `USDT` (same pattern as `bybit`), no `symbol_aliases.toml` entries required unless a commodity/equity ticker later needs one |
| DB migration | known | standard `INSERT INTO exchanges ... ON CONFLICT (name) DO NOTHING` with fees `maker_fee=0.0002`, `taker_fee=0.0006` (read live from `/api/v3/market/instruments` for BTCUSDT, VIP0 tier) |
| New CLI command/flag | known | none — all listed commands (`ticker`, `market`, `markets`, `liquidity`, `liq-dist`, `stats`, `funding-history`, `top-markets`, `start`) are factory-driven and need zero `src/commands/` changes once Bitget is registered in `factory.rs` and seeded in `exchanges` table |
| Performance-sensitive? | known | `get_ticker`/`get_all_tickers` are each **1 API call** (tickers endpoint returns price+funding+OI+mark+index in one shot) — cheapest exchange integration so far, no response-cache strictly required but will add a short TTL cache per house style since `get_ticker`+`get_market_stats` both hit the same `tickers` endpoint |
| WebSocket | **confirmed: yes** | implement `IPerpsStream` — see WS findings below |
| Field semantics (volume/turnover, OI, funding, timestamps) | known | see below |
| WS base URL + ping/pong format | **resolved — live-probed** | `wss://ws.bitget.com/v3/ws/public` confirmed working (legacy `wss://ws.bitget.com/v2/ws/public` rejects the UTA `topic`/`instType` format with error 30001 "doesn't exist" — must use v3). Ping/pong: plain-text `"ping"` sent, no reply observed within probe window and connection stayed open — treat as server-side idle timeout only; send `"ping"` text frame every ~20-30s defensively (standard Bitget convention from other API generations), don't hard-fail if no `"pong"` text reply is seen |
| REST market-data rate limit | **unclear — will resolve in Phase 1** | official number not found on reachable docs; will start conservative (`RateLimiter::new(10, Duration::from_secs(1))`) and raise only if live testing shows no 429s, same caution applied to prior integrations lacking a published number |

## REST findings (live-verified, 2026-10-27)

All on `https://api.bitget.com`, `category=USDT-FUTURES`:

| Endpoint | Purpose | Envelope |
|---|---|---|
| `GET /api/v3/market/instruments?symbol=X` | markets/contract specs | `data: [ {..} ]` |
| `GET /api/v3/market/tickers?symbol=X` (symbol optional → all) | ticker + mark/index/funding/OI in one call | `data: [ {..} ]` |
| `GET /api/v3/market/orderbook?symbol=X&limit=N` | orderbook | `data: { a: [[px,qty]], b: [[px,qty]], ts }` |
| `GET /api/v3/market/fills?symbol=X&limit=N` | recent trades | `data: [ {..} ]` |
| `GET /api/v3/market/candles?symbol=X&interval=1m&limit=N` | klines (≤1000, param is `interval` not `granularity`) | `data: [ [ts,o,h,l,c,vol_base,turnover_quote], ... ]` |
| `GET /api/v3/market/history-candles` | klines >90 days old, same shape, max `limit=100` | same |
| `GET /api/v3/market/current-fund-rate?symbol=X` | current funding rate + interval | `data: [ {..} ]` |
| `GET /api/v3/market/history-fund-rate?symbol=X&limit=N` | funding rate history | `data: { resultList: [ {symbol, fundingRate, fundingRateTimestamp} ] }` |
| `GET /api/v3/market/open-interest?symbol=X` | OI (quantity only, no notional) | `data: { list: [{symbol, openInterest}], ts }` |

Note: `/api/v3/market/tickers` already includes `fundingRate` and `openInterest`, so `get_ticker`/`get_market_stats` need **1 call**, not 3 — `current-fund-rate`/`open-interest` endpoints are only needed if those exact fields are required standalone (they aren't, for the commands in scope).

### Sample live responses

```json
// tickers
{"category":"USDT-FUTURES","symbol":"BTCUSDT","ts":"1793064345061",
 "lastPrice":"79999.9","openPrice24h":"80176.9","highPrice24h":"80812.6","lowPrice24h":"79320.1",
 "ask1Price":"80000","bid1Price":"79999.9","bid1Size":"0.8865","ask1Size":"22.6613",
 "price24hPcnt":"-0.00221","volume24h":"33376.6428","turnover24h":"2670838113.01215",
 "indexPrice":"80033.0515","markPrice":"79999.9","fundingRate":"0.0001",
 "openInterest":"36849.9980999999613","deliveryStartTime":"","deliveryTime":"","deliveryStatus":""}

// instruments (→ Market)
{"symbol":"BTCUSDT","baseCoin":"BTC","quoteCoin":"USDT",
 "makerFeeRate":"0.0002","takerFeeRate":"0.0006",
 "minOrderQty":"0.0001","maxOrderQty":"1200","pricePrecision":"1","quantityPrecision":"4",
 "minOrderAmount":"5","type":"perpetual","status":"online","minLeverage":"1","maxLeverage":"150"}

// orderbook
{"a":[["79995.0","7.7526"], ...],"b":[["79994.9","4.5227"], ...],"ts":"1793064346256"}

// candles (interval=1m)
[["1793064300000","80007.2","80021.3","79993.9","80013","30.5142","2441212.27198"], ...]
// [ts, open, high, low, close, volume_base, turnover_quote]

// fills (trades)
{"execId":"1498785985631895552","price":"79994.9","size":"0.0001","side":"sell",
 "ts":"1793064345748","execLinkId":"...","isRPI":"NO"}

// history-fund-rate
{"resultList":[{"symbol":"BTCUSDT","fundingRate":"0.0001","fundingRateTimestamp":"1793059200000"}, ...]}
```

### Field-semantics mapping (per `docs/new_exchange_requirements.md` §2)

| Domain field | Source | Notes |
|---|---|---|
| `volume_24h` | `tickers.volume24h` | base-asset qty directly — no derivation needed |
| `turnover_24h` | `tickers.turnover24h` | USD notional directly |
| `open_interest` | `tickers.openInterest` | contract qty |
| `open_interest_notional` | derived: `openInterest * markPrice` | API has no notional OI field |
| `price_change_pct` | `tickers.price24hPcnt` | **already a decimal ratio** (`-0.00221` = -0.221%), confirmed by cross-check: `(80812.6 vs open 80176.9)` direction matches sign, magnitude consistent with a ratio not a %; no /100 needed |
| `funding_rate` | `tickers.fundingRate` | already decimal ratio (`0.0001` = 0.01%/interval) |
| timestamps | `ts` fields | **Unix milliseconds as JSON string** everywhere (tickers `ts`, orderbook `ts`, fills `ts`, candle `ts`, funding `fundingRateTimestamp`) — convert via `Utc.timestamp_millis_opt(ms)` |
| `Kline.volume` / `Kline.turnover` | candle array indices 5 / 6 | base / quote directly, no derivation |
| price/qty scale | `instruments.pricePrecision` / `quantityPrecision` | **integer decimal-place counts directly** (unlike Bybit's `tick_size`-derived scale) — simpler: `price_scale = pricePrecision.parse::<i32>()`, no `Decimal::scale()` dance needed |

## WS findings (UTA generation, `/docs/uta/websocket/public/*`)

Confirmed via live docs pages (base URL and ping/pong **not yet confirmed** — see Unknowns table):

| Channel (topic) | Subscribe `topic` | Push shape |
|---|---|---|
| Ticker | `"ticker"` | `{action, arg, ts, data:[{lastPrice, bid1Price, ask1Price, volume24h, turnover24h, price24hPcnt, indexPrice, markPrice, fundingRate, openInterest, ...}]}` — all `String` except `ts` |
| Order book | `"books"` (full, snapshot+update w/ `seq`/`pseq` resync), or `"books1"`/`"books5"`/`"books50"` (always full snapshot, simplest to integrate first) | `{action, arg, ts, data:[{a:[[px,qty]], b:[[px,qty]], seq, pseq, maxDepth, ts}]}` |
| Public trades | `"publicTrade"` | `{action, arg, ts, data:[{i (trade id), p (price), v (size), S (side buy/sell), T (ts ms), isRPI}]}` |
| Candlestick | `"candle<interval>"` (per sidebar, not yet fetched) | not yet fetched — needed only if streaming klines is wanted, **not in the requested command list**, so deferred to Phase 1 scoping |
| Funding rate | *(no dedicated channel found)* | funding rate is pushed as a field on the `ticker` channel — `stream_funding_rate` can derive from the ticker stream rather than a separate subscription |

Subscribe envelope: `{"op":"subscribe","args":[{"instType":"usdt-futures","topic":"<topic>","symbol":"BTCUSDT"}]}`.

`instType` for this scope is always `"usdt-futures"` (lowercase — note this differs in casing from the REST `category=USDT-FUTURES`).

## Confirmed answers

- WebSocket: **in scope**, implement `IPerpsStream` for `tickers`/`books`(or `books5`)/`publicTrade`. No dedicated funding-rate channel exists — derive from ticker pushes.
- Category scope: **USDT-FUTURES only**.
- Fees for migration: maker `0.0002`, taker `0.0006` (live-read from instruments endpoint, VIP0 tier — standard, matches Bitget's published default schedule).

## Open items carried into Phase 1

- [OPEN] Exact REST rate limit for `/api/v3/market/*` — start conservative (10 req/s), tune after live testing.
- [OPEN] Candlestick WS channel shape — not needed; no command in the requested list streams klines (REST `candles` covers `volatility`/kline-dependent commands fine). WS scope is `ticker` + `books5` (or `books` with resync) + `publicTrade` only.
- [OPEN] `"pong"` reply format for the WS heartbeat was not observed in the probe window (6s) — confirm during Phase 2 implementation with a longer-lived connection; worst case, rely on TCP-level keepalive / reconnect-on-close rather than strict pong validation.

## Live WS probe confirmation (2026-10-27)

`wss://ws.bitget.com/v3/ws/public` subscribed to `ticker`+`books5`+`publicTrade` for `BTCUSDT` (`instType:"usdt-futures"`) and received live `snapshot` pushes for all three within 2 seconds — data and shapes match the docs pages exactly. `wss://ws.bitget.com/v2/ws/public` rejects the same subscribe payload with `{"event":"error","code":30001,"msg":"...doesn't exist"}` — confirms v2 is the old (non-UTA) generation and must not be used.
