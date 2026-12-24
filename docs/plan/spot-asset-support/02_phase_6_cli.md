# Phase 6 - CLI: `spot` Command Namespace

## Goal
Expose `ticker`/`market`/`markets`/`start` for spot assets under a new `spot` subcommand group, without touching any existing command.

## Files to create or modify
- `src/cli.rs` - add `Commands::Spot { #[command(subcommand)] command: SpotCommands }` and the `SpotCommands` enum (`Ticker`, `Market`, `Markets`, `Start` variants), mirroring the `Db`/`DbCommands` nesting pattern already in the file.
- `src/main.rs` - add the `Commands::Spot { command } => match command { ... }` dispatch arm.
- `src/commands/mod.rs` - add `pub mod spot;`.
- `src/commands/spot/mod.rs` (new), `ticker.rs`, `market.rs`, `markets.rs`, `start.rs` - mirror `src/commands/ticker.rs`/`market.rs`/`markets.rs`/`start.rs` structure, swapping `get_exchange`/`IPerps` for `get_spot_exchange`/`ISpot`.
- `src/commands/common.rs` - check whether `validate_symbols`/`determine_output_config` can take `&dyn ISpot` via a small generic bound, or whether to duplicate the ~10-line helper for the spot module; decide based on actual bound complexity encountered, not in advance.

## Key decisions
- Flag names reused verbatim where the shape matches: `--exchange`, `--symbols`, `--format`, `--interval`, `--pool-size`, `--report-interval` - a user who knows the perp CLI should immediately recognize the spot one.
- `spot start` batch-collects tickers only (no liquidity depth - out of scope), storing via `store_spot_tickers_with_exchange` with a single `batch_ts` per cycle, same synchronized-batch pattern as the perp `start` command (partial per-symbol failures logged and skipped, not fatal).
- No `spot liquidity`/`spot liq-dist` commands (explicitly out of scope).
- No `spot serve`/API endpoints in this pass (explicitly out of scope) - `spot start` writes to the DB; a future pass can add `/api/v1/spot/*` read endpoints once this is proven out.

## Dependencies on other phases
- Phase 4 (spot factory) for `get_spot_exchange`/`all_spot_exchanges`.
- Phase 5 (repository methods) for `spot start`'s DB writes.

## Definition of done
- `cargo build --release` succeeds.
- `cargo run -- spot ticker --exchange binance --symbols BTC,ETH` and `cargo run -- spot ticker --exchange hyperliquid --symbols BTC` both work and print non-zero prices.
- `cargo run -- spot market --exchange binance --symbols BTC` and `cargo run -- spot markets --exchange binance` work.
- `DATABASE_URL=... cargo run -- spot start --exchanges binance,hyperliquid --symbols BTC,ETH --report-interval 30` runs a few cycles and rows land in `spot_tickers`.
- No existing CLI command's behavior or output changed (`git diff` on `src/commands/ticker.rs`, `market.rs`, etc. is empty).
