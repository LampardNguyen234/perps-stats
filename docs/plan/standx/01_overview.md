# Phase 1 - Architecture & Planning: StandX Exchange Integration

## Scope

- **`perps-exchanges`**: new `crates/perps-exchanges/src/standx/` module (`mod.rs`, `client.rs`, `types.rs`, `conversions.rs`, `ws_types.rs`, `ws_client.rs`), `lib.rs` module/re-export, complete `factory.rs` registration, and serde_json's `arbitrary_precision` feature for exact native-number decoding.
- **`perps-core`**: no changes. `IPerpsStream`, `FullOrderbookAdapter`, `WsOrderbookManager`, `OrderbookManagerConfig::default()` already support StandX's full-snapshot orderbook shape (proven by Gravity).
- **`perps-database`**: one migration inserting the `standx` row into `exchanges`.
- **`src/` (CLI/binary)**: add StandX to the hardcoded WS validation/construction matches in `src/commands/stream.rs` and `src/commands/start.rs`.
- **`symbol_aliases.toml`**: no changes.
- **root config**: append `standx` to `exchanges.txt` and add live-listed `UNI` to `symbols.txt`.

## Reference implementations to follow

- **REST client shape**: `crates/perps-exchanges/src/hibachi/client.rs` (full REST + cache + rate-limit client). StandX has a dynamic market set, one quote asset, and no multi-granularity orderbook.
- **WS orderbook (full-snapshot) shape**: `crates/perps-exchanges/src/gravity/ws_client.rs` + `crates/perps-exchanges/src/gravity/client.rs:41-70` - this is the *exact* architectural analogue for `depth_book`. `FullOrderbookAdapter(Arc::new(StandxWsClient::new()))`, `WsOrderbookConfig { staleness_threshold, wait_timeout, reconnect_delay, ..Default::default() }` (no `with_delta`, no `tolerate_snapshot_seam` - those exist only for delta-chain exchanges like Nado/Binance).
- **WS multi-channel (ticker + trade + orderbook) shape**: `crates/perps-exchanges/src/bybit/ws_client.rs` or `crates/perps-exchanges/src/aster/ws_client.rs` - both dispatch multiple data types off one socket by a message-type/channel discriminant, exactly StandX's `{"channel": ..., "data": ...}` envelope shape.
- **`ws_orderbook_manager.rs` exchange-name match** (`crates/perps-core/src/ws_orderbook_manager.rs:176-181`): StandX does **not** need an entry here - that match only exists to opt delta-chain exchanges into non-default `OrderbookManagerConfig` variants (Binance/Aster's strict continuity, Nado's snapshot-seam tolerance). Full-snapshot exchanges fall through to `_ => OrderbookManagerConfig::default()`, same as Gravity today.

## Key architectural decisions

- **Ticker/MarketStats assembly**: the live `query_symbol_market` response now has nearly every ticker/stat field. Combine calls selectively:
  - `query_symbol_market` → last/mark/index prices, 24h high/low/open/change, base and quote volume, OI and OI notional, funding, and timestamp; its spread/bid1/ask1 are fallbacks only
  - `query_depth_book` → paired top-of-book bid/ask price and quantity. Taking both from the same sorted snapshot avoids associating a quantity with a stale spread price from the concurrent market call.
  - `query_market_overview` → dynamic symbol discovery and an all-market merge source. Fetch once for `get_all_*`, never once per symbol.
  - With 13 live symbols, worst-case `get_all_tickers()` costs `1 + 13 + 13 = 27` requests and spans more than one limiter window. `get_all_market_stats()` does not fetch depth because `MarketStats` has no top-of-book fields.
  - `[ASSUMPTION - revisit if wrong]` A 3-5s response cache (per §1.5 of the requirements doc) is added regardless, since `get_ticker` + `get_all_tickers` called back-to-back in the same batch cycle would otherwise double this cost for no reason.
