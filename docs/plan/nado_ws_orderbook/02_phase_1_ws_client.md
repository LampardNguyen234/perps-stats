# Phase 1 (implementation) - WS types and client

## Goal

Add a self-contained `OrderbookStreamer` implementation for Nado, compiling independently of any change to `client.rs`.

## Reference

Full request/response JSON, field-by-field mapping tables, the numeric conversion, and the
per-frame dispatch algorithm are in `wire_protocol.md` - this file only records the structural
decisions; treat `wire_protocol.md` as the source of truth for exact shapes.

## Files to create

- `crates/perps-exchanges/src/nado/ws_types.rs`
- `crates/perps-exchanges/src/nado/ws_client.rs`

## Files to touch (structural, not behavioral)

- `crates/perps-exchanges/src/nado/mod.rs`: relocate the `GATEWAY_URL` string constant here as
  `pub(crate) const GATEWAY_URL: &str = "https://gateway.prod.nado.xyz/v2"`, so both `client.rs`
  and the new `ws_client.rs` import the same value instead of a second hardcoded copy
  (`wire_protocol.md` section 4). `client.rs`'s own `GATEWAY_URL` definition is deleted in favor
  of this one; `NadoClient`'s behavior is unchanged - this is a constant relocation, not a logic
  change, so it stays in Phase 1 rather than Phase 2's client-wiring work.

## Key decisions

- `ws_types.rs` mirrors `pacifica/ws_types.rs`'s shape (one struct per outbound message, one
  per inbound shape) but with Nado's own fields - see `wire_protocol.md` sections 2-3 for every
  field, type, and example payload:
  - outbound subscribe: `id` (u64) + `method: "subscribe"` + nested `stream: { type: "book_depth", product_id }`, not Pacifica's flat `params`.
  - outbound ping: `id` (u64) + `method: "ping"` + `client_time` (epoch-ms as a **string**, not a number).
  - inbound control response: `id`, `result` (nullable/variant), optional `error` string.
  - inbound stream push: `type: "book_depth"`, `product_id`, `min_timestamp`/`max_timestamp`/`last_max_timestamp` (all decimal-string u64), `bids`/`asks` as `Vec<[String; 2]>` (2-element tuples, not `{p, a}` objects like Pacifica).
  - Dispatch on `"type"` (push) vs `"id"` (control) presence - two-step parse, not one `Option`-heavy struct. Exact algorithm: `wire_protocol.md` section 7.
- `ws_client.rs` owns:
  - The `ticker_id <-> product_id` resolution cache (`wire_protocol.md` section 4): one
    `OnceCell`-backed pair of maps built together from a single `GET {GATEWAY_URL}/pairs?market=perp`
    call (same endpoint `NadoClient::get_markets()` already calls, reusing the relocated
    constant), deserializing the existing `Pair` type (`nado/types.rs:6-11`) - no new REST
    response type needed, only the cache wrapper.
  - The x18-string -> `Decimal` conversion (`wire_protocol.md` section 5): parse as `i128`,
    construct via `Decimal::from_i128_with_scale(_, 18)` - exact, no float/division step. Unit
    test: `"77375000000000000000000"` -> `Decimal` `77375`.
  - `stream_depth_updates(symbols: Vec<String>)`: resolve each `ticker_id` to a `product_id`
    (warn + skip unresolvable ones, per section 4), connect once, send one `subscribe` request
    per resolved `product_id` in a loop (mirrors Pacifica's per-symbol loop,
    `pacifica/ws_client.rs:144-146`), then an `async_stream::stream!` loop that runs the
    dispatch algorithm (`wire_protocol.md` section 7) against every frame, `yield`ing a
    `DepthUpdate` per successfully parsed `book_depth` push per the field mapping table in
    section 6, and interleaves the 30s ping tick exactly like
    `pacifica/ws_client.rs:150-153,244-266` (`tokio::select!` between `ws_stream.next()` and the
    ping interval).
  - `is_incremental_delta() -> false`, `exchange_name() -> "nado"`,
    `ws_base_url() -> "wss://gateway.prod.nado.xyz/v1/subscribe"` (a hardcoded literal, same
    pattern as `pacifica/ws_client.rs:12` - this is the WS host, not the REST `GATEWAY_URL`, so
    it is not part of the constant relocation above), `connection_config()` matching Pacifica's
    values (`ping_interval: 30s, pong_timeout: 10s, reconnect_delay: 2s, max_reconnect_attempts: 10`).
  - The local `u64` request-id counter: a plain `let mut next_id: u64 = 1;` owned by the
    `async_stream::stream!` body (not shared, not atomic - one connection, one task, no
    concurrent senders), incremented before every outbound send (each subscribe in the initial
    loop, and every ping tick).
- Reconnection/re-subscription is handled entirely by `WsOrderbookManager`'s existing generic
  retry loop (same as every other exchange) - `stream_depth_updates` itself does not implement
  its own retry; a dropped connection simply ends the stream (`yield Err(...)` then return),
  and the manager calls `stream_depth_updates` again with the same symbol list to reconnect and
  re-subscribe from scratch. No snapshot/replay state needs to survive the reconnect inside
  `ws_client.rs` itself - the REST-bootstrap-then-buffer logic that handles that already lives
  in `ws_orderbook_manager.rs`.

## Dependencies on other phases

None - purely additive files (plus the constant relocation above), no behavioral changes to
`client.rs` yet.

## Definition of done

- `cargo build -p perps-exchanges` succeeds with the two new files present and referenced from `nado/mod.rs`, even though nothing in `client.rs` uses them yet (add a `mod ws_types; mod ws_client;` and `#[allow(dead_code)]` is not needed if at least the unit tests exercise the public conversion helper - if nothing external references the struct yet, an unused-import/dead-code warning is acceptable at this intermediate step and will disappear once Phase 2 wires it in).
- Unit test for the x18 decimal conversion passes.
- `client.rs` still compiles and its existing unit tests still pass after importing `GATEWAY_URL` from `mod.rs` instead of defining it locally.
- No changes to any other exchange module or to `perps-core`.
