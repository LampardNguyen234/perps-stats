# Phase 1 - Overview: Spot Asset Support

## Scope
- New, fully additive "spot" domain parallel to the existing perps domain. No changes to `IPerps`, `perps-core::types`, existing exchange clients, existing tables, or existing CLI commands.
- Exchanges: **Binance Spot** (`api.binance.com`) and **Hyperliquid Spot** (`spotMeta`/`spotMetaAndAssetCtxs` on the same `/info` endpoint the perp client already calls). Lighter/Tradexyz excluded per Phase 0.
- Crates touched: `perps-core` (new trait/types), `perps-exchanges` (new spot modules + spot factory), `perps-database` (new tables/migration + spot repository methods), `src/` (new `spot` CLI namespace).

## Architectural decisions

### `ISpot` trait (new, in `perps-core/src/traits.rs`)
Mirrors `IPerps`'s shape minus everything that is meaningless for a non-leveraged, non-funding instrument:

```
get_name, parse_symbol, normalize_symbol
get_markets() -> Vec<SpotMarket>
get_market(symbol) -> SpotMarket
get_ticker(symbol) -> SpotTicker
get_all_tickers() -> Vec<SpotTicker>
get_orderbook(symbol, depth) -> MultiResolutionOrderbook   // reused as-is, orderbook shape is identical
get_klines(symbol, interval, start, end, limit) -> Vec<SpotKline>
get_recent_trades(symbol, limit) -> Vec<Trade>             // reused as-is, trade shape is identical
is_supported(symbol) -> bool
```

