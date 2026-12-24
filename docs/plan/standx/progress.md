# Progress Log - standx

## Phase 1 - REST Client
- Status: [x] Done
- Notes: Live API responses (`https://perps.standx.com/api/*`) differ meaningfully from the
  plan's docs-derived samples - re-derived `types.rs`/`conversions.rs` against real traffic
  instead of the original `02_phase_1_rest_client.md` samples. Key deviations:
  - `query_symbol_market` already includes `open_interest_notional`, `price_change_pct`,
    `volume_quote_24h` (turnover) and `price_change` directly - the planned 3-endpoint merge
    (`query_symbol_market` + `query_depth_book` + `query_market_overview`) collapsed to
    2 endpoints (`query_symbol_market` + `query_depth_book`, the latter only for top-of-book
    qty). `query_market_overview` is now used only for the symbol list (`get_markets`/
    `get_all_tickers`/`get_all_market_stats`), not for per-symbol field merging.
  - Numeric fields are inconsistently encoded as JSON strings or native numbers, sometimes
    within the same endpoint (`query_symbol_market`'s `last_price` is a string, `price_change`
    is a number). Added `de_decimal` (accepts both) instead of a per-endpoint string/float split.
  - `[OPEN]` `price_change_pct` scale - resolved: live cross-check confirms it is a
    **percentage** (e.g. `0.0621` = 0.0621%), not a ratio. Divide by 100 in conversions.
  - `[OPEN]` `funding_interval` - resolved: `query_funding_rates` history lands exactly on
    the hour for every symbol; hardcoded to 1 hour.
  - `[OPEN]` symbol count - resolved: 13 live symbols (BTC, ETH, SOL, HYPE, BNB, MU, SPCX,
    ZEC, UNI, XAG, CL, XAU, TSLA), not the docs' 4-symbol reference set. `get_markets()`
    already derives the list from `query_market_overview` dynamically, so no code change
    was needed - only the Phase 0/1 assumption text was wrong.
  - `query_funding_rates` requires `start_time`/`end_time` as **mandatory** query params (ms) -
    confirmed via a live 400 ("missing field `start_time`") - `get_funding_rate_history`
    defaults to a 24h window when the caller passes `None`.
  - `query_symbol_info`'s response array includes `funding_rate_cap` - wired into
    `FundingRate.funding_rate_cap_floor` instead of leaving it a placeholder default.
  - Commodity fee schedule confirmed identical to crypto (`XAU-USD`: maker 0.0001 / taker
    0.0004, same as `BTC-USD`) - live-verified via `query_symbol_info`.
- Verified: `cargo check -p perps-exchanges` clean; live smoke run of all 12 `IPerps` methods
  for both `BTC` and `XAU` via a throwaway example (deleted after verification) against the
  real API - every field populated with real, non-zero data where expected.

## Phase 2 - WebSocket Streaming
- Status: [x] Done
- Notes: Captured live frames for all three channels (`price`, `depth_book`, `public_trade`)
  via a short-lived Python `websockets` script before finalizing `types.rs`. One real
  deviation from the plan: `public_trade`'s WS shape is **not** parallel to the REST
  `query_recent_trades` shape as assumed - it has an integer `id`, `side: "buy"|"sell"`
  (not `is_buyer_taker: bool`), and `time` as unix milliseconds (not RFC3339). Modeled as its
  own `PublicTradeData` struct in `ws_client.rs`, separate from `types::RecentTrade`.
  `price`/`depth_book` frame shapes matched the plan's docs samples exactly.
- `FullOrderbookAdapter` wiring in `client.rs` mirrors Gravity exactly; no
  `ws_orderbook_manager.rs` exchange-match entry needed (falls through to
  `OrderbookManagerConfig::default()`), as planned.
- Verified: live smoke run of `stream_tickers`/`stream_trades`/`stream_orderbooks` against
  the real WS endpoint (temporary example, deleted after verification) - real frames
  received and converted correctly for all three. Also verified end-to-end through the real
  CLI: `.env`'s `DATABASE_URL`+`ENABLE_ORDERBOOK_STREAMING=true` caused `StandxClient::new()`
  to construct the `WsOrderbookManager`, and `liquidity --exchange standx` returned real
  non-zero depth immediately (WS path, not REST fallback).

## Phase 3 - Factory & Database Registration
- Status: [x] Done
- Notes: `migrations/11_add_standx_exchange.sql` uses the live-confirmed fee values
  (0.0001 / 0.0004) directly - no `[OPEN]` left in the migration comment.
  `cargo run -- db migrate` against a real Postgres was **not** run in this session (no local
  Postgres reachable - Docker daemon not running in this sandbox); flagged as a gap below.
- Verified: `cargo test --lib factory` (22/22 pass, including the 3 new StandX factory
  tests); `cargo build --release` succeeds; real CLI (`ticker`, `market`, `liquidity`,
  `markets`) all return live data end-to-end for `standx`.

## Phase 4 - Testing
- Status: [x] Done (with one gap - see below)
- Notes: All live-verification steps from `02_phase_4_testing.md` were completed during
  Phase 1/2 implementation rather than as a separate pass, since network access was
  available in this session (originally assumed unavailable when the plan was written).
- Gap: `cargo run -- db migrate` / `start --exchanges standx` / `serve` + DB-backed
  endpoints were not run against a real Postgres instance - this sandbox has no running
  Docker daemon. The migration SQL follows the exact pattern of every prior
  `NN_add_<exchange>.sql` file and should be run by the user against a real DB before
  merging.
