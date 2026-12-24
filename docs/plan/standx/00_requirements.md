# Phase 0 - Requirements: StandX Exchange Integration

## Retro warnings applied

- **Verify documented WS schemas with live frames before finalizing serde structs** (Arcus entry) - StandX's `depth_book` docs promise a `seq` field and "not guaranteed" level ordering; the real frame must be captured with a live-WS check before `ws_types.rs` is finalized, not inferred from the doc's single example.
- **Streaming clients should own pure symbol normalization** - `parse_symbol`/`normalize_symbol` will be free functions in `conversions.rs`, shared by REST client and WS client (same pattern as `gravity_parse_symbol`).
- **A REST API's `data` shape can vary per endpoint** - StandX has at least 4 different per-symbol read endpoints (`query_symbol_info`, `query_symbol_market`, `query_symbol_price`, `query_market_overview`) with 4 different field subsets; each is verified independently below, no assumption of a shared shape.
- **Documented numeric encodings can drift** - a live check on 2026-09-13 showed that fields documented as decimal strings can arrive as JSON numbers. StandX numeric types must accept both encodings and convert through their lexical representation rather than deserialize through `f64`.
- **A vendor's docs site can be Cloudflare-blocked** - not encountered this time; `docs.standx.com` fetched cleanly via `WebFetch`.
- **`FullOrderbookAdapter` + `stream_orderbooks` always receives normalized/canonical symbols** - StandX's WS client must do its own `standx_parse_symbol` internally; no side channel exists to pass exchange-native symbols through `WsOrderbookManager`.

## Restated request

