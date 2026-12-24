# Wire Protocol Reference: Nado `book_depth` Stream

This file is the detailed companion to `02_phase_1_ws_client.md`. It captures every message
shape byte-for-byte as observed against `wss://gateway.prod.nado.xyz/v1/subscribe` (live probe,
Phase 0), plus the exact field-by-field mapping into `perps_core::streaming::DepthUpdate` and the
REST call the product-id cache depends on. Nothing here is new protocol - it is the same
confirmed facts from `00_requirements.md`, expanded to the level needed to implement without
re-deriving anything.

## 1. Connection

- URL: `wss://gateway.prod.nado.xyz/v1/subscribe`
- No auth headers, no query params, no auth handshake message.
- Server requires the `permessage-deflate` WebSocket extension during the HTTP upgrade and sends
  compressed frames. The repository's `tokio-tungstenite` 0.24 cannot decode them (live-confirmed
  by its `Reserved bits are non-zero` failure), so the Nado client uses `yawc` with compression
  enabled. This transport choice is required protocol handling, not an optimization.

## 2. Outbound messages (client -> server)

All outbound messages are a flat JSON object with `id` and `method` at the top level. `id` is a
client-chosen `u64`, unique per in-flight request on this connection; the server echoes it back
verbatim in the matching response so the client can correlate. There is no requirement that ids
be sequential, just unique while a response is pending - a single monotonically increasing
counter starting at 1, incremented before each send (subscribe or ping), satisfies this.

### 2.1 Subscribe

```json
{
  "id": 1,
  "method": "subscribe",
  "stream": {
    "type": "book_depth",
    "product_id": 2
  }
}
```

| Field | Type | Notes |
|---|---|---|
| `id` | u64 | request correlation id, see above |
| `method` | string literal `"subscribe"` | |
| `stream.type` | string literal `"book_depth"` | other stream types (`trade`, `order_update`, ...) exist in the protocol but are out of scope |
| `stream.product_id` | u32 | resolved from `ticker_id` via the cache, section 4 |

One subscribe message is sent per resolved `product_id`, in a loop, right after connecting and
before entering the read/select loop - mirrors `pacifica/ws_client.rs:144-146`'s per-symbol
subscribe loop, except Nado additionally requires the `id` field Pacifica omits entirely.

### 2.2 Unsubscribe

Not used in this phase (no code path ever unsubscribes mid-connection - a dropped connection is
handled by full reconnect + re-subscribe, same as every other exchange client in this repo), but
the shape for completeness: `{"id": <u64>, "method": "unsubscribe", "stream": {"type": "book_depth", "product_id": <u32>}}`.

### 2.3 Ping

```json
{
  "id": 5,
  "method": "ping",
  "client_time": "1732000000123"
}
```

