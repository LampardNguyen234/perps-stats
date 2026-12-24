# Implementation Phase 3: Registration

## Goal

Make `txflow` available to every command and to the database.

## Files

- **Create:** `migrations/15_add_txflow_exchange.sql`
- **Modify:** `crates/perps-exchanges/src/factory.rs`, `symbol_aliases.toml`, `crates/perps-exchanges/tests/symbol_parsing_tests.rs`, `README.md` (one row)

## Key decisions

- Synchronous constructor, so `txflow` is always present.
- Aliases: `BRENTOIL = "BZ"`, `KBONK = "1000BONK"`. A comment explains why `KPEPE` is absent.
- Fees as confirmed by the user, `ON CONFLICT (name) DO NOTHING`, rollback as a comment.
- Alias tests go in `tests/symbol_parsing_tests.rs`, never in `src`.
- `exchanges.txt` and `symbols.txt` are the user's run configuration: leave them alone.

## Dependencies

Phases 1 and 2. Fees confirmed.

## Definition of done

- Factory tests pass
- `ticker`, `market`, `markets`, `liquidity` and `liq-dist` return real data for `txflow`
