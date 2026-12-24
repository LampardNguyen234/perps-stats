# Phase 1 — REST Core

## Goal

Stand up `BitgetClient` with markets/ticker/orderbook methods, symbol mapping, factory registration, and DB seeding — enough for `market`/`markets`/`ticker`/`orderbook`/`liquidity`/`liq-dist` to work.

## Files to create

- `crates/perps-exchanges/src/bitget/mod.rs` — module exports (mirror `bybit/mod.rs`)
- `crates/perps-exchanges/src/bitget/types.rs` — serde structs:
  - `BitgetResponse<T> { code: String, msg: String, request_time: i64, data: T }`
  - `Instrument { symbol, base_coin, quote_coin, maker_fee_rate, taker_fee_rate, min_order_qty, max_order_qty, price_precision, quantity_precision, min_order_amount, status, min_leverage, max_leverage, type: String }` (strings for all numeric fields per live sample — parse via `Decimal::from_str`)
  - `TickerData { symbol, ts, last_price, open_price_24h, high_price_24h, low_price_24h, ask1_price, bid1_price, bid1_size, ask1_size, price24h_pcnt, volume24h, turnover24h, index_price, mark_price, funding_rate, open_interest }` — note live API uses `price24hPcnt`/`volume24h`/`turnover24h` (no underscore before `24h`) and `openInterest`/`fundingRate`/`markPrice`/`indexPrice` — set explicit `#[serde(rename = "...")]` per field, don't rely on a blanket case-conversion attribute given the mixed casing
  - `OrderbookData { a: Vec<[String;2]>, b: Vec<[String;2]>, ts: String }`
  - `OpenInterestResult`, `CurrentFundingResult` (deferred to Phase 2, declare now if convenient)
- `crates/perps-exchanges/src/bitget/conversions.rs` — `instrument_to_market`, `ticker_data_to_ticker`, `orderbook_data_to_orderbook`, shared `parse_decimal`/`unix_millis_str_to_datetime` helpers
- `crates/perps-exchanges/src/bitget/client.rs` — `BitgetClient` struct + `IPerps` impl for: `get_name`, `parse_symbol`, `normalize_symbol`, `is_supported`, `get_markets`, `get_market`, `get_ticker`, `get_all_tickers`, `get_orderbook`

## Files to modify

- `crates/perps-exchanges/src/lib.rs` — add `pub mod bitget;`
- `crates/perps-exchanges/src/factory.rs` — import `BitgetClient`, add `"bitget"` to `exchange_names()`, `all_exchanges()` (sync `BitgetClient::new()`, same list position style as `bybit`), `get_exchange()` match arm, update the `_ => bail!(...)` message's exchange list
- `crates/perps-core/src/rate_limiter.rs` — add `pub fn bitget() -> Self` preset (`per_second(10)`, conservative per Phase 0 `[OPEN]` rate-limit item)
- new migration file `migrations/<timestamp>_add_bitget_exchange.sql`:
  ```sql
  INSERT INTO exchanges (name, maker_fee, taker_fee)
  VALUES ('bitget', 0.0002, 0.0006)
  ON CONFLICT (name) DO NOTHING;
  ```

## Key decisions

- Base URL const `https://api.bitget.com`, all requests append `category=USDT-FUTURES`.
- `get<T>` helper parses `BitgetResponse<T>`, treats `code != "00000"` as an error (`anyhow!("Bitget API error: code {} - {}", code, msg)`), mirrors `bybit::client::get`'s retry/rate-limit wrapping via `execute_with_retry` + `self.rate_limiter.execute`.
- `parse_symbol`/`normalize_symbol`: copy `bybit`'s suffix-strip-then-append logic verbatim (both exchanges use the same `BASEQUOTE` convention), no alias resolution call needed since no `symbol_aliases.toml` entries exist for Bitget, but still route through `crate::symbol_aliases::resolve_alias`/`unresolve_alias` as a no-op pass-through — consistent with every other client, keeps the door open if an alias is needed later without touching client code again.
- `Market.price_scale`/`quantity_scale`: parse `pricePrecision`/`quantityPrecision` directly as `i32`, no tick-size derivation.
- `Market.contract_size`: `Decimal::ONE` (Bitget USDT-M contracts are linear, 1 contract = 1 base unit, same as Bybit).
- Orderbook: `MultiResolutionOrderbook::from_single`, sort defensively, clamp `depth` to `[1, 1000]`.

## Dependencies

None — first implementation phase.

## Definition of done

- `cargo check -p perps-exchanges` clean
- `cargo run -- market --exchange bitget --symbols BTC` returns real data
- `cargo run -- markets --exchange bitget` lists active USDT-FUTURES symbols
- `cargo run -- ticker --exchange bitget --symbols BTC,ETH` returns real prices
- `cargo run -- orderbook --exchange bitget --symbol BTC` returns sorted, non-crossed book
- `cargo test factory::tests` passes (new tests added in Phase 4, but existing suite must not regress)
- `cargo run -- db migrate` inserts the `bitget` row with correct fees
