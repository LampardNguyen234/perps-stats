# Phase 1 — Overview: Bitget Integration

## Scope

- **New crate module**: `crates/perps-exchanges/src/bitget/{mod,types,conversions,client,ws_types,ws_client}.rs`
- **`perps-exchanges/src/factory.rs`**: add `bitget` to `exchange_names()`, `all_exchanges()`, `get_exchange()` — guaranteed/sync-init exchange (no async init needed, matching `bybit`/`hibachi`, not `aster`/`binance`/`kucoin`'s async pattern)
- **`perps-database`**: one migration seeding `exchanges` with `bitget` fees
- **No changes to**: `perps-core` (trait/type surface is already sufficient), `perps-aggregator`, `src/commands/*` (all target commands are factory-driven)
- **`symbol_aliases.toml`**: no entries needed — Bitget's `BTCUSDT` naming matches the project's global-symbol-plus-`USDT`-suffix convention already used by `bybit`

## Trait scope

Entirely client-specific. No `IPerps`/`IPerpsStream` signature changes — Bitget maps cleanly onto both existing traits.

## Closest existing analogues

- **REST client structure + sync `new()` + `SymbolsCache` + rate limiter**: `crates/perps-exchanges/src/bybit/client.rs` — same shape of linear-perpetual CEX, same single-`category`-query style
- **WS gating behind `DATABASE_URL`+`ENABLE_ORDERBOOK_STREAMING`, `WsOrderbookManager`/`FullOrderbookAdapter` wiring**: `crates/perps-exchanges/src/gravity/client.rs` + `crates/perps-exchanges/src/gravity/ws_client.rs` — Gravity's WS only drives `stream_orderbooks` via `FullOrderbookAdapter` (always-snapshot adapter), which is exactly Bitget's `books5` shape (always a full snapshot, no `seq`/`pseq` resync needed)
- **Fuller WS client with ticker+trade+orderbook dispatch**: `crates/perps-exchanges/src/standx/ws_client.rs` — reference for message-dispatch-by-topic structure and reconnect loop
- **Multi-exchange CLI fan-out** (already works unmodified): `src/commands/liquidity.rs`, `src/commands/top_markets.rs`

## Architectural decisions

### REST client shape
- Single `get<T>(endpoint)` helper like `bybit::client::get`, parsing Bitget's `{code, msg, requestTime, data}` envelope (`code != "00000"` → error), analogous to `BybitResponse<T>` unwrap pattern.
- `category=USDT-FUTURES` hardcoded as a query param on every call (scope decision confirmed in Phase 0).
- `/api/v3/market/tickers` (no `symbol` param) returns **all** tickers in one call for `get_all_tickers()`/`get_all_market_stats()` — cheapest fan-out of any exchange integrated so far (1 call total, not N).
- `get_market_stats`/`get_ticker` share the same `tickers` endpoint; add a short-TTL (5s) response cache per house style (`docs/new_exchange_requirements.md` §1.5) since `start`'s batch cycle calls both ticker and liquidity paths close together.

### Symbol mapping
- `parse_symbol`: uppercase, strip known suffixes (`USDT`, `USDC`) for idempotency, then append `USDT` — identical logic to `bybit::client::parse_symbol`, no alias resolution needed (no entries exist or are needed in `symbol_aliases.toml` for Bitget).
- `normalize_symbol`: strip `USDT`/`USDC` suffix — inverse of the above.
- `is_supported`: delegate to `get_markets()`, compare global symbols directly (per requirements-doc §1.3) — no separate HTTP call.
- Symbol cache stores exchange-format (`self.parse_symbol(&m.symbol)`), same convention as `bybit`.

### Rate limiting & caching
- No official published number found (Phase 0 `[OPEN]`). Start with `RateLimiter::per_second(10)` (conservative — add a named `RateLimiter::bitget()` constructor in `perps-core/src/rate_limiter.rs` rather than inlining, matching every other exchange's pattern). Revisit after live batch testing in Phase 3 (Testing) if 429s appear or if throughput is too slow for `start`'s report interval.
- 5s TTL response cache on the raw `get<T>` call, keyed by full URL — covers the ticker-endpoint reuse case above; no other endpoint is called twice per batch cycle.

### Field mapping (from Phase 0 findings — no re-derivation needed)
- `volume_24h`/`turnover_24h`/`open_interest`/`price_change_pct`/`funding_rate` map **directly** from `tickers` response fields, no scaling/derivation except `open_interest_notional = open_interest * mark_price` (API has no notional OI field).
- All `ts` fields are Unix-millisecond **strings** → `Utc.timestamp_millis_opt(ms.parse()?)`.
- `Market.price_scale`/`quantity_scale` come directly from `instruments.pricePrecision`/`quantityPrecision` as parsed integers — no `Decimal::scale()` derivation needed (simpler than Bybit).
- Candle array layout is positional: `[ts, open, high, low, close, volume_base, turnover_quote]` (index-based deserialization, not a struct — use a `Vec<String>` or tuple with explicit index comments).

### Orderbook
- Single-resolution exchange → `MultiResolutionOrderbook::from_single(...)`, same as Bybit. Bids/asks already come pre-sorted from the API (`b` descending, `a` ascending per the live sample) — still defensively `sort_by` per house style, and depth-clamp to Bitget's documented range `[1, 1000]` as the REST query `limit`.

### WebSocket (`IPerpsStream`)
- New module `bitget/ws_client.rs` + `ws_types.rs`. Connect to `wss://ws.bitget.com/v3/ws/public` (live-confirmed in Phase 0 — **not** the legacy `v2` URL, which rejects the UTA topic format).
- Subscribe envelope: `{"op":"subscribe","args":[{"instType":"usdt-futures","topic":"<ticker|books5|publicTrade>","symbol":"<SYM>"}]}`.
- `stream_tickers` → `topic:"ticker"`, `stream_trades` → `topic:"publicTrade"`, `stream_orderbooks` → `topic:"books5"` (always-snapshot, avoids implementing `seq`/`pseq` incremental resync logic that `books`/`books50` would require — acceptable because `books5`'s 5-level depth is what `liquidity`/`liq-dist`'s bps-depth calculations need anyway, same tradeoff Hibachi's granularity-limiting already established as acceptable).
- No dedicated funding-rate WS channel exists — `stream_funding_rate` is **not part of the `IPerpsStream` trait** (confirmed: the trait only defines `stream_tickers`/`stream_trades`/`stream_orderbooks`/`stream_multi`), so this is a non-issue; funding rate stays REST-only via the batch cycle, consistent with every non-Binance exchange today.
- `stream_multi` dispatches to the above three per `StreamConfig.data_types`, matching the trait's existing multi-dispatch contract (see Gravity's `stream_multi` for the delegation pattern).
- Ping: send a plain-text `"ping"` frame every 20s (`ConnectionConfig::default()`'s `ping_interval`); Phase 0's probe didn't observe a `"pong"` reply in a 6s window, so treat connection liveness via `on_close`/reconnect rather than strict pong validation — reconnect-on-close with the existing `ConnectionConfig::default()` backoff (5s delay, 10 max attempts) is sufficient and matches the trait-level `ConnectionConfig` already defined in `perps-core::streaming`.
- Orderbook streaming integration: gate behind `DATABASE_URL` + `ENABLE_ORDERBOOK_STREAMING=true` env vars, wire via `WsOrderbookManager::new(Arc::new(FullOrderbookAdapter(Arc::new(BitgetWsClient::new()))))` — identical to Gravity's wiring in `crates/perps-exchanges/src/gravity/client.rs:46-56`. This makes `get_orderbook()` prefer the live WS-maintained book when the manager is present, REST otherwise — no behavior change required in `src/commands/liquidity.rs`/`orderbook.rs`.

### Risks
- **Rate-limit unknown**: mitigated by conservative `per_second(10)` default; `get_all_tickers`/`get_all_market_stats` is 1 call regardless of symbol count, so batch-cycle risk is low even at a conservative limit.
- **WS pong format unconfirmed**: mitigated by reconnect-on-close rather than relying on pong timeout detection; revisit if Phase 2 implementation surfaces silent-drop behavior.
- **`books5` fixed at 5 levels**: acceptable for 1/2.5/5/10/20 bps liquidity-depth calc only if the book is deep enough within 5 levels at those spreads for the target symbols — needs a real check against a thin-liquidity symbol during Phase 3 testing; fallback is `books` (full, with resync) if `books5` proves too shallow.
- **Field-casing drift between REST and WS**: WS `ticker` push is all-`String`-typed per docs; REST `tickers` is a documented mix (`ts` number-ish, rest strings) — use the project's existing string-or-number-tolerant decimal/timestamp parsing helpers consistently across both, don't assume one generation's typing holds for the other.

## CLI impact

None — zero `src/commands/` changes required. All target commands (`ticker`, `market`, `markets`, `liquidity`, `liq-dist`, `stats`, `funding-history`, `top-markets`, `start`) resolve exchanges via `perps_exchanges::get_exchange`/`factory::all_exchanges`, already dynamic.

## Test impact

- Unit tests in `bitget/conversions.rs`: symbol parse/normalize round-trip, volume/turnover pass-through (not derived — still assert explicitly per house style), OI-notional derivation, price-change/funding-rate ratio assertions, candle positional-array mapping, orderbook sort/no-crossed-book.
- Integration tests in `crates/perps-exchanges/tests/bitget_integration_tests.rs`: one test per `IPerps` method against the live API, graceful-degradation on unavailability, non-zero-value assertions on key numeric fields (per retro-informed pitfall #21).
- Factory tests in `factory.rs`: `test_get_exchange_bitget`, case-insensitivity, `test_all_exchanges_includes_bitget`.
- WS: a lightweight live-connect smoke test (connect, subscribe, assert at least one message of each topic arrives within a timeout) rather than exhaustive protocol tests — consistent with the project's existing WS integration-test depth (e.g., Standx).

## Incremental implementation phases

1. **Phase 1 — REST core** (`get_markets`, `get_market`, `get_ticker`, `get_all_tickers`, `get_orderbook`, symbol mapping, factory registration, DB migration)
2. **Phase 2 — REST extended** (`get_funding_rate`, `get_funding_rate_history`, `get_open_interest`, `get_klines`, `get_recent_trades`, `get_market_stats`, `get_all_market_stats`, response cache, rate limiter preset)
3. **Phase 3 — WebSocket** (`ws_types.rs`, `ws_client.rs`, `IPerpsStream` impl, `WsOrderbookManager`/`FullOrderbookAdapter` wiring, factory gating)
4. **Phase 4 — Tests** (unit + integration + factory tests, CLI manual checklist)

Each phase file follows in `02_phase_<n>_<name>.md`.