Dropped vs. `IPerps`: `get_funding_rate`, `get_funding_rate_history`, `get_open_interest`, `get_market_stats`/`get_all_market_stats` (funding/OI don't exist for spot; a "stats" rollup is just the ticker for spot, so no separate type). `prewarm_streams` dropped too - not needed since no spot WS client exists yet.

`Orderbook`/`OrderbookLevel`/`Trade` types from `perps-core::types` are reused unchanged - they're already asset-agnostic (price/qty/side, no funding/leverage fields).

### New domain types (`perps-core/src/types.rs`, additive)

```
SpotMarket    { symbol, base_asset, quote_asset, price_scale, quantity_scale, min_order_qty, min_order_value }
SpotTicker    { symbol, last_price, best_bid_price, best_bid_qty, best_ask_price, best_ask_qty,
                volume_24h, turnover_24h, price_change_24h, price_change_pct,
                high_price_24h, low_price_24h, timestamp }
SpotKline     { symbol, interval, open_time, close_time, open, high, low, close, volume, turnover }
```

No `contract`/`contract_size`/`max_leverage` (no contracts, no leverage). No `mark_price`/`index_price` on `SpotTicker` (no mark/index concept without a perp settlement mechanism - `last_price` is the only price). Same `volume_24h`/`turnover_24h` base-vs-notional semantics as perps (same bug class applies, same fix pattern from `docs/new_exchange_requirements.md` §2.1).

### Crate layout
```
crates/perps-exchanges/src/spot/
├── mod.rs
├── spot_factory.rs          # all_spot_exchanges(), get_spot_exchange(name)
├── binance/
│   ├── mod.rs
│   ├── client.rs            # ISpot impl, base_url = https://api.binance.com
│   ├── types.rs
│   └── conversions.rs
└── hyperliquid/
    ├── mod.rs
    ├── client.rs             # ISpot impl, same /info POST pattern as perp client
    ├── types.rs
    └── conversions.rs
```
Binance spot client is a sibling to `crates/perps-exchanges/src/binance/` (perp), not a variant of it - different base URL, different endpoint set (`/api/v3/*` vs `/fapi/v1/*`), different response shapes (spot 24hr ticker has no mark/index price, no OI). Sharing a struct would mean threading an `is_spot: bool` through every method - rejected as unnecessary branching per the engineering principles (simplicity/minimalism).

Same reasoning for Hyperliquid: `spotMeta`/`spotMetaAndAssetCtxs` return a structurally different payload (token list + pair universe with `@index` naming) from perp `meta`/`metaAndAssetCtxs`. New `HyperliquidSpotClient` alongside the existing `HyperliquidClient`, reusing only the shared low-level `post()`/rate-limiter pattern as a copy (not an extracted helper - these two helper bodies are ~15 lines and already differ in error context; extracting a shared module for two call sites is premature).

### Symbol handling
- New `symbol_aliases.rs`-equivalent: add a **separate** `spot_symbol_aliases.toml` at project root (own `[binance]`/`[hyperliquid]` sections) and a parallel `resolve_spot_alias`/`unresolve_spot_alias` pair in `perps-exchanges::symbol_aliases` (or a sibling `spot_symbol_aliases.rs` module) loaded via a new `init_spot_aliases(path)` call in `src/main.rs`, separate from `init_aliases()`.
- Rationale: the two alias tables can diverge freely (e.g. Hyperliquid perp `"BTC"` vs. Hyperliquid spot pair naming like `"UBTC/USDC"` or `"@107"`-style index names - the spot name needs its own base-asset mapping, not reuse of the perp one) and it keeps `parse_symbol`/`normalize_symbol` round-trip tests for `IPerps` and `ISpot` fully independent per `docs/new_exchange_requirements.md` §8.1.
- `BinanceSpotClient::parse_symbol("BTC")` → `"BTCUSDT"` (same convention as perp, different base URL only - these happen to collide in literal string form, which is fine since the two clients are never called with each other's output).
- Binance bStocks: no special-casing. A bStock is a normal symbol returned by `GET /api/v3/exchangeInfo` with its own base asset (e.g. `AAPLX`/`USDT`); `get_markets()` lists it like any other spot pair.
- `[OPEN]` Hyperliquid spot pair naming (`PURR/USDC` vs `@107`-style) needs to be confirmed against a live `spotMeta` call during Phase 1 implementation (see Phase 2 file) before finalizing `parse_symbol`/`normalize_symbol` - the three-identifier system (name / index / `@index`) flagged by research must be resolved with real data, not the third-party summary.

### Database (`perps-database`, same instance, same connection pool)
New parallel tables, migration `12_add_spot_tables.sql` (next sequential number after `11_add_standx_exchange.sql`):

```sql
CREATE TABLE IF NOT EXISTS spot_exchanges (        -- mirrors `exchanges`
    id SERIAL PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    maker_fee NUMERIC(10, 6),
    taker_fee NUMERIC(10, 6),
    created_at TIMESTAMP WITH TIME ZONE DEFAULT now()
);

CREATE TABLE IF NOT EXISTS spot_markets (          -- mirrors `markets`, drops contract_type/tick/lot if unused
    id BIGSERIAL PRIMARY KEY,
    exchange_id INT NOT NULL REFERENCES spot_exchanges(id) ON DELETE CASCADE,
    symbol TEXT NOT NULL,
    base_asset TEXT,
    quote_asset TEXT,
    metadata JSONB,
    created_at TIMESTAMP WITH TIME ZONE DEFAULT now(),
    UNIQUE (exchange_id, symbol)
);

CREATE TABLE IF NOT EXISTS spot_tickers (          -- mirrors `tickers`, no OI/funding columns
    exchange_id INT NOT NULL,
    symbol TEXT NOT NULL,
    last_price NUMERIC,
    best_bid_price NUMERIC,
    best_bid_qty NUMERIC,
    best_ask_price NUMERIC,
    best_ask_qty NUMERIC,
    volume_24h NUMERIC,
    turnover_24h NUMERIC,
    price_change_24h NUMERIC,
    price_change_pct NUMERIC,
    high_price_24h NUMERIC,
    low_price_24h NUMERIC,
    ts TIMESTAMP WITH TIME ZONE NOT NULL,
    ts_seconds BIGINT NOT NULL
) PARTITION BY RANGE (ts);

CREATE TABLE IF NOT EXISTS spot_orderbooks ( ... ) PARTITION BY RANGE (ts);   -- same shape as `orderbooks`
CREATE TABLE IF NOT EXISTS spot_trades ( ... ) PARTITION BY RANGE (ts);       -- same shape as `trades`
CREATE TABLE IF NOT EXISTS spot_klines ( ... ) PARTITION BY RANGE (ts);       -- same shape as `klines`, no turnover-from-notional ambiguity special-cased

CREATE TABLE IF NOT EXISTS spot_tickers_default PARTITION OF spot_tickers DEFAULT;
-- ... default partitions for each, same pattern as existing tables
```
Partition management reuses `Repository::ensure_partition`/`ensure_partitions_for_range` unchanged (table name is just a parameter already) - no new partitioning code needed, just new table names passed in.

`Repository` gets new methods following the exact existing naming convention: `store_spot_tickers_with_exchange()`, `store_spot_orderbook()`, `store_spot_trades()`, `store_spot_klines()`, `register_spot_exchange()`, `register_spot_market()`. No stub/legacy-method trap here since there's no pre-existing `store_spot_tickers()` to accidentally call.

### CLI (`src/cli.rs`, `src/main.rs`, `src/commands/`)
New nested-subcommand group, same pattern as `Db { command: DbCommands }`:

```rust
Spot {
    #[command(subcommand)]
    command: SpotCommands,
},
```
```rust
pub enum SpotCommands {
    Ticker { exchange: String, symbols: String, format: String, ... },   // mirrors TickerArgs shape
    Market { exchange: String, symbols: String, format: String },         // mirrors MarketArgs shape
    Markets { exchange: String, format: String },                        // list all spot markets
    Start { exchanges: Option<String>, symbols_file: String, report_interval: u64, pool_size: usize }, // batch collection
}
```
New `src/commands/spot/` module (`ticker.rs`, `market.rs`, `markets.rs`, `start.rs`), reusing `src/commands/common.rs` helpers (`validate_symbols`, `determine_output_config`, etc.) as-is - those are already generic over anything exposing `is_supported`/`parse_symbol`, so a small trait-bound tweak (accept `&dyn ISpot` as well as `&dyn IPerps`, or duplicate the ~10-line helper if the bound can't cleanly cover both) is the only shared-code decision needed here; default to duplicating if the generic-bound route adds more complexity than it saves (confirm during Phase 2 implementation).

No orderbook/liquidity/liq-dist spot commands in this pass - not requested, and liquidity-depth-at-bps is a perp-market-microstructure concept primarily useful for leverage/slippage sizing; can be added later if asked for.

### Factory & registration
- `crates/perps-exchanges/src/spot/spot_factory.rs`: `all_spot_exchanges() -> Vec<(String, Box<dyn ISpot + Send + Sync>)>`, `get_spot_exchange(name) -> Result<Box<dyn ISpot + Send + Sync>>`. Separate from `factory.rs` (different trait object) rather than overloading the existing functions.
- New factory unit tests mirroring the existing `factory::tests` pattern.

### Rate limiting / caching / retry
No new infrastructure - `RateLimiter`, `execute_with_retry`, `RetryConfig` from `perps-core` are asset-agnostic and reused as-is. Binance spot has its own published rate limits (weight-based, separate budget from futures) - research the actual `/api/v3/exchangeInfo` `rateLimits` block during Phase 2 before picking a `RateLimiter::new(...)` value; do not assume it matches the futures budget already used by `BinanceClient`.

### WebSocket
Not in scope. REST-only, per Phase 0 confirmation and project default.

## Risks
- Hyperliquid spot's three-identifier symbol system (pair name / numeric index / `@index`) is the single biggest unknown - must be resolved with a live `spotMeta` call before writing `parse_symbol`/`normalize_symbol`, or symbol round-trips will silently break for any pair not in the small set of "nice-named" pairs (e.g. `PURR/USDC`).
- Binance spot 24hr ticker (`/api/v3/ticker/24hr`) field casing/types must be live-curled - don't assume it matches `/fapi/v1/ticker/24hr`'s shape even though both are Binance.
- bStocks-specific fields (if any - e.g. an "underlying NAV" or "redemption" field) are unknown until a live `exchangeInfo`/ticker call is inspected for one of the ~46 bStock symbols; may turn out to be identical in shape to a normal spot pair (most likely case) or may carry extra metadata worth capturing in `spot_markets.metadata` (JSONB, already provisioned for this).
- `spot_tickers`/etc. partition management is new table names on already-tested code (`ensure_partition`) - low risk, but migration must be checked idempotent (`ON CONFLICT DO NOTHING` / `IF NOT EXISTS`) like every prior migration.

## Out of scope (explicitly, to prevent scope creep)
- Lighter, Tradexyz spot (no product exists).
- WebSocket spot streaming.
- Liquidity-depth-at-bps / slippage analytics for spot (perp-specific microstructure concept).
- REST API server (`serve`) spot endpoints - can be added once CLI/DB/collection are proven; not requested yet.
- Any change to existing perp tables, trait, or CLI commands.

## Implementation phases
1. `02_phase_1_core_types_trait.md` - `perps-core`: `ISpot` trait + `SpotMarket`/`SpotTicker`/`SpotKline` types.
2. `02_phase_2_binance_spot_client.md` - Binance spot client + conversions + unit tests.
3. `02_phase_3_hyperliquid_spot_client.md` - Hyperliquid spot client + conversions + unit tests (includes the symbol-identifier research spike).
4. `02_phase_4_factory_aliases.md` - spot factory, `spot_symbol_aliases.toml`, `init_spot_aliases`.
5. `02_phase_5_database.md` - migration, repository methods.
6. `02_phase_6_cli.md` - `Spot` CLI namespace + commands + batch collection wiring.
