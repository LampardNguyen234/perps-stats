# Phase 2 (implementation) - Wire NadoWsClient into NadoClient

## Goal

Make `NadoClient::get_orderbook` use the live WS-maintained book (depth-1 resolution) when streaming is enabled, exactly mirroring `PacificaClient`'s existing branch.

## Files to modify

- `crates/perps-exchanges/src/nado/client.rs`

## Key decisions

- Add `stream_manager: Option<Arc<WsOrderbookManager>>` field to `NadoClient`, constructed in `new()` under the same `DATABASE_URL` + `ENABLE_ORDERBOOK_STREAMING=true` gate every other exchange checks, logging `"NadoClient: WebSocket orderbook streaming enabled"` on activation (matches Pacifica's log wording pattern for grep-ability across `perps.log`).
- `prewarm_streams` forwards to `manager.prewarm(symbols.iter().map(|s| self.parse_symbol(s)).collect())`, identical to Pacifica.
- `get_orderbook` gains the same two-branch shape as Pacifica's: if `stream_manager` is `Some`, `subscribe()` then `stream_manager.get_orderbook(&ticker_id, depth, fallback)` where `fallback` calls the existing REST orderbook fetch; otherwise fall through to the current REST-only path unchanged. The multi-resolution REST fan-out (used for any resolution beyond the WS-served depth-1) is untouched - same non-goal as Pacifica.
- No change to `parse_symbol`/`normalize_symbol`, `get_markets`, or any other trait method.

## Dependencies on other phases

Requires Phase 1's `NadoWsClient`/`ws_types.rs` to exist and implement `OrderbookStreamer`.

## Definition of done

- `cargo build -p perps-exchanges` succeeds.
- `cargo build --release` (binary) succeeds, since `src/commands/start.rs` already calls `IPerps::prewarm_streams`/`get_orderbook` generically through the factory - no changes needed there, but the full binary must still link.
- With `DATABASE_URL` and `ENABLE_ORDERBOOK_STREAMING=true` unset (the common case), behavior is byte-for-byte identical to today (pure REST) - verified by `cargo test -p perps-exchanges nado` still passing unchanged.
