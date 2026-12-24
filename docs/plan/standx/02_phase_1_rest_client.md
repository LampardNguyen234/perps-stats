# Phase 1 - REST Client

## Goal

Implement the full `IPerps` trait for StandX using only public (no-auth) REST endpoints.

## Files to create

- `crates/perps-exchanges/src/standx/mod.rs`
- `crates/perps-exchanges/src/standx/types.rs`
- `crates/perps-exchanges/src/standx/conversions.rs`
- `crates/perps-exchanges/src/standx/client.rs`

## Files to modify

- `crates/perps-exchanges/Cargo.toml` - enable serde_json's `arbitrary_precision` feature so unquoted decimal tokens retain their lexical precision before conversion.

## Endpoint reference (verbatim sample data from `docs.standx.com`)

Base URL: `https://perps.standx.com`. All of the below are public, no `Authorization` header needed.

Samples below remain useful for field names, but they are not authoritative for numeric encoding or the current market set. Live responses checked on 2026-09-13 mix quoted decimals and JSON numbers. Enable serde_json's `arbitrary_precision` feature, then define one reusable `StringOrNumber`/custom decimal deserializer that converts either a string or `serde_json::Number::to_string()` with `Decimal::from_str_exact`. Never deserialize a StandX numeric field through `f64`. Make fields added after the documented sample optional when a safe fallback exists.

### `GET /api/query_market_overview` - backs `get_markets`, and (merged) `get_all_tickers`/`get_all_market_stats`

```json
{
  "summary": {
    "open_interest_notional": "122904802.996536",
    "symbol_count": 5,
    "volume_quote_24h": "560815382.03054878581315279005"
  },
  "symbols": [
    {
      "base": "BTC",
      "quote": "DUSD",
      "symbol": "BTC-USD",
      "last_price": "72681.45",
      "mark_price": "72697.39",
      "funding_rate": "-0.00000999",
      "open_interest": "1154.4344",
      "open_interest_notional": "83924367.806216",
      "price_change_pct": 0.945710770122798,
      "volume_24h": "6202.664199999995616963133214",
      "volume_quote_24h": "447190753.290538787841796875"
    }
  ]
}
```

- Live verification established that `price_change_pct` is percentage points; divide it by 100 for core types. The live response also includes `open_price_24h`, allowing `price_change_24h = last_price - open_price_24h` when a direct `price_change` is absent.
- `base`/`symbol` provide discovery only. `get_markets()` must fetch `query_symbol_info` for every discovered symbol to populate the required sizing fields.
- The live response contained 13 symbols on 2026-09-13. Treat `symbol_count` and the `symbols` array as dynamic and do not filter against the four-symbol reference enum.

### `GET /api/query_symbol_info?symbol=BTC-USD` - backs `Market` sizing fields + DB migration fee values

```json
[
  {
    "symbol": "BTC-USD",
    "base_asset": "BTC",
    "quote_asset": "DUSD",
    "base_decimals": 9,
    "quote_decimals": 9,
    "min_order_qty": "0.0001",
    "max_order_qty": "100",
    "max_position_size": "1000",
    "price_tick_decimals": 2,
    "qty_tick_decimals": 4,
    "maker_fee": "0.0001",
    "taker_fee": "0.0004",
    "def_leverage": "10",
    "max_leverage": "20",
    "max_open_orders": "100",
    "status": "trading",
    "funding_rate_cap": "0.000375",
    "funding_rate_floor": "-0.000375"
  }
]
```