- Integrate StandX as a new perpetual-futures exchange in `perps-stats`, implementing the full `IPerps` trait (REST, mandatory) plus `IPerpsStream` (WebSocket, explicitly requested by the user for both market data types).
- REST backs every `IPerps` data/support method: `get_markets`/`get_market`/`get_ticker`/`get_all_tickers`/`get_orderbook`/`get_funding_rate(_history)`/`get_open_interest`/`get_klines`/`get_recent_trades`/`get_market_stats(_all)`/`is_supported`.
- WS backs live ticker (`price` channel), orderbook (`depth_book` channel), and trade (`public_trade` channel) streaming through the existing `WsOrderbookManager`/`FullOrderbookAdapter` infra (StandX's order book is a **full snapshot per message**, not an incremental delta - this is architecturally the *simple* case, same shape as Gravity, not the Nado/Binance delta-chain case).
- Register in `factory.rs`, add a DB migration for the `exchanges` row, and pass the standard CLI/testing checklist in `docs/new_exchange_requirements.md`.
- Market discovery is dynamic. A live `query_market_overview` check on 2026-09-13 returned 13 symbols: `BTC`, `ETH`, `SOL`, `HYPE`, `BNB`, `MU`, `SPCX`, `ZEC`, `UNI`, `XAG`, `CL`, `XAU`, and `TSLA`. Do not hardcode this set. All normalize by removing `-USD`; no `symbol_aliases.toml` entries are currently needed.

## Unknowns table

| Item | Status | Assumption / open question |
|---|---|---|
| REST base URL | known | `https://perps.standx.com` |
| WS base URL (market data) | known | `wss://perps.standx.com/ws-stream/v1` (separate `ws-api/v1` endpoint is order-management only, out of scope - no trading in this project) |
| Auth for the endpoints we need | known | None. Every endpoint `get_markets`/ticker/orderbook/funding/kline/trades needs is under "Public Endpoints" / "Kline Endpoints" - no JWT required |
| Rate limit | known | Account bucket: 45 credits/request, 1,000 credits/s replenishment, 900-credit burst (20 requests), approximately 22 sustained req/s. IP limit: 50 req/s. WS: max 10 conns/IP, 30 new conns/min. Construct `RateLimiter::new(vec![RateLimit::per_second(20)])` in `StandxClient`; the previous two-argument `RateLimiter::new` form does not exist in this repository. |
| Crates affected | known | `perps-exchanges` (new module, `lib.rs`, factory) and `src/commands` (hardcoded WS registries in `stream.rs` and `start.rs`). One migration under `migrations/` plus root config/docs updates. No `perps-core` trait/type changes. |
| `IPerps`/`IPerpsStream` signature changes | known | None |
| Breaking change | known | No |
| Symbol aliasing | known | None currently needed: live base symbols use their global names verbatim. Discovery and normalization must remain dynamic as StandX adds markets. |
| DB migration | known | Standard `INSERT ... ON CONFLICT (name) DO NOTHING` row. Fees from `query_symbol_info`: `maker_fee: 0.0001`, `taker_fee: 0.0004` |
| New CLI command/flag | known | No new command or flag. Existing `stream`/`start` commands have hardcoded WS client matches, so both must gain a `standx` arm. |
| Symbol list (`symbols.txt`/`exchanges.txt`) | known | Append `standx` to `exchanges.txt`. Most live bases already exist in `symbols.txt`; add `UNI`, which was present in the live overview on 2026-09-13 but absent from the current file. Do not treat these config files as the authoritative exchange market list. |
| Which endpoint backs which `IPerps` method | known | `get_markets` combines one overview call with `query_symbol_info` per discovered symbol; `get_market` calls symbol info for one symbol. Tickers combine `query_symbol_market` with `query_depth_book`; use each sorted depth side's first level for its paired best price and quantity, with market `spread` only as a missing-side fallback. Market stats use `query_symbol_market` only and must not fetch depth. The overview response supplies discovery and can reduce per-symbol work when assembling all-market results. |
| `price_change_pct` scale | live-verified | It is expressed in percentage points. On 2026-09-13, `price_change / open_price_24h * 100` matched `price_change_pct`; divide by 100 for the core decimal-ratio convention. Use the live `price_change` field directly for `price_change_24h`, with a derivation fallback for older responses. |
| Kline `resolution` enum | known | `1T, 3S, 1, 5, 15, 60, 1D, 1W, 1M` (ticks/seconds/minutes/day/week/month). `[ASSUMPTION]` map project's interval strings to a subset that has a clean match: `1m→"1"`, `5m→"5"`, `15m→"15"`, `1h→"60"`, `1d→"1D"`, `1w→"1W"`. No StandX equivalent exists for `30m`/`4h` - `get_klines` returns a clear "unsupported interval" error for those two, matching the existing Gravity precedent (`docs/orderbook_streaming.md`'s "Kline Intervals: Limited to [...]" pattern) rather than approximating |
| Kline volume/turnover | known | `/api/kline/history` only returns `v` (base-asset volume per candle), no notional/quote-volume array. `turnover = v * c` (close price) is the only available derivation - documented as an approximation, consistent with pitfall #2's Case 2 pattern |
| Funding rate history | known | `query_funding_rates` requires both `start_time` and `end_time` in milliseconds; omitting them returns a 400-style deserialization error. Trait `None` values therefore need explicit defaults, and `limit` is applied client-side because the endpoint documents no limit parameter. |
| `funding_interval` (hours) | known, verify defensively | StandX documents hourly funding and the live next-funding timestamp was the next hour boundary. Set `funding_interval = 1`, and verify adjacent history timestamps in integration tests. Do not infer the interval by subtracting `now` from `next_funding_time`, which only yields time remaining in the current period. |
| Orderbook depth / granularity | known | Single resolution only (`query_depth_book`, `depth_book` WS channel) - `MultiResolutionOrderbook::from_single`, no multi-granularity fetch |
| Orderbook update semantics (WS) | known | **Full snapshot per message**, not incremental delta ("The API provides full snapshots rather than incremental updates"). This is the *simple* `FullOrderbookAdapter` case (same as Gravity's `crates/perps-exchanges/src/gravity/ws_client.rs`), not the Nado/Binance delta-chain case - no `OrderbookManagerConfig::tolerate_snapshot_seam`-style work needed |
| WS ticker/trade channels | known | `price` and `public_trade` are public, no-auth channels on the same `ws-stream/v1` socket as `depth_book` - `[ASSUMPTION]` implement `stream_tickers`/`stream_trades`/`stream_orderbooks` (full parity, following the `bybit`/`aster`/`binance` multi-channel-on-one-socket pattern), not the Gravity-style orderbook-only minimal client |
| Markets/instruments listing | known | `query_market_overview` discovers symbols, but cannot alone construct `Market` because tick scales, quantity limits, leverage, status, and funding caps live in `query_symbol_info`. `get_markets` must join the two sources and filter non-trading entries. |
| Numeric wire format | live-verified drift | Enable serde_json's `arbitrary_precision` feature, then use a reusable untagged string-or-number wrapper/custom deserializer for REST numeric fields. Convert `serde_json::Number::to_string()` with `Decimal::from_str_exact`; without that feature serde_json may already have rounded a non-integer through `f64`. Fields that may be absent on older documented responses are `Option`. |
| Performance sensitivity | known | The live universe is already 13 markets. A full ticker batch can require 27 calls (overview + market + depth per symbol), so caching, rate limiting, and avoiding depth calls for `MarketStats` are required. |

## Confirmed answers

- WebSocket streaming: **explicitly requested by the user** ("integrate ... on both REST and WS") - no separate confirmation needed, matches `docs/new_exchange_requirements.md` §1.2's confirmation gate.
- Live REST verification completed on 2026-09-13 for market count, mixed numeric encodings, percentage scale, required funding/kline range parameters, hourly next-funding behavior, and BTC/XAU fee equality.
- Remaining wire-format unknowns are the exact `public_trade` WS payload and whether `seq` is global or per symbol; capture those before finalizing WS serde types.
