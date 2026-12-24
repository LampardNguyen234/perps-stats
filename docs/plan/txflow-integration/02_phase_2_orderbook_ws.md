# Implementation Phase 2: WebSocket Orderbook

## Goal

Serve every orderbook read from `l2BookDepth`, and support `stream` for trades and orderbooks.

## Files

- **Create:** `crates/perps-exchanges/src/txflow/ws_client.rs`
- **Modify:** `crates/perps-exchanges/src/txflow/{mod,client}.rs`, `src/commands/stream.rs`

## Key decisions

- `subscribe` frames repeat the channel type at the top level; the server silently ignores them otherwise.
- Book state per symbol: price-ordered bids and asks plus the last `seq`. It lives inside the stream, so a reconnect starts clean.
- A snapshot replaces the book. A delta applies only if `prevSeq` matches; a delta before any snapshot is an error.
- Emit books sorted, bids descending and asks ascending.
- `get_orderbook` uses `wait_for_orderbook`; `prewarm_streams` passes global symbols.
- `get_ticker` takes bid/ask from the same book. If the book is unavailable, the ticker fails too, as in `qfex`.
- Ticker streaming is rejected with a clear message.

## Dependencies

Phase 1.

## Definition of done

- Unit tests: snapshot, delta update, level removal, repeated snapshot, sequence gap, delta before snapshot, rate-limit error frame, pong ignored
- `get_orderbook("BTC")` works without `DATABASE_URL` or `ENABLE_ORDERBOOK_STREAMING`
- BTC and ETH books reach at least 20 bps on both sides
