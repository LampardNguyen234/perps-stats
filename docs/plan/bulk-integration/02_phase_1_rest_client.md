# Implementation Phase 1: REST Client

## Goal

Build `BulkClient` with every `IPerps` method working against the live REST API.

## Files

- **Create** in `crates/perps-exchanges/src/bulk/`:
  - `mod.rs`: exports
  - `types.rs`: response structs and the tolerant number parser
  - `conversions.rs`: symbol functions, time converters, mapping to core types, unit tests
  - `client.rs`: HTTP, cache, limiter, `IPerps`
- **Modify:**
  - `crates/perps-exchanges/src/lib.rs`: declare the module
  - `crates/perps-core/src/rate_limiter.rs`: `bulk` preset, 120 per 30s, with the documented limit in its comment

## Key decisions

| Method | Source | Notes |
|---|---|---|
| `get_markets`, `get_market` | `/exchangeInfo` | `TRADING` only |
| `is_supported` | symbol cache filled from `get_markets` | no separate HTTP call |
| `get_ticker` | `/ticker` + `/l2book` | fetched concurrently |
| `get_all_tickers`, `get_all_market_stats` | fan-out | failures logged and skipped |
| `get_market_stats`, `get_funding_rate`, `get_open_interest` | `/ticker` | one cached call |
| `get_orderbook` | `/l2book` | full depth, sorted, cut to `depth`; `from_single` |
| `get_funding_rate_history` | portfolio host | follows `nextAfter` until `limit` or the end |
| `get_klines` | `/klines` | client-side `limit` |
| `get_recent_trades` | none | error naming the `stream` command |

- **Market fields:**
  - `price_scale` from `pricePrecision`, `quantity_scale` from `sizeDecimals`
  - `min_order_qty` from `sizeIncrement`, `min_order_value` from `minNotional`
  - `contract_size` is 1
  - `max_order_qty` is not published; use the same placeholder as other clients
- **Funding:** interval 1 hour; next funding is the next full UTC hour; cap stays zero because per-market overrides are not published. Predicted rate equals the current rate.
- **Kline close time:** use the API's `T`.
- **Rounding:** 2 dp for derived USD values.
- **Errors:** 404 on `/ticker` becomes a clear "symbol not found" message. 429 text must reach `execute_with_retry`, which matches on it.

## Dependencies

None.

## Definition of done

- `cargo check` and `cargo clippy` clean for both crates
- No `unwrap()` outside tests; no method left as a stub
- Unit tests, using responses captured on 2026-12-24, cover:
  - symbol round trip and idempotency, including `[bulk]` aliases
  - `priceChangePercent` -0.457 becomes about -0.00457
  - volume and turnover not swapped; OI notional = OI x mark
  - exact decimals, string input, and the very small volume value
  - nanosecond vs. millisecond times land in 2026
  - book order, truncation, and empty book
  - kline `limit` with and without `start`
  - `CLOSED` and `SUSPENDED` markets filtered out
