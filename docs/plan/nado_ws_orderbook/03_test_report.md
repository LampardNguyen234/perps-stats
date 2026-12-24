# Nado WebSocket Orderbook Test Report

Date: 2026-09-12

## Automated checks

- `cargo test -p perps-exchanges nado --offline`: passed, 12 tests passed and 2 live tests ignored.
- `nado::ws_client::tests::streams_live_book_depth`: passed against production. It resolved
  `BTC-PERP_USDT0`, negotiated compression, decoded a live delta, converted x18 values, and
  preserved continuity timestamps.
- `nado::client::tests::streams_reconstructed_live_orderbook`: passed against production. It
  exercised the enabled `NadoClient`, REST snapshot bootstrap, buffered WebSocket replay, depth
  truncation, global-symbol normalization, and returned a nonempty, non-crossed BTC book.
- `cargo check -p perps-exchanges --no-default-features --offline`: passed.
- `cargo clippy -p perps-exchanges --all-targets --offline`: passed with existing warnings outside
  the Nado module; the new Nado code emitted no clippy warnings.
- The four changed Nado Rust files pass `rustfmt`. Workspace-wide `cargo fmt --all -- --check`
  still reports pre-existing formatting differences in `perps-core/src/orderbook_manager.rs` tests,
  which are outside this plan's crate scope.
- `cargo build --release --offline`: passed.

## Transport finding

The plan originally expected `tokio-tungstenite` to handle `permessage-deflate`. A live test showed
that a manually offered extension header completes the handshake, then fails on the first compressed
frame with `Reserved bits are non-zero`. Switching the Nado socket to `yawc` fixed the protocol
failure; both live tests then passed.

## Remaining environment-specific check

Database row persistence was not exercised because this verification did not use a configured
PostgreSQL instance. The production-facing client and shared manager path were exercised directly;
the existing `start` command calls the same `prewarm_streams` and `get_orderbook` methods.
