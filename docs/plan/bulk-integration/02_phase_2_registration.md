# Implementation Phase 2: Registration

## Goal

Make `bulk` available to every factory-driven command and to the database.

## Files

- **Modify:**
  - `crates/perps-exchanges/src/factory.rs`: `exchange_names()`, `all_exchanges()`, `get_exchange()`, the "Currently supported" message, and tests
  - `symbol_aliases.toml`: `[bulk]` section
  - `README.md`: row in the supported exchanges table, with limits (no REST trades, 5 req/s)
- **Create:** `migrations/13_add_bulk_exchange.sql`

## Key decisions

- Synchronous constructor, so `bulk` is always present, like `standx`.
- **Aliases:** `XAU` to `PAXG`, `XAG` to `SILVER`, `CL` to `WTI`, `BRENTOIL` to `BRENT`, `NATGAS` to `NGAS`, `SP500` to `US500`, `SPCX` to `SPACEX`.
- **Fees:** maker `0`, taker `0.00022` (set by the user), `ON CONFLICT (name) DO NOTHING`. Comment records the date and that 2.2 bps is Bulk's crypto tier 8 rate; rollback statement included as a comment.
- `README.md` already has uncommitted edits by the user: add one row, change nothing else.
- `exchanges.txt` is the user's run configuration, also uncommitted: leave it alone.

## Dependencies

Phase 1.

## Definition of done

- Factory tests pass: created by name, case-insensitive, included in `all_exchanges()`
- These return real, non-zero data:
  - `ticker --exchange bulk --symbols BTC,ETH`
  - `market --exchange bulk --symbols BTC`
  - `markets` lists 29 or so `TRADING` markets
  - `liquidity --exchange bulk --symbols BTC,XAU,CL,SP500`
  - `liq-dist --exchange bulk --symbols BTC`
- Exact flags are confirmed from each command's `--help` first
