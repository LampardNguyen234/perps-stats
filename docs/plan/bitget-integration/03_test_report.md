# Test Report — bitget-integration

## Per-phase results

### Phase 1 — REST Core
- `cargo check -p perps-exchanges` clean.
- `market`/`markets`/`ticker`/`liquidity`/`liq-dist` all verified live against `api.bitget.com` with real BTC/ETH data.
- `cargo run -- db migrate` inserted `bitget` row (maker `0.0002`, taker `0.0006`).
- `cargo test -p perps-exchanges bitget` — 4/4 unit tests pass at this phase.

### Phase 2 — REST Extended
- `funding-history --range 7d`, `top-markets --limit 10` (exercises `get_klines`), `start` (2 clean batch cycles), `stats summary --data oi` (end-to-end write/read through Postgres) all verified live.
- `history-fund-rate`'s `startTime`/`endTime` params confirmed (live curl) to be ignored by the API — client-side filtering implemented and correct.
- `get_klines` correctly rejects `1w` (`anyhow::bail!`, no Bitget enum).

### Phase 3 — WebSocket
- `stream --exchange bitget --data-types ticker,trade,orderbook` — 2264 events over 8s, all three event types stored to DB, zero panics/errors.
- `ENABLE_ORDERBOOK_STREAMING=true liquidity --exchange bitget` — confirmed `get_orderbook` served from the WS manager (`books5`), correct sort/no-crossed-book.
- `books5`'s 5-level depth caps real liquidity-depth accuracy at ~50-55 bps from mid for BTC — documented as a known, accepted limitation (not a bug), with `books`+resync as a contained future follow-up if needed.

### Phase 4 — Tests
- See `progress.md`'s Phase 4 entry for the full breakdown. Summary: 14 integration tests pass (1 intentionally ignored), 18 lib unit tests pass, 25 factory tests pass (incl. 3 new), clippy/fmt clean for all bitget code, `serve` + `/api/v1/exchanges` confirms registration.

## Edge cases found and handled

- **Orderbook numeric encoding inconsistency**: Phase 0's live-curled sample showed quoted price/qty strings; a later live curl during Phase 1 implementation returned raw JSON numbers for the same endpoint. Handled via `serde_json::Value`-typed fields + a tolerant `parse_decimal_value` helper that accepts either encoding. This is the single most important finding of the whole integration — a naive `String`-typed struct would have silently broken `liquidity`/`liq-dist`/orderbook-dependent commands intermittently.
- **`history-fund-rate` ignoring date-range params**: handled via client-side filter + truncate after fetching the max available page (`limit<=100`).
- **`MarketStats.funding_rate` not present on `Ticker`**: handled by converting `get_market_stats`/`get_all_market_stats` directly from the raw `TickerData` payload rather than composing from `Ticker`, keeping both to 1 API call.
- **`?` inside `tokio::select!` arms doesn't propagate through `async_stream::try_stream!`**: 16 compile errors fixed by resolving the select into a `WsTick` enum first, then using `?` in a plain `match` outside the select macro.

## Test commands used

```bash
cargo check -p perps-exchanges
cargo test -p perps-exchanges --test bitget_integration_tests
cargo test -p perps-exchanges factory::tests
cargo test -p perps-exchanges --lib bitget
cargo clippy -p perps-exchanges -p perps-core --tests
cargo clippy -p perps-stats --bin perps-stats
cargo fmt --check
cargo run -- db migrate
cargo run -- market --exchange bitget --symbols BTC
cargo run -- markets --exchanges bitget
cargo run -- ticker --exchange bitget --symbols BTC,ETH
cargo run -- liquidity --exchange bitget --symbols BTC
cargo run -- liq-dist --exchange bitget --symbols BTC
cargo run -- funding-history --exchange bitget --symbol BTC --range 7d
cargo run -- top-markets --exchange bitget --limit 10
cargo run -- start --exchanges bitget --symbols-file <file> --report-interval 10
cargo run -- stats summary --exchanges bitget --symbols BTC,ETH --data oi
cargo run -- stream --exchange bitget --symbols BTC,ETH --data-types ticker,trade,orderbook --max-duration 8
ENABLE_ORDERBOOK_STREAMING=true cargo run -- liquidity --exchange bitget --symbols BTC
cargo run -- serve --port 18080 --host 127.0.0.1   # + curl /api/v1/exchanges
```

## Known gaps / disposition

- **`books5` depth limitation** — accepted, documented, not blocking. `books` (incremental, `seq`/`pseq` resync) is a contained follow-up if deep-liquidity accuracy at 100bps becomes a real requirement.
- **Exact Bitget REST rate limit unknown** — using conservative `10 req/s`; no 429s observed across all manual testing in this integration, including the `start` batch-cycle runs. Raise only with further live evidence.
- **5 pre-existing `perps-core` test failures + 1 pre-existing `perps-aggregator` compile failure + pre-existing `top_markets.rs` fmt drift** — confirmed (via `git stash`) to exist independently of this work; out of scope, not touched.