| Field | Type | Notes |
|---|---|---|
| `id` | u64 | same counter as subscribes, shared sequence |
| `method` | string literal `"ping"` | |
| `client_time` | string | epoch milliseconds as a decimal string, e.g. `"1732000000123"` (not a JSON number - the server's own `server_time`/`client_time` echo in the pong is also a string) |

Sent every 30s on a `tokio::time::interval`, same cadence/shape as
`pacifica/ws_client.rs:150-153,244-266`, except the ping body carries a field.

## 3. Inbound messages (server -> client)

Two distinct shapes arrive on the same socket, undistinguished by any wrapper - dispatch must
inspect the parsed JSON's top-level keys:

- a **control response** (ack/error for a subscribe/ping/unsubscribe/list/time request) always
  carries `"id"` and `"result"` (and optionally `"error"`), never `"type"`.
- a **stream push** (the actual orderbook delta) always carries `"type"` and `"product_id"`,
  never `"id"`.

This is the same "generic envelope must accommodate connection-control frames" situation flagged
from the Arcus retro entry, resolved here by trying to deserialize as the push shape first (it
has a required, distinctive `"type": "book_depth"` discriminant) and falling back to the control
shape if that fails, rather than a single struct with every field `Option`.

### 3.1 Subscribe ack

```json
{ "result": null, "id": 1 }
```

### 3.2 Subscribe error (in-band, connection stays open)

```json
{ "result": null, "error": "unknown product_id: 999999", "id": 1 }
```

Live-verified: an invalid `product_id` produces this, not a disconnect. On dispatch, an `error`
field present logs a `tracing::warn!` with the message and does not tear down the connection or
the stream - only that one subscription silently never produces data (matches the "unresolvable
symbol is skipped, not a hard failure" posture already decided for the product_id cache, section
4).

### 3.3 Pong

```json
{
  "result": { "method": "pong", "server_time": "1732000000456", "client_time": "1732000000123" },
  "id": 5
}
```

Dispatch: `result` is present and is a JSON object (not `null`) containing `"method": "pong"` -
logged at `trace!`, no further action (no round-trip latency tracking - not required by any
existing exchange client).

### 3.4 `book_depth` push

```json
{
  "type": "book_depth",
  "product_id": 2,
  "min_timestamp": "1732000000100",
  "max_timestamp": "1732000000200",
  "last_max_timestamp": "1732000000000",
  "bids": [
    ["61234500000000000000000", "1250000000000000000"],
    ["61234000000000000000000", "0"]
  ],
  "asks": [
    ["61235000000000000000000", "800000000000000000"]
  ]
}
```

| Field | Type | Meaning |
|---|---|---|
| `type` | string literal `"book_depth"` | discriminant |
| `product_id` | u32 | reverse-mapped to `ticker_id` via the cache (section 4); if the reverse lookup misses (should be impossible for a product_id this client itself subscribed to, but the cache is populated once at startup while the exchange could in theory add a product later), log `warn!` and drop the frame rather than panic |
| `min_timestamp` | string (u64) | -> `DepthUpdate.first_update_id` |
| `max_timestamp` | string (u64) | -> `DepthUpdate.final_update_id` |
| `last_max_timestamp` | string (u64) | -> `DepthUpdate.previous_id`; equals the *previous* frame's `max_timestamp` for the same `product_id` when the stream has no gap - this is what `orderbook_manager.rs::apply_update`'s existing gap check already verifies, no new logic needed |
| `bids` | array of 2-element string arrays `[price_x18, qty_x18]` | absolute resting quantity at that price; `qty_x18 == "0"` means "remove this price level" |
| `asks` | array of 2-element string arrays `[price_x18, qty_x18]` | same shape/semantics as bids |

`DepthUpdate.is_snapshot` is always `false` for this message (Nado never pushes a full snapshot,
confirmed live - see `00_requirements.md`'s "Snapshot vs delta" row).

`DepthUpdate.symbol` is the `ticker_id` string (e.g. `"BTC-PERP_USDT0"`), from the reverse
`product_id -> ticker_id` map - this is the same string `parse_symbol` produces, so it lines up
with what `WsOrderbookManager` already keys its internal state by for every other exchange.

## 4. `ticker_id <-> product_id` resolution cache

Source: `GET https://gateway.prod.nado.xyz/v2/pairs?market=perp` - the exact same endpoint and
query string `NadoClient::get_markets()` already calls (`nado/client.rs:136`), returning a JSON
array of:

```json
[
  { "product_id": 2, "ticker_id": "BTC-PERP_USDT0", "base": "BTC", "quote": "USDT0" },
  { "product_id": 5, "ticker_id": "ETH-PERP_USDT0", "base": "ETH", "quote": "USDT0" }
]
```

matching the already-defined `Pair` struct (`nado/types.rs:6-11`) verbatim - no new type needed
for the HTTP response itself, only a new cache wrapper around it.

- **Build step (runs once, lazily, on first `stream_depth_updates` call):** GET the endpoint
  above, deserialize as `Vec<Pair>`, then build two maps from it in one pass: `ticker_id -> product_id`
  and `product_id -> ticker_id`. Store both behind one `OnceCell` (mirrors
  `crate::cache::SymbolsCache`'s `Arc<OnceCell<RwLock<...>>>` shape in `cache.rs`, generalized
  from a `HashSet` to two `HashMap`s populated together instead of two independent
  `get_or_init` calls, so a partial GET failure can't leave one map populated and the other
  empty).
- **Resolution step (per requested symbol, at subscribe time):** for each `ticker_id` string in
  the `symbols: Vec<String>` argument, look up `product_id`; if missing, `tracing::warn!("nado ws: no product_id for ticker_id {ticker_id}, skipping")`
  and continue to the next symbol rather than erroring the whole batch - same posture as
  `NadoClient::get_all_tickers`/`get_all_market_stats` already use for missing per-symbol data
  (`client.rs:216-218`, `client.rs:330-332`).
- **HTTP client / URL constant reuse:** `NadoClient`'s `GATEWAY_URL` const
  (`nado/client.rs:14`, `"https://gateway.prod.nado.xyz/v2"`) is private to that module. Since
  `ws_client.rs` needs the same host, the plan promotes this one constant to `pub(crate) const
  GATEWAY_URL` living in `nado/mod.rs` (a one-line relocation, both `client.rs` and
  `ws_client.rs` import it from there) rather than either hardcoding a second literal copy of the
  URL or reaching into `client.rs`'s private const across module boundaries. This is the one
  small `client.rs`-adjacent edit that happens in Phase 1, not Phase 2 - it does not change any
  behavior of `NadoClient` itself, only where the string constant lives.
- A fresh plain `reqwest::Client` (or a passed-in one - no shared state needed, this is a single
  GET at startup) is used for this one call; it does not go through `NadoClient`'s rate limiter
  since it happens once per process lifetime, not per batch cycle.

## 5. Numeric conversion: x18 fixed-point -> `Decimal`

Every `price_x18`/`qty_x18` string is the decimal digits of the true value multiplied by
`10^18`, with no sign handling needed (orderbook prices/quantities are never negative). Example
from a live captured frame: `"77375000000000000000000"` represents `77375` (a plausible BTC
price in this venue's quote convention at capture time).

Conversion: parse the string as `i128` (18-decimal-scaled values comfortably fit `i128` for any
realistic price or quantity - `u64` would risk overflow on high-price-times-scale products, so
`i128` is the deliberate choice here, not `u64`/`i64`), then construct a `rust_decimal::Decimal`
directly with that raw integer and a fixed scale of `18` via `Decimal::from_i128_with_scale`.
This is exact - no division, no float, no rounding step - versus the alternative of parsing as
`f64` and dividing by `1e18`, which both loses precision and defeats the entire point of
`Decimal` being used elsewhere in this codebase for money math (`code.md` section II.D: "Use
`Decimal`... **AVOID** native `f64`").

This single conversion helper is applied to all four numbers in every `bids`/`asks` entry
(price and quantity, both sides) to build `perps_core::types::OrderbookLevel { price, quantity }`
values for `DepthUpdate.bids`/`.asks`.

## 6. End-to-end mapping summary

| Wire (`book_depth` push) | `DepthUpdate` field | Conversion |
|---|---|---|
| `product_id` (reverse-mapped) | `symbol` | `product_id -> ticker_id` map lookup (section 4) |
| `min_timestamp` | `first_update_id` | parse decimal string -> `u64` |
| `max_timestamp` | `final_update_id` | parse decimal string -> `u64` |
| `last_max_timestamp` | `previous_id` | parse decimal string -> `u64` |
| `bids[i][0]`, `bids[i][1]` | `bids[i].price`, `bids[i].quantity` | x18 -> `Decimal` (section 5) |
| `asks[i][0]`, `asks[i][1]` | `asks[i].price`, `asks[i].quantity` | x18 -> `Decimal` (section 5) |
| (constant) | `is_snapshot` | always `false` |

## 7. Dispatch algorithm (per received WebSocket text frame)

1. Parse the frame as generic JSON.
2. If it has a `"type"` key equal to `"book_depth"`: treat as a stream push (section 3.4).
   Reverse-map `product_id`; if unmapped, `warn!` and drop the frame, continue the loop. Convert
   `bids`/`asks` per section 5/6, build the `DepthUpdate`, `yield Ok(depth_update)`.
   Any per-frame parse error (malformed number string, missing field) is logged at `warn!` with
   the raw frame text and the frame is dropped - it does not tear down the connection, matching
   `pacifica/ws_client.rs:185-197`'s existing "log and continue" posture for single-message
   parse failures.
3. Else if it has an `"id"` key: treat as a control response.
   - If it has a non-null `"error"`: `warn!` with the message, continue (section 3.2).
   - Else if `"result"` is an object with `"method": "pong"`: `trace!`, continue (section 3.3).
   - Else (`"result": null`, no error): subscribe ack, `debug!`, continue (section 3.1).
4. Else: unrecognized shape, `warn!` with the raw text, continue - never panic on an unexpected
   frame (same posture as every existing WS client's dispatch `_ =>` arm).

This is functionally the same two-step "try the distinctive shape, fall back to the generic one"
approach already used for Arcus per the retro; the concrete distinguishing field for Nado is
`"type"` (push) vs `"id"` (control), rather than Arcus's specific discriminant.
