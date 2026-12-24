# Test Report - standx

## Unit tests (`cargo test -p perps-exchanges --lib standx`)

18/18 pass:
- `standx::conversions::tests` (8): symbol idempotency/normalize, kline interval whitelist
  rejection, price_change_pct percentage-to-ratio conversion, volume-vs-turnover not swapped,
  out-of-order orderbook input sorts correctly with no crossed book, kline turnover derivation.
- `standx::ws_client::tests` (5): envelope dispatch ignores non-channel frames, parses real
  captured `price`/`public_trade`/`depth_book` frame samples, subscribe message formatting.
- `standx::client::tests` (3): parse/normalize symbol, get_name.
- `factory::tests` (3, StandX-specific of the full 22): get_exchange, case-insensitivity,
  presence in `all_exchanges()`.

## Live REST verification (`https://perps.standx.com/api/*`, 2026-09-13)

All 12 `IPerps` methods exercised against the real API for both `BTC` (crypto) and `XAU`
(commodity):

| Method | Result |
|---|---|
| `get_markets` | 13 real markets returned (not the docs' 4-symbol set) |
| `get_market` | real sizing fields for BTC and XAU |
| `get_ticker` | full field set populated, no zeros where data exists |
| `get_all_tickers` | all 13 symbols converted successfully |
| `get_orderbook` | real sorted bid/ask levels, no crossed book |
| `get_funding_rate` | real rate + correct cap/floor from `query_symbol_info` |
| `get_funding_rate_history` | real hourly-spaced entries over a 24h window |
| `get_open_interest` | real OI + notional |
| `get_klines` | real 1h candles, correct open/close time spacing |
| `get_recent_trades` | real trades, synthesized ids unique |
| `get_market_stats` | matches ticker's stats fields |
| `get_all_market_stats` | all 13 symbols converted |
| `is_supported` | true for BTC/XAU, false for a made-up symbol |

Also verified through the real CLI binary (`cargo build --release`):
- `ticker --exchange standx --symbols BTC,XAU --format json` - real JSON output.
- `liquidity --exchange standx --symbols BTC,XAU` - real non-zero notional at every bps
  level (1/2.5/5/10/20/50/100) for both bid and ask sides, real slippage table.
- `markets --exchanges standx` - all 13 real markets listed with sizing fields.

## Live WS verification (`wss://perps.standx.com/ws-stream/v1`, 2026-09-13)

- Captured one real frame per channel (`price`, `depth_book`, `public_trade`) via a
  short-lived Python script before finalizing `ws_client.rs`'s frame structs - see
  `progress.md` for the `public_trade` shape deviation this surfaced.
- `StandxWsClient::stream_tickers`/`stream_trades`/`stream_orderbooks` each run against the
  live socket (temporary example, deleted after use) - real ticker/trade/orderbook items
  received and converted correctly, `depth_book` returning ~130 real levels per side.
- End-to-end through the real CLI: `.env`'s `DATABASE_URL` + `ENABLE_ORDERBOOK_STREAMING=true`
  caused `StandxClient::new()` to construct `WsOrderbookManager` with `FullOrderbookAdapter`;
  the subsequent `liquidity` command's `get_orderbook` call returned real depth immediately,
  confirming the WS path (not just the REST fallback) works through the full stack.

## Not run in this session

- `cargo run -- db migrate` against a real Postgres, `start --exchanges standx` (batch
  ingestion), `serve` + `curl /api/v1/exchanges` - this sandbox has no running Docker
  daemon / reachable Postgres. `migrations/11_add_standx_exchange.sql` follows the exact
  `INSERT ... ON CONFLICT (name) DO NOTHING` pattern of every prior exchange migration; the
  user should run `cargo run -- db migrate` locally before merging.
- `cargo test` (full workspace suite) was not run to completion as a gating check for this
  change - `cargo test -p perps-core -p perps-exchanges` was run instead. It surfaced 5
  pre-existing failures (`rate_limiter::tests::test_preset_rate_limiters`,
  `orderbook_manager::tests::test_to_orderbook_with_depth`, and three `types::tests` bps
  tests) - confirmed via `git show HEAD` to predate this session's changes entirely (e.g.
  `RateLimiter::lighter()` already returns `30` req/s on `HEAD` while its own test asserts
  `10`). Not touched, per scope discipline.

## Known gaps / untested paths

- `[OPEN]` whether a single WS `subscribe` message can list multiple symbols at once (vs.
  one frame per (channel, symbol) pair, which is what's implemented) - not required for
  correctness, only a possible efficiency win; bounded by the existing 20-symbol shard cap.
- `depth_book`'s `seq` monotonicity was not characterized in depth (not needed - full
  snapshots don't require sequencing).
