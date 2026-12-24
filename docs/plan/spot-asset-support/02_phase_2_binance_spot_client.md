# Phase 2 - Binance Spot Client

## Goal
Implement `ISpot` for Binance Spot (`api.binance.com`), covering plain pairs and bStocks identically.

## Files to create or modify
- `crates/perps-exchanges/src/spot/mod.rs` (new, if not created in Phase 4 instead - whichever phase lands first creates the module skeleton).
- `crates/perps-exchanges/src/spot/binance/mod.rs`
- `crates/perps-exchanges/src/spot/binance/client.rs` - `BinanceSpotClient`, `ISpot` impl.
- `crates/perps-exchanges/src/spot/binance/types.rs` - serde structs for `/api/v3/exchangeInfo`, `/api/v3/ticker/24hr`, `/api/v3/ticker/bookTicker`, `/api/v3/klines`.
- `crates/perps-exchanges/src/spot/binance/conversions.rs` - converters + unit tests.
- `crates/perps-exchanges/Cargo.toml` - no new deps expected (reuses `reqwest`/`serde_json`/`rust_decimal` already present).

## Key decisions
- Base URL `https://api.binance.com`, endpoints under `/api/v3/`: `exchangeInfo` (markets), `ticker/24hr` (ticker stats), `ticker/bookTicker` (best bid/ask), `klines`, `trades`.
- `parse_symbol`/`normalize_symbol`: same convention as perp Binance (`BTC` ↔ `BTCUSDT`), implemented independently in this client (not shared code with `BinanceClient`) - strip/append `USDT` suffix, idempotent, alias-aware via `resolve_spot_alias("binance", ...)` from Phase 4's spot alias module.
- `is_supported()` delegates to `get_markets()` per the standard pattern - do not hit `exchangeInfo` a second time with a raw call.
- `get_markets()` filters to `status == "TRADING"` only (Binance spot's live/active flag) - exclude `BREAK`/`HALT`/delisted symbols, same reasoning as `new_exchange_requirements.md` pitfall #14.
- Must **live-curl** `/api/v3/exchangeInfo` and `/api/v3/ticker/24hr` before finalizing `types.rs` - do not assume shape parity with `/fapi/v1/*` despite being the same vendor (retro warning: vendor docs/sibling-endpoint shape assumptions have broken before).
- Verify at least one bStock symbol (e.g. a current bStock ticker from `exchangeInfo`) round-trips through conversion with non-zero values - bStocks may have different `baseAssetPrecision`/filters (e.g. `LOT_SIZE`/`PRICE_FILTER` minimums) than crypto pairs; don't hardcode scale assumptions.
- Rate limiting: research Binance Spot's actual weight budget from `exchangeInfo`'s `rateLimits` array (separate from the futures budget `BinanceClient` uses) before picking `RateLimiter::new(...)`.
- `volume_24h` vs `turnover_24h`: Binance spot's `ticker/24hr` provides both `volume` (base) and `quoteVolume` (quote/USD) explicitly - map directly, no derivation needed (Case 3 pattern from `new_exchange_requirements.md` §2.1). Verify this against the live response rather than assuming.

## Dependencies on other phases
- Phase 1 (`ISpot`, `SpotMarket`, `SpotTicker`, `SpotKline` must exist).
- Phase 4's `resolve_spot_alias`/`unresolve_spot_alias` for symbol aliasing (can stub to a no-op/pass-through for this phase's initial implementation if Phase 4 hasn't landed yet, then wire in once it does - note this explicitly in progress.md if sequenced that way).

## Definition of done
- `cargo build -p perps-exchanges` succeeds.
- Unit tests in `conversions.rs`: symbol parse/normalize idempotency, volume/turnover semantics explicitly asserted non-swapped, `price_change_pct` asserted as decimal ratio not percentage, orderbook sort order (bids desc/asks asc, no crossed book) via a mocked `bookTicker`+`depth` response.
- Integration test in `crates/perps-exchanges/tests/binance_spot_integration_tests.rs`: one test per `ISpot` method against the live API, graceful on unavailability, with non-zero value assertions on `last_price`/`turnover_24h`.
- Manual check: `get_markets()` includes at least one bStock symbol with correct `base_asset`/`quote_asset`.
