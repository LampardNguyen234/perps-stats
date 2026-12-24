# Phase 0 - Requirements: Spot Asset Support

## Retro warnings applied
- Verify documented/third-party API schemas with a live curl before finalizing serde types (applies hard here: Hyperliquid spot and Binance spot docs found via search are third-party-summarized, not yet live-verified).
- A vendor's docs sample can be stale/incomplete relative to the live API in ways that change architecture, not just field names - live-curl Binance `/api/v3/*` and Hyperliquid `spotMeta`/`spotMetaAndAssetCtxs` during Phase 1, not just as a Phase 3 check.
- Numeric field scale/encoding can differ by field within one endpoint - don't assume one convention.

## Restated request
- Add support for spot-market assets (as opposed to perpetual futures) to `perps-stats`, starting with tokenized-equity products like Binance bStocks plus plain spot pairs (BTC/USDT, etc.).
- User originally asked about four venues: Binance, Lighter, Hyperliquid, Tradexyz.
- Goal is to track spot/tokenized-asset market data (tickers, likely orderbook/klines/trades) the same way perps are tracked today - CLI, batch collection, DB storage, API serving.

## Research findings (resolved several unknowns below)
- **Binance bStocks** (launched 2026-06-11): BEP-20 tokens, 1:1 backed, traded on **Binance Spot** (`api.binance.com`, not `fapi.binance.com`) with USDT pairs, 24/7. Confirms this is a genuine spot product, same REST surface as spot BTC/ETH.
- **Hyperliquid**: has a real, separate spot API - `POST /info` with `{"type":"spotMeta"}` (universe + token list) and `{"type":"spotMetaAndAssetCtxs"}` (meta + live market data in one call). Spot pairs use a distinct asset-index scheme (index >= 10000) separate from perp asset indices - this is a different "market space," not a flag on the perp one.
- **Tradexyz**: confirmed perps-only. Its tokenized stocks (AAPL, TSLA, NVDA, etc., ~128 contracts) are HIP-3 perpetual contracts on Hyperliquid, cash-settled, with leverage (10x single stocks, 50x index/FX). No spot product exists here - this venue is **already fully covered** by the existing perps client ([[tradexyz_is_hyperliquid_rwa]] memory already flagged this).
- **Lighter**: perps-only DEX per all available docs/third-party sources (Hummingbot, CCXT, Tardis). No confirmed public spot market. Tardis's numeric-market-id note (`1` = perp, `2048` = spot-ish id) is too thin to build on without hitting `apidocs.lighter.xyz` directly.

## Unknowns table

| Item | Status | Resolution |
|---|---|---|
| Which exchanges are actually in scope | Resolved | **Binance + Hyperliquid only.** Tradexyz has no spot product (perps-only). Lighter has no confirmed spot product - dropped from this plan; can be revisited if Lighter ships spot and docs confirm it. |
| Trait/type architecture | Resolved | New `ISpot` trait + `SpotMarket`/`SpotTicker`/etc. types in `perps-core`, parallel to `IPerps`. Not reusing `IPerps` (funding_rate/open_interest/max_leverage don't apply to spot - zeroing them would be semantically misleading) and not a shared base-trait refactor (too invasive, touches every existing perp client for no immediate benefit). |
| Crate placement for new spot clients | Assumed | New `crates/perps-exchanges/src/spot/<exchange>/` modules (mirrors existing per-exchange layout), a `spot_factory.rs` alongside `factory.rs`. |
| DB storage | Resolved | Same Postgres instance/database, new parallel tables (`spot_markets`, `spot_tickers`, `spot_orderbooks`, `spot_trades`, `spot_klines`), reusing the existing daily-partition + migration pattern. No `instrument_type` column bolted onto perp tables. |
| Exchange/fee metadata | Assumed | New `spot_exchanges` metadata table (mirrors `exchanges`), since spot has no maker/taker-on-leverage concept but still has maker/taker spot fees (different fee schedule than the perp venue of the same name, e.g. Binance spot vs. Binance futures fees differ). |
| Symbol namespace | Resolved | New `spot_symbol_aliases.toml` (or a clearly separated `[spot.*]` section) - kept separate from `symbol_aliases.toml` rather than reusing exchange-name sections, since a global symbol like `"BTC"` must resolve differently depending on whether the caller is in the spot or perp command namespace. |
| CLI surface | Resolved | Separate command namespace: `Commands::Spot { command: SpotCommands }` (mirrors `Db`/`Stats` nested-subcommand pattern in `src/cli.rs`), with subcommands mirroring perp ones (`ticker`, `market`, `markets`, `start`) but reusing flag names/shapes where the semantics match (`--exchange`, `--symbols`, `--format`). No flag added to existing perp commands - avoids `--market-type` branching logic inside already-complex command files. |
| WebSocket streaming | Assumed | REST-only, per project default (`IPerpsStream`/WS remains Binance-perp-only until explicitly requested). Not requested by user for spot. |
| Data types needed | Assumed | Ticker, Market (listing), Orderbook, Klines, Trades - the same breadth as perps minus funding/OI/leverage. MarketStats-equivalent for spot drops `open_interest`/`funding_rate` fields entirely rather than zeroing them. |
| Binance bStocks vs. plain spot pairs | Assumed | Both in scope and handled identically - a bStock (e.g. `AAPLUSDT`) is just another Binance Spot symbol from the API's point of view; no special-casing needed beyond normal symbol listing/filtering. |
| Breaking vs. additive | Resolved | Fully additive. No changes to `IPerps`, existing perp tables, or existing CLI commands. |

## Confirmed answers (from user)
1. Exchange scope: **Binance + Hyperliquid only** for spot.
2. Architecture: **new `ISpot` trait + `SpotMarket`/`SpotTicker` types**, not a reuse/extension of `IPerps`.
3. DB: **same Postgres instance**, new parallel `spot_*` tables (not a separate physical database, not an `instrument_type` column on existing tables).
4. Symbols: **new `spot_symbol_aliases.toml`**; spot and perp live in separate CLI command namespaces so the same global symbol name can mean different things in each without collision; flags reused where shapes match.

No remaining blocking unknowns. Proceeding to Phase 1.