- **`get_markets()`**: discover symbols from `query_market_overview`, then fetch `query_symbol_info` for each symbol to populate all required `Market` fields and filter by `status == "trading"`. `get_market()` fetches the one symbol-info record with an empty-array guard.
- **Orderbook (`get_orderbook`)**: single-resolution, `query_depth_book` → `MultiResolutionOrderbook::from_single`. StandX explicitly warns level ordering "is not guaranteed" - sort bids descending / asks ascending unconditionally, never trust wire order (this applies to both REST and WS paths, and to the WS client's `parse_*` fn specifically).
- **WS client structure**: one `StandxWsClient` implementing `IPerpsStream` fully. A shared internal `connect_and_subscribe(symbols, data_types)` opens exactly one socket, sends one subscription per requested `(channel, symbol)`, and dispatches by `channel`. Individual stream methods call it with one data type; `stream_multi` calls it once with the requested supported types. Reject `FundingRate` and `Kline` explicitly.
- **Symbol parsing**: `standx_parse_symbol("BTC") → "BTC-USD"`, `standx_normalize_symbol("BTC-USD") → "BTC"`, free functions in `conversions.rs`, idempotent (strip `-USD` before appending), shared between REST and WS per the retro warning.
- **Kline interval mapping**: explicit whitelist match (`"1m"→"1"`, `"5m"→"5"`, `"15m"→"15"`, `"1h"→"60"`, `"1d"→"1D"`, `"1w"→"1W"`), `bail!` with a clear message for anything else (`30m`, `4h`) rather than silently approximating - StandX's resolution enum has no matching bucket for those.
- **Rate limiting**: construct `RateLimiter::new(vec![RateLimit::per_second(20)])` in the client, matching the documented 20-request account burst while remaining below the approximately 22 req/s sustained and 50 req/s IP limits.
- **Response cache**: 5s TTL keyed by path plus the complete sorted query string, following the `HashMap<String, (Instant, String)>` pattern in the requirements doc §1.5. Time ranges and countback values must be part of the key.
- **Error handling / retry**: standard `execute_with_retry` + `anyhow::Context`, no `unwrap()`.

## Risks

- **Mixed numeric encodings** - live responses disagree with the docs and even mix strings/numbers within one object. Mitigate with a reusable exact string-or-number decimal type and fixtures for both encodings.
- **Market growth / request fan-out** - the documented four-market reference is stale. Discover dynamically, cache responses, throttle at 20 req/s, and keep market-stats requests free of unnecessary depth calls.
- **WS envelope shape drift from docs** - `depth_book`'s exact `seq`/ordering behavior must be captured live. Skip acknowledgements and unknown channels, but surface malformed payloads for recognized channels as stream errors so schema drift does not become silent data loss.
- **Crossed/unsorted book** - StandX explicitly documents unordered levels; sort unconditionally in `conversions.rs`, never rely on wire order, in both REST and WS paths.
- **Market-list drift** - never reject against a hardcoded set. `is_supported` checks the dynamically discovered/cached market set before making per-symbol requests.

## Test impact

- Unit tests in `crates/perps-exchanges/src/standx/conversions.rs`: string/number exact decimal decoding, symbol round-trip/idempotency, volume-vs-turnover, OI-notional, percentage-to-ratio conversion, direct/fallback absolute change, funding caps, orderbook sort + no-crossed-book, kline column-length validation and turnover derivation, interval whitelist rejection.
- Integration tests in `crates/perps-exchanges/tests/standx_integration_tests.rs`: one test per `IPerps` method against the live API. Use `BTC`, `XAU`, and one dynamically discovered non-original market such as `SOL` to cover crypto, commodity, and market-growth behavior; do not assert an exact market count.
- Factory tests in `factory.rs`: `test_get_exchange_standx`, `test_exchange_names_includes_standx`, `test_all_exchanges_includes_standx`.
- Live WS smoke test (manual, like the Nado diagnostic run): `DATABASE_URL=... ENABLE_ORDERBOOK_STREAMING=true cargo run --release -- start --exchanges standx --symbols-file symbols.txt`, confirm prewarming and snapshots flow with no reconnect storm.

## Implementation phases

1. `02_phase_1_rest_client.md` - module scaffold, `types.rs`, `conversions.rs` (symbol mapping + all field conversions), `client.rs` REST implementation of all 13 `IPerps` data/support methods.
2. `02_phase_2_ws_streaming.md` - `ws_client.rs` (`IPerpsStream` impl: tickers, trades, orderbooks, multi), manager wiring, and `prewarm_streams`.
3. `02_phase_3_factory_db_registration.md` - crate export, complete factory and CLI WS registration, DB migration, root config updates.
4. `02_phase_4_testing.md` - unit/integration tests, full CLI checklist, remaining live WS schema capture, and live manager smoke test.

Each phase file below has its own Definition of Done; implement and verify (`cargo check` / targeted `cargo test`) one at a time before moving to the next, per the `/plan` Phase 2 rules.
