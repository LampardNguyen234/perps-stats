# Phase 5 - Database: Spot Tables & Repository Methods

## Goal
Persist spot tickers/orderbooks/trades/klines in parallel tables on the existing Postgres instance, reusing the existing partition/migration machinery.

## Files to create or modify
- `migrations/12_add_spot_tables.sql` (new) - `spot_exchanges`, `spot_markets`, `spot_tickers`, `spot_orderbooks`, `spot_trades`, `spot_klines`, default partitions for each (see table DDL sketch in `01_overview.md`).
- `crates/perps-database/src/repository.rs` - add `register_spot_exchange`, `register_spot_market`, `store_spot_tickers_with_exchange`, `store_spot_orderbook`, `store_spot_trades`, `store_spot_klines`, following the exact signature/error-handling pattern of their perp counterparts.
- `crates/perps-database/src/lib.rs` - re-export any new public types if the perp equivalents are re-exported there.

## Key decisions
- `spot_exchanges` seeded with Binance Spot and Hyperliquid Spot fee schedules (research actual spot maker/taker fees - these differ from the futures fees already seeded for `binance`/`hyperliquid` in the `exchanges` table; do not copy those values over).
- `spot_tickers`/`spot_orderbooks`/`spot_trades`/`spot_klines` are daily-partitioned (`PARTITION BY RANGE (ts)`), identical mechanism to the perp tables - `Repository::ensure_partition(table_name, date)` already takes the table name as a string parameter, so no code change needed there, only new table names passed by the new spot store methods.
- `spot_klines` has `volume`/`turnover` columns with the same base-vs-notional semantics as `klines` - apply the same derivation rules from `new_exchange_requirements.md` §2.1 when the spot client only provides one of the two.
- No `funding_rates`/`open_interest`/`liquidity_depth`/`slippage` spot equivalents in this pass (out of scope per `01_overview.md`).
- Migration must use `CREATE TABLE IF NOT EXISTS` and `ON CONFLICT (name) DO NOTHING` for the seed insert, matching every prior migration's idempotency requirement.

## Dependencies on other phases
- Phase 1 (`SpotTicker`/`SpotKline` types - repository methods take these as input).
- None of Phase 2/3/4 strictly required to write/run the migration itself, but the repository methods' input types come from Phase 1.

## Definition of done
- `cargo run -- db migrate` runs the new migration successfully against a local/dev database.
- `cargo sqlx prepare --database-url $DATABASE_URL` succeeds (query metadata cache updated for new repository queries).
- Manual `psql` check: all 6 new tables + their `_default` partitions exist; `spot_exchanges` has 2 seeded rows.
- `cargo test -p perps-database` passes.
