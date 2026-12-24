# Phase 2 — REST Extended

## Goal

Complete the remaining 7 `IPerps` methods so `stats`, `funding-history`, `top-markets`, and `start` work.

## Files to modify

- `crates/perps-exchanges/src/bitget/types.rs` — add `FundingRateData { symbol, funding_rate, funding_rate_interval, ... }` (for `current-fund-rate`), `FundingHistoryEntry { symbol, funding_rate, funding_rate_timestamp }` + wrapper `{ result_list: Vec<FundingHistoryEntry> }`, `OpenInterestData { list: Vec<{symbol, open_interest}>, ts }`, candle type (positional array — `Vec<String>` with index constants, not a struct)
- `crates/perps-exchanges/src/bitget/conversions.rs` — `funding_data_to_funding_rate`, `history_entry_to_funding_rate`, `candle_row_to_kline`, `ticker_data_to_market_stats` (reuses the same `tickers` payload as `get_ticker`)
- `crates/perps-exchanges/src/bitget/client.rs` — implement:
  - `get_funding_rate` → `GET /api/v3/market/current-fund-rate?symbol=X` (or derive from `tickers.fundingRate` directly — **prefer deriving from `tickers`** to save a call and reuse the cache, since `current-fund-rate`'s only extra field vs. `tickers` is `fundingRateInterval`, which `FundingRate` likely needs — confirm against `perps_core::types::FundingRate`'s fields before deciding; if `interval` isn't a required field, skip the dedicated endpoint entirely)
  - `get_funding_rate_history` → `GET /api/v3/market/history-fund-rate?symbol=X&limit=min(limit,100)`, paginate via repeated calls with `limit`/implicit time-ordering if the caller's `start_time`/`end_time`/`limit` window exceeds one page (check whether the endpoint accepts `startTime`/`endTime` params — not yet confirmed live, verify during implementation; if absent, filter client-side after fetching up to the max available history)
  - `get_open_interest` → `GET /api/v3/market/open-interest?symbol=X`, `open_interest_notional = qty * mark_price` (mark price pulled from a concurrent `get_ticker` call via `tokio::try_join!`, OR simplify to reuse `tickers.openInterest` + `tickers.markPrice` directly and **drop the separate endpoint entirely** — same reasoning as funding rate, confirm during implementation which is cheaper/sufficient)
  - `get_klines` → `GET /api/v3/market/candles?interval=X&startTime&endTime&limit` (`<=90` days) falling back to `/api/v3/market/history-candles` (`limit<=100`) when `start_time` is >90 days old — interval mapping: project intervals `[1m,5m,15m,30m,1h,4h,1d,1w]` → Bitget enums `[1m,5m,15m,30m,1H,4H,1D,?]`; **`1w` has no Bitget enum** (confirmed enum list: `1m,3m,5m,15m,30m,1H,4H,6H,12H,1D`) — reject unsupported intervals with a clear error, matching Gravity's interval-validation pattern
  - `get_recent_trades` → `GET /api/v3/market/fills?symbol=X&limit=N`
  - `get_market_stats` → reuse `get_ticker`'s underlying call, map into `MarketStats`
  - `get_all_market_stats` → reuse `get_all_tickers`'s underlying call (1 API call for all symbols)
- Add response cache: `response_cache: Arc<RwLock<HashMap<String, (Instant, String)>>>` field on `BitgetClient`, 5s TTL, keyed by full request URL, wrapping the Phase 1 `get<T>` helper's raw-fetch step (per `docs/new_exchange_requirements.md` §1.5 pattern) — justified because `get_ticker`+`get_market_stats`+`get_all_market_stats` all hit the same `tickers` endpoint within one batch cycle

## Key decisions

- Prefer deriving `funding_rate`/`open_interest` data from the already-fetched `tickers` payload over calling `current-fund-rate`/`open-interest` separately, **unless** `FundingRate`/`OpenInterest` domain types require a field only the dedicated endpoint provides (e.g., `funding_interval_hours`) — this is a concrete Phase 2 implementation decision, not deferred further, since it changes whether 2 extra endpoints are used at all.
- `get_klines`/interval mapping must explicitly reject `1w` (and any other unsupported interval) with `anyhow::bail!` rather than silently falling back — matches the "Known Limitations" documentation pattern used for Gravity's interval validation.
- `get_funding_rate_history`'s date-range support is unconfirmed (no live test of `startTime`/`endTime` params yet) — verify via a live curl at the start of this phase's implementation (not deferred to Phase 4 testing), since it changes the method's control flow (server-side filtering vs. client-side truncation).

## Dependencies

Requires Phase 1 (`BitgetClient` struct, `get<T>` helper, symbol mapping) to exist.

## Definition of done

- `cargo check -p perps-exchanges` clean
- `cargo run -- stats --exchange bitget --symbols BTC` (or equivalent; confirm actual `stats` CLI invocation shape — it's DB-backed per `src/commands/stats.rs`, so this really validates via `start` writing data that `stats` then reads, not a direct live call)
- `cargo run -- funding-history --exchange bitget --symbol BTC --range 7d` returns real entries
- `cargo run -- top-markets --exchange bitget --limit 10` ranks real markets
- `cargo run -- start --exchanges bitget --symbols BTC,ETH --report-interval 30` runs a few cycles with no repeated rate-limit warnings and stores via `store_tickers_with_exchange`/`store_liquidity_depth`
