# Phase 3 - Hyperliquid Spot Client

## Goal
Implement `ISpot` for Hyperliquid Spot, resolving the symbol-identifier ambiguity with live data before writing conversion logic.

## Files to create or modify
- `crates/perps-exchanges/src/spot/hyperliquid/mod.rs`
- `crates/perps-exchanges/src/spot/hyperliquid/client.rs` - `HyperliquidSpotClient`, `ISpot` impl.
- `crates/perps-exchanges/src/spot/hyperliquid/types.rs` - serde structs for `spotMeta`/`spotMetaAndAssetCtxs` response.
- `crates/perps-exchanges/src/spot/hyperliquid/conversions.rs` - converters + unit tests.

## Required research spike (do first, before writing any struct)
- Live `POST https://api.hyperliquid.xyz/info` with `{"type":"spotMeta"}` - capture the real `universe`/`tokens` shape.
- Resolve the three-identifier system flagged in Phase 0 research: confirm whether pair `name` (e.g. `"PURR/USDC"`), the pair's `index` in `universe`, and an `"@{index}"`-style string are all needed, and which one is the stable key to use as the exchange-internal symbol in `parse_symbol`'s output. Pick whichever one Hyperliquid's other endpoints (`l2Book`, `candleSnapshot` if they accept a spot coin parameter) actually expect as input - that's the one `parse_symbol` must produce.
- Confirm live `spotMetaAndAssetCtxs` field names for price/volume (expect similarly-named fields to perp `AssetCtx` - `markPx`/`midPx`/`dayBaseVlm`/`dayNtlVlm` - but verify, don't assume).

## Key decisions
- `parse_symbol`/`normalize_symbol`: base-asset name (e.g. `"BTC"` global, if Hyperliquid spot has a wrapped-BTC pair like `UBTC/USDC`, note the base asset is `UBTC` not `BTC` - this needs an explicit alias entry in `spot_symbol_aliases.toml`, not a hardcoded exception in the client) ↔ whatever stable identifier the research spike above determines.
- `get_orderbook`: reuse the same `l2Book` endpoint and multi-resolution pattern (`fetch_orderbook_at_resolution` equivalent) as the existing perp `HyperliquidClient` - copy the pattern, don't share code (per `01_overview.md`'s crate-layout rationale), since the coin identifier format may differ (spot coin param vs. perp coin param).
- `get_klines`: reuse `candleSnapshot` with the spot coin identifier, if Hyperliquid's candle endpoint supports spot coins (confirm in the research spike) - if it doesn't, document the gap and have `get_klines` return an empty vec with a `tracing::warn!`, consistent with `get_recent_trades`'s existing "not available" pattern on the perp client.
- `get_recent_trades`: likely unavailable from Hyperliquid's public API, same as perp client (`Err(anyhow!("..."))`) - confirm, don't assume it's suddenly available for spot.
- No funding/OI fields anywhere in this client - simpler than the perp client in that respect.

## Dependencies on other phases
- Phase 1 (`ISpot` trait/types).
- Phase 4's spot alias module (for base-asset naming mismatches like `UBTC` vs `BTC`, if any are found during the research spike).

## Definition of done
- Research spike findings written into this phase's section of `progress.md` (symbol identifier choice + rationale) before any client code is committed.
- `cargo build -p perps-exchanges` succeeds.
- Unit tests: symbol parse/normalize round-trip (including any alias entries found necessary), volume/turnover semantics, `price_change_pct` as ratio.
- Integration test in `crates/perps-exchanges/tests/hyperliquid_spot_integration_tests.rs`: one test per implemented `ISpot` method, graceful on unavailability/unsupported methods, non-zero value assertions where data is expected.
