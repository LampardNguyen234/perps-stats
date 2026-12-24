# Implementation Phase 3: WebSocket

## Goal

Stream tickers, trades and orderbooks, and serve `get_orderbook` from WS when streaming is enabled.

## Files

- **Create:** `crates/perps-exchanges/src/bulk/ws_client.rs`
- **Modify:**
  - `crates/perps-exchanges/src/bulk/mod.rs`: export
  - `crates/perps-exchanges/src/bulk/client.rs`: optional orderbook manager and `prewarm_streams`
  - `src/commands/stream.rs`: allowed list, help text, error text, client arm, and the list of exchanges without funding streams

## Key decisions

- **One connection routine** behind all four trait methods; each selects channels and filters events. Avoids the repeated loops in the Bitget client.
- **Reuse REST structs.** Ticker and book payloads are identical, only nested under `data.ticker` and `data.book`.
- **Dispatch on the outer `type`** (`ticker`, `trades`, `l2Snapshot`). Ignore `subscriptionResponse` and unknown types.
- **A trades frame holds an array**; emit every trade in it.
- `side` is a boolean: true means the taker bought.
- Trades with a liquidation or ADL reason are kept, since they are real fills.
- **Bad frames** are logged at debug level and skipped; they never end the stream.
- **Manager** is enabled under the existing rule: `DATABASE_URL` set and `ENABLE_ORDERBOOK_STREAMING=true`. REST remains the fallback.
- Default 5s staleness threshold is safe: longest gap measured was 366 ms.
- Funding and kline streams are out of scope; `stream` rejects them with the existing messages.

## Dependencies

Phases 1 and 2.

## Definition of done

- Unit tests parse captured frames: subscribe ack, ticker, trades, snapshot
- `stream --exchange bulk` with ticker, trade and orderbook receives all three for BTC, stored under `BTC`, not `BTC-USD`
- With streaming on, `liquidity` or `start` logs show WS books, and depth is close to a REST run
- Aliased symbol works over WS: `SP500` subscribes to `US500-USD` and is emitted as `SP500`
