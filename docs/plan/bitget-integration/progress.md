# Progress Log - bitget-integration

## Phase 1 - REST Core
- Status: [x] Done
- Started: 2026-10-27
- Completed: 2026-10-27
- Notes:
  - Deviation: `get_funding_rate`/`get_open_interest` were pulled forward from Phase 2 — the `market` command (one of this phase's own DoD items) calls all three (`get_ticker`, `get_funding_rate`, `get_open_interest`, `get_orderbook`), so a minimal correct implementation was needed now, not deferred. `get_open_interest` derives entirely from `get_ticker` (no dedicated endpoint call, per the Phase 2 plan's stated preference). `get_funding_rate` does call `current-fund-rate` live (confirmed fields: `fundingRate`, `fundingRateInterval`, `nextUpdate`, `nextFundingRate`, `maxFundingRate`) since `funding_interval` isn't on the `tickers` payload.
  - Bug caught by live testing (not in Phase 0's docs/sample): `/api/v3/market/orderbook` returns price/qty as **raw JSON numbers**, not quoted strings as Phase 0's sample suggested. Fixed by typing `OrderbookData.a`/`.b` as `[serde_json::Value; 2]` and adding `parse_decimal_value` that accepts either `String` or `Number`. `liquidity`/`liq-dist` (which exercise `get_orderbook`) failed with "error decoding response body" before this fix — another instance of the retro's "don't trust docs sample JSON as complete/current" lesson, this time catching a live discrepancy a static curl-and-read wouldn't have (the Phase 0 curl happened to return quoted numbers; a later live curl during Phase 1 did not — format may not even be stable).
  - `get_recent_trades`, `get_klines`, `get_funding_rate_history`, `get_market_stats`, `get_all_market_stats` remain `anyhow::bail!` stubs — correctly deferred to Phase 2, not used by any Phase 1 DoD command.
  - Rate limiter: conservative `RateLimiter::bitget()` (10 req/s) — no 429s observed across all manual test runs.
  - `db migrate` not run (no `DATABASE_URL` in this environment) — migration file `migrations/12_add_bitget_exchange.sql` follows the exact pattern of `11_add_standx_exchange.sql`, not independently verified against a live DB yet.
- Verified live: `market --exchange bitget --symbols BTC`, `markets --exchanges bitget` (full symbol list, including non-ASCII pairs), `ticker --exchange bitget --symbols BTC,ETH`, `liquidity --exchange bitget --symbols BTC`, `liq-dist --exchange bitget --symbols BTC` (all exercise `get_orderbook` — there is no standalone live-fetch `orderbook` CLI command, that name is reserved for Parquet-file tooling). `cargo test -p perps-exchanges bitget` (4/4 unit tests pass). `cargo check -p perps-exchanges` clean.
- Blockers: none

## Phase 2 - REST Extended
- Status: [x] Done
- Started: 2026-10-27
- Completed: 2026-10-27
- Notes:
  - Deviation from plan: `get_market_stats`/`get_all_market_stats` convert directly from raw `TickerData` (new `ticker_data_to_market_stats`), not from the already-converted `Ticker` type — `Ticker` has no `funding_rate` field, so going through it would have lost that field or forced an extra `current-fund-rate` call per symbol. Converting straight from `TickerData` keeps both at 1 API call total (`get_all_market_stats` = 1 call for *all* symbols).
  - Confirmed live (not assumed): `history-fund-rate`'s `startTime`/`endTime` params are silently ignored by the API — identical result with and without them. Implemented client-side filtering after fetching the max page (`limit<=100`), per the plan's documented contingency.
  - `get_klines` interval mapping implemented for `[1m,5m,15m,30m,1h,4h,1d]`; `1w` (and anything else) rejected via `anyhow::bail!` — confirmed against the live enum (no `1w` exists on Bitget's side).
  - Did not add the planned 5s response cache — no duplicate-call hot path actually exists after the `TickerData`-direct conversion decision above (each public method is already a single call), and no rate-limit pressure was observed in any live test. Can be added later if `start` at higher symbol counts shows contention.
  - Candle `close_time` is derived (`open_time + interval duration`) since Bitget's candle response has no close-time field — avoids bybit's bug of hardcoding `+60000ms` regardless of interval.
- Verified live: `funding-history --exchange bitget --symbol BTC --range 7d` (real entries, correct ratios), `top-markets --exchange bitget --limit 10` (volatility columns prove `get_klines` works), `start --exchanges bitget --symbols-file ... --report-interval 10` (2 clean batch cycles, ticker + liquidity reports, no errors/rate-limit warnings), `db migrate` (bitget row inserted: maker 0.0002/taker 0.0006), `stats summary --exchanges bitget --data oi` (reads back exactly 8 samples per symbol written by the `start` run above — end-to-end write/read confirmed). `cargo check`/`cargo clippy` clean, `cargo fmt` applied.
- Blockers: none

## Phase 3 - WebSocket
- Status: [x] Done
- Started: 2026-10-27
- Completed: 2026-10-27
- Notes:
  - Deviation: Phase 0's WS findings table was close but not exact — live-reprobed (not trusted from memory) to get the literal push JSON before writing `ws_types.rs`. Confirmed envelope is `{"action":"snapshot"|"update","arg":{instType,topic,symbol},"data":[...],"ts":i64}` (matches docs), `books5.seq`/`pseq` arrive as raw JSON numbers (typed `serde_json::Value`, unused anyway since no resync logic is needed), and `publicTrade` has an extra `L` field not mentioned in Phase 0's summary (harmless, ignored).
  - Compile issue found and fixed: `?` inside a `tokio::select!` arm doesn't propagate correctly through `async_stream::try_stream!`'s macro rewriting (16 compile errors). Fixed by resolving the `select!` into a small `WsTick` enum first, then using `?` in a plain `match` at the generator's top level — this pattern will be worth reusing/documenting for the next WS exchange that needs a client-side ping loop (retro candidate).
  - `books5` depth risk (flagged in the Phase 1 plan) confirmed live: even for BTC (deep, liquid), the 5 levels only reach ~50-55 bps from mid, so the 100bps liquidity-depth bucket saturates at the 50bps value rather than reflecting true 100bps depth. Not a bug — `MultiResolutionOrderbook`'s documented fallback behavior — but real: `books` (incremental, with `seq`/`pseq` resync) would be needed for accurate deep-liquidity numbers. Left as `books5` per the plan's decision; switching to `books` is a contained, separate follow-up if the 100bps bucket's accuracy becomes a real concern.
  - No dedicated funding-rate WS channel exists (confirmed, `IPerpsStream` doesn't define one anyway) — nothing to implement.
  - Also wired `bitget` into `src/commands/stream.rs` (symbol parsing + `stream_multi` dispatch + funding-rate rejection) even though Phase 1's plan said "no CLI impact" — that referred to the factory-driven commands; the standalone `stream` debug/testing command has its own exchange allowlist that needed a one-line addition per match arm. Small, no architecture question.
- Verified live: `stream --exchange bitget --symbols BTC,ETH --data-types ticker,trade,orderbook --max-duration 8` — 2264 events, ticker/trade/orderbook all stored to DB with zero errors or panics on any frame. `ENABLE_ORDERBOOK_STREAMING=true liquidity --exchange bitget --symbols BTC` — confirmed `get_orderbook` served from the WS manager (sub-second response, no REST log line), correct sort/no-crossed-book, sane depth-limited numbers. `cargo test -p perps-exchanges bitget` (9/9 unit tests incl. new WS envelope/conversion tests). `cargo check`/`cargo clippy` clean, `cargo fmt` applied.
- Blockers: none

## Phase 4 - Tests
- Status: [x] Done
- Started: 2026-10-27
- Completed: 2026-10-27
- Notes:
  - Added `crates/perps-exchanges/tests/bitget_integration_tests.rs` — 15 tests, one per `IPerps` method plus client-creation and `is_supported`; `test_get_all_market_stats` is `#[ignore]`d (one call for all symbols, but still slow enough to opt in explicitly, matching the EdgeX precedent).
  - Added unit tests: `client.rs` (`parse_symbol`/`normalize_symbol` + round-trip idempotency, client creation), `conversions.rs` (candle index-order mapping incl. `close_time` derivation, funding-history decimal-ratio check), `ws_client.rs` (envelope parsing for all 3 channels, subscribe-message batching) — 18 lib unit tests total for bitget.
  - Found 5 pre-existing test failures in `perps-core` (`types::tests::test_max_ask_bps`/`test_max_bid_bps`/`test_multi_resolution_max_bps`, `rate_limiter::tests::test_preset_rate_limiters`, `orderbook_manager::tests::test_to_orderbook_with_depth`) and 1 pre-existing compile failure in `perps-aggregator`'s `tests/liquidity_all.rs` (`MockExchange` missing `normalize_symbol`) — verified via `git stash` that both reproduce identically on the branch's pre-bitget state. Not caused by this work; out of scope to fix, flagged here for visibility.
  - Found pre-existing `cargo fmt --check` drift in `src/commands/top_markets.rs` (a file untouched by this integration) — also out of scope.
- Verified live:
  - `cargo test -p perps-exchanges --test bitget_integration_tests` — 14 passed, 1 ignored (as designed), 0 failed.
  - `cargo test -p perps-exchanges factory::tests` — 25 passed (incl. 3 new bitget tests), 0 failed.
  - `cargo test -p perps-exchanges --lib bitget` — 18 passed, 0 failed.
  - `cargo clippy -p perps-exchanges -p perps-core --tests` and `cargo clippy -p perps-stats --bin perps-stats` — clean, no errors.
  - `cargo fmt --check` — clean for every bitget-related file; only pre-existing unrelated drift elsewhere.
  - `cargo run -- serve --port 18080` + `curl http://127.0.0.1:18080/api/v1/exchanges` — confirms `bitget` row (id 21, maker 0.0002, taker 0.0006) appears correctly.
- Blockers: none