- Response is an **array** even for a single-symbol query (retro-style pitfall - verify live, don't assume `.first()` is always safe without an empty-array guard).
- Maps to `Market { symbol, contract: entry.symbol.clone(), price_scale: price_tick_decimals, quantity_scale: qty_tick_decimals, min_order_qty, max_order_qty, min_order_value: Decimal::ZERO, max_leverage }`. StandX exposes minimum quantity and price bounds, but no minimum-notional constraint; a current-price calculation would misrepresent a dynamic estimate as an exchange rule.
- `contract_size`: not provided by StandX (no separate contract-multiplier field) - default to `Decimal::ONE`, document the assumption in a comment.
- Only surface records whose optional `status` is absent or equals `"trading"`. Set `FundingRate::funding_rate_cap_floor` to `max(abs(cap), abs(floor))`, returning a conversion error if a present bound is malformed.

### `GET /api/query_symbol_market?symbol=BTC-USD` - primary ticker source (per-symbol)

```json
{
  "symbol": "BTC-USD",
  "base": "BTC",
  "quote": "DUSD",
  "last_price": "121599.94",
  "mark_price": "121602.43",
  "index_price": "121601.158461",
  "mid_price": "121599.99",
  "spread": ["121599.94", "121600.04"],
  "high_price_24h": "122164.08",
  "low_price_24h": "114098.44",
  "volume_24h": "9030.51800000000002509",
  "open_interest": "15.948",
  "funding_rate": "0.00010000",
  "next_funding_time": "2025-08-11T08:00:00Z"
}
```

- `spread` is a 2-element array `[bid, ask]` (best bid price, best ask price) - **not** a spread width. Use it only as a fallback if the corresponding depth-book side is empty.
- The 2026-09-13 live shape additionally included `bid1`, `ask1`, `open_price_24h`, `price_change`, `price_change_pct`, `open_interest_notional`, and `volume_quote_24h`; several were JSON numbers despite documented string examples. Model these fields and prefer them over derivation where present.
- No quantity exists at these market-response price levels. For `Ticker`, take both best price and quantity from each sorted `query_depth_book` side so they describe the same snapshot; do not combine a depth quantity with a concurrently fetched spread price.
- `time` is the ticker/stat timestamp. Funding is hourly; `next_funding_time` is the next boundary, not a source from which to infer the interval by subtracting the current time.

### `GET /api/query_depth_book?symbol=BTC-USD` - backs `get_orderbook` and ticker top-of-book qty

```json
{
  "symbol": "BTC-USD",
  "bids": [
    ["121884.01", "0.001"],
    ["121884.31", "0.001"]
  ],
  "asks": [
    ["121895.81", "0.843"],
    ["121896.11", "0.96"]
  ]
}
```

- `[price, qty]` tuples, ordering **not guaranteed** per the docs prose - always sort descending (bids) / ascending (asks) in `conversions.rs`, never trust wire order.
- No documented depth-limit parameter - clamp defensively to whatever `depth` is requested after fetching (StandX may already return a fixed-size book; verify live how many levels come back by default).
- No server timestamp is provided, so assign `Utc::now()` immediately after receiving/parsing the response.

### `GET /api/query_recent_trades?symbol=BTC-USD` - backs `get_recent_trades`

```json
[
  {
    "symbol": "BTC-USD",
    "price": "121720.18",
    "qty": "0.01",
    "quote_qty": "1217.2018",
    "is_buyer_taker": true,
    "time": "2025-08-11T03:48:47.086505Z"
  }
]
```

- `is_buyer_taker: true` → the trade's aggressor was a buy → `OrderSide::Buy`. No trade `id` field is documented. Verify live; if absent, synthesize a deterministic best-effort ID from symbol, RFC3339 timestamp, price, quantity, and side, and document that identical duplicate fills may collide.
- `time` is RFC3339 with sub-second precision - `DateTime::parse_from_rfc3339`.
- The endpoint documents no limit parameter. Fetch once, preserve API order, and truncate to the trait's requested `limit` client-side (`limit == 0` returns an empty vector).

### `GET /api/query_funding_rates?symbol=BTC-USD&start_time=...&end_time=...` - backs `get_funding_rate`/`get_funding_rate_history`

```json
[
  {
    "id": 1,
    "symbol": "BTC-USD",
    "funding_rate": "0.0001",
    "index_price": "121601.158461",
    "mark_price": "121602.43",
    "premium": "0.0001",
    "time": "2025-08-11T03:48:47.086505Z"
  }
]
```

- Real history endpoint (unlike Gravity's single-element workaround), but both `start_time` and `end_time` are required. Resolve `end = supplied end or Utc::now()` and `start = supplied start or end - 7 days`, validate `start < end`, then send both as milliseconds. The endpoint has no documented `limit`; sort by funding time as needed and truncate client-side.
- `get_funding_rate` must use `query_symbol_market`; a live request to `query_funding_rates` without both range parameters fails. Combine the market response with cached `query_symbol_info` so the returned value includes the per-symbol cap/floor.
- `predicted_rate`: not documented anywhere - `[ASSUMPTION]` set equal to the current `funding_rate` (no forward-looking prediction available), matching the fallback pattern already used elsewhere in the codebase for exchanges without a predicted-rate field.
- Set `funding_interval = 1`. For historical rows, use the row `time` as `funding_time`, derive `next_funding_time = funding_time + 1 hour`, and use the same symbol-info cap/floor.

### `GET /api/kline/history?symbol=BTC-USD&from=...&to=...&resolution=...` - backs `get_klines`

```json
{
  "s": "ok",
  "t": [1754897028, 1754897031],
  "o": [121896.02, 121898.05],
  "h": [121897.95, 121903.15],
  "l": [121895.92, 121898.05],
  "c": [121897.95, 121903.04],
  "v": [0.09, 10.542]
}
```

- Columnar (TradingView/UDF-style) response, not row-based - zip `t`/`o`/`h`/`l`/`c`/`v` by index into `Vec<Kline>`.
- Validate that all six arrays have equal lengths before zipping; return a contextual error on mismatch instead of silently dropping trailing values.
- `t` is unix **seconds**. Parse `o`/`h`/`l`/`c`/`v` with the same exact string-or-number decoder; converting a `serde_json::Number` to its lexical string avoids an unnecessary `f64` round trip.
- `close_time`: not provided - derive via the existing `kline_close_time(open_time, interval)` helper pattern from the requirements doc (pitfall #12).
- `turnover = v * c` (derived, no notional array in the response) - document as an approximation in a doc comment.
- `resolution` mapping: `"1m"→"1"`, `"5m"→"5"`, `"15m"→"15"`, `"1h"→"60"`, `"1d"→"1D"`, `"1w"→"1W"`; anything else → `anyhow::bail!("StandX does not support kline interval {interval}")`.
- StandX requires `from` and `to` in seconds. Resolve `to = supplied end or Utc::now()` and `from = supplied start or to - interval_duration * limit.unwrap_or(100)`, validate the range, and send `countback=limit` when provided. Truncate defensively if the server returns more rows.

## Key decisions

- `is_supported()` uses a `SymbolsCache` populated from the dynamic overview response, avoiding a full `get_markets()` fan-out through every symbol-info endpoint.
- `get_markets()` fetches one overview plus one `query_symbol_info` call per discovered symbol, with bounded concurrent futures whose actual requests remain governed by the shared rate limiter. `get_market()` fetches and validates the requested symbol's one-element info array.
- Response cache (5s TTL) around the raw-body fetch layer, per requirements doc §1.5, keyed by full request URL (path + query string).
- Rate limiter: `RateLimiter::new(vec![RateLimit::per_second(20)])` stored in the client and shared by all requests/retries.
- All numeric parsing reaches `Decimal::from_str_exact` from a quoted string or a JSON number's lexical representation; no StandX path uses `f64`.
- `get_ticker(symbol)` and `get_all_tickers()` share one private `fetch_tickers(symbols: &[String]) -> Result<Vec<Ticker>>` that internally does the `query_market_overview` (once for batch discovery/merge) + `query_symbol_market` + `query_depth_book` (per symbol, `join_all`) merge. `get_ticker` calls the per-symbol sources directly; `get_all_tickers` discovers its input from the overview.
- Split ticker and stats assembly: the stats path never fetches depth. Batch methods log and skip individual symbol failures while returning an error if discovery itself fails or no symbol succeeds; single-symbol methods propagate that symbol's error.

## Dependencies

No new crate. Enable the `arbitrary_precision` feature on the existing serde_json dependency.

## Definition of done

- All 13 `IPerps` data/support methods implemented, including `get_market` and `is_supported`, plus the three identity/symbol methods; no stubs and no `unwrap()` in production code.
- `cargo check -p perps-exchanges` clean.
- `parse_symbol("BTC") == "BTC-USD"`, idempotent, `normalize_symbol` inverts it (unit test, can be written now even though full test suite is Phase 4).
- Fixtures prove identical exact decimal results for quoted and unquoted numeric encodings.
- `Cargo.toml` enables serde_json `arbitrary_precision`; a high-precision unquoted fixture proves the lexical value survives JSON deserialization.
- Funding/kline requests always include their required time bounds, and trait limits are honored through `countback` or client-side truncation as appropriate.
