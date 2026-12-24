# Implementation Phase 1: REST Client

## Goal

Build `TxflowClient` with every `IPerps` method except the orderbook-dependent parts.

## Files

- **Create:** `crates/perps-exchanges/src/txflow/{mod,types,conversions,client}.rs`
- **Modify:** `crates/perps-exchanges/src/lib.rs`, `crates/perps-core/src/rate_limiter.rs` (`txflow` preset with the measured limit in its comment)

## Key decisions

| Method | Source |
|---|---|
| `get_markets`, `get_market`, `is_supported` | `perpMeta`, active markets only, cached |
| `get_ticker` | `activeAssetCtx`; bid/ask added in Phase 2 |
| `get_funding_rate`, `get_open_interest`, `get_market_stats` | same cached `activeAssetCtx` |
| `get_all_tickers`, `get_all_market_stats` | fan-out; failures logged and skipped |
| `get_funding_rate_history` | current rate as one element, documented in code |
| `get_recent_trades` | `trades`, cut to `limit` |
| `get_klines` | `candleSnapshot`; unsupported intervals rejected locally |

- Send `x-api-version: 2026-08-16` on every request and check `success`.
- Keep the `429` text in errors, since `execute_with_retry` matches on it.
- Measure the candle row cap live before writing the paging.

## Dependencies

None.

## Definition of done

- `cargo check` and `cargo clippy` clean for touched crates; no `unwrap()` outside tests
- Unit tests on captured responses: symbol round trip with aliases, funding divided by 100, volume and turnover not swapped, OI notional, price change ratio, millisecond times, delisted and halted markets excluded
