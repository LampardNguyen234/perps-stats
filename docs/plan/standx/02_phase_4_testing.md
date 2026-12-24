# Phase 4 - Testing & Remaining Live Verification

## Goal

Capture the remaining undocumented WS shape, verify assumptions that can change by market, then run the full test/CLI checklist from `docs/new_exchange_requirements.md` §8.

## Live verification status and remaining steps

Completed on 2026-09-13:

- `query_market_overview` returned 13 markets and mixed string/number numeric encodings.
- `query_symbol_market` exposed `open_price_24h` and `price_change`; the values confirm `price_change_pct` is percentage points and must be divided by 100.
- Funding history rejects omitted `start_time`/`end_time`; kline history rejects omitted `from`/`to`.
- `next_funding_time` was the next hourly boundary, consistent with StandX's documented hourly funding.
- BTC and XAU symbol-info calls returned the same `0.0001` maker / `0.0004` taker fees and exposed per-symbol funding caps/floors.

Remaining during implementation:

1. Open `wss://perps.standx.com/ws-stream/v1`, send all three BTC subscriptions back-to-back on one socket, and capture subscription acknowledgements plus one `price`, `depth_book`, and `public_trade` frame. Confirm whether trade data is an object or array and whether `seq` appears global or per symbol.
2. Query symbol info for every currently discovered market and confirm the exchange-level fee schedule is uniform before finalizing the migration.
3. Query a bounded funding-history range and assert adjacent settlement timestamps are one hour apart. If live evidence differs for any symbol, derive/store the actual per-symbol interval instead of forcing one hour.
4. Record default depth-book level counts for BTC and one thin market; this bounds expectations without hardcoding a server depth.

## Unit tests (`conversions.rs`)

- `parse_symbol`/`normalize_symbol` round-trip + idempotency (`"BTC"`, `"XAU"`).
- Exact string-or-number decimal decoding, including large high-precision volume and negative values; reject booleans/null for required fields.
- Volume vs turnover: assert `volume_24h` stays small (base qty) and `volume_quote_24h`-derived `turnover_24h` stays large (USD), no swap.
- Open interest notional: both fields wired straight from the API (no derivation) - assert they're not accidentally swapped either.
- `price_change_pct` is divided by 100, while `funding_rate` remains an already-normalized ratio. Test direct `price_change` and `open_price_24h` fallback paths.
- Funding cap/floor wiring and one-hour history mapping.
- Orderbook sort order + no-crossed-book, using a deliberately out-of-order mock response (StandX explicitly documents unordered levels - this test is not optional).
- Kline volume/turnover-from-volume derivation (`turnover = v * c`).
- Kline unequal-column rejection, required time-bound construction, and `countback`/client-side limit handling.
- Kline interval whitelist: assert `"30m"`/`"4h"` return an error, not a wrong-length candle set.
- Recent-trade and funding-history client-side limit behavior, including limit zero.

## Integration tests (`crates/perps-exchanges/tests/standx_integration_tests.rs`)

- One test per `IPerps` method. Run single-market paths against BTC and XAU, plus assert a dynamically discovered newer market such as SOL is supported. Do not assert an exact market count or hardcode the live market set.
- Non-zero assertions on `mark_price`, `turnover_24h`, `open_interest_notional` per pitfall #21 - not just "list not empty".
- Graceful `Err` handling if the API is unreachable (matches project-wide integration test pattern).
- Assert `get_markets` fields come from symbol info (non-zero tick/quantity scales and limits), and all returned symbols round-trip through parse/normalize.

## Factory tests

- `test_get_exchange_standx`, `test_exchange_names_includes_standx`, and `test_all_exchanges_includes_standx` (already listed in Phase 3, verified here as part of the full suite run).

## Full CLI checklist (`docs/new_exchange_requirements.md` §8.3)

```bash
cargo build --release
cargo check
cargo clippy
cargo test
cargo test standx
cargo test factory::tests

cargo run -- ticker --exchange standx --symbols BTC,ETH,XAU,XAG
cargo run -- market --exchange standx --symbols BTC
cargo run -- liquidity --exchange standx --symbols BTC,XAU   # depth values must be non-zero
cargo run -- stream --exchange standx --symbols BTC --data-types ticker,trade,orderbook --max-duration 30

DATABASE_URL=... cargo run -- start --exchanges standx --symbols-file symbols.txt --report-interval 10   # 5 min

cargo run -- serve --port 8080 &
curl http://127.0.0.1:8080/api/v1/exchanges | jq '.[] | select(.name == "standx")'
```

## Live WS smoke test

`DATABASE_URL=... ENABLE_ORDERBOOK_STREAMING=true cargo run --release -- start --exchanges standx --symbols-file symbols.txt --report-interval 30`, run a few minutes, confirm `prewarm_streams` installs the filtered StandX symbol set, orderbook snapshots flow, REST fallback works before the first frame, and there is no reconnect churn.

## Dependencies

Phases 1-3 complete.

## Definition of done

- The remaining `public_trade` payload and `seq` scope questions are resolved with captured live fixtures and reflected in comments where behavior matters.
- Full checklist above passes.
- `docs/new_exchange_requirements.md`'s per-exchange checklist items all checked off.
- README's supported-exchanges table updated with StandX, noting partial WS tickers, unsupported WS funding/klines, and any trade-ID synthesis needed after live capture.
