# Phase 6 - kucoin (new adapter work, not a port)

## Goal

Give kucoin a real multi-symbol adapter - unlike every other exchange in this plan, kucoin's current
code has a self-imposed restriction that must be removed before sharding can apply at all.

## Files to create or modify

- `crates/perps-exchanges/src/kucoin/ws_client.rs`: `stream_depth_updates` currently hard-rejects
  more than one symbol (`crates/perps-exchanges/src/kucoin/ws_client.rs:607`,
  `if symbols.len() != 1 { return Err(...) }`) even though the underlying per-topic
  `self.subscribe(&mut ws_stream, topic, ...)` call already works on one open socket for multiple
  topics (same shape as edgex's `connect_and_subscribe`). This phase removes the restriction and
  loops the existing subscribe call once per symbol on one connection.
- **This is more than lifting the restriction** - today's single-symbol code path captures one
  `symbol` and does one `contract_cache.get(symbol)` lookup for the *entire connection*
  (`crates/perps-exchanges/src/kucoin/ws_client.rs:614-628`). Naively reusing that shape for N
  topics on one socket would label every inbound message with whichever symbol was captured at setup
  and apply that symbol's quantity multiplier to every other market's updates too. This phase adds
  topic-to-symbol dispatch (each inbound message's topic, e.g.
  `/contractMarket/level2:<symbol>`, is parsed to recover which symbol it belongs to) and moves the
  contract lookup to per-message (or per-symbol, cached), not once at connection setup.
- Adapter's `parse_message` wraps the existing level2 message handling, returns `Delta(DepthUpdate)`
  (`with_delta = true` - KuCoin's level2 topic is incremental, per the existing code's own comment at
  `crates/perps-exchanges/src/kucoin/ws_client.rs:492`: "requires incremental update handling").
- `crates/perps-exchanges/src/kucoin/client.rs`: replace the `#[cfg(feature = "streaming")]`-gated
  `StreamManager` construction (`crates/perps-exchanges/src/kucoin/client.rs:110`) with the generic
  engine - gating mechanism itself (the compile-time feature flag) stays exactly as-is per the
  explicit out-of-scope decision, only what's constructed *behind* the gate changes.
- `add_symbols` is **not implemented** (deferred plan-wide per `00_requirements.md` - verified no
  call site ever adds a symbol post-construction), even though the multi-topic-per-socket work above
  would make it straightforward to add later.

## Key decisions made

- kucoin is sequenced last among exchange migrations because it requires genuinely new WS-protocol
  code (removing a real restriction, not just relocating already-working logic), unlike every other
  phase in this plan.
- `with_delta = true`, reusing the same `OrderbookManager` primitive as binance/aster (shared,
  symbol-keyed, unchanged).
- `max_symbols_per_connection` starting value: 20 (same default; correct if KuCoin's real per-socket
  topic limit surfaces during this phase's testing).

## Dependencies on other phases

Depends on Phase 1 (core engine). Should land after Phase 5, since it reuses the same
delta-reconstruction wiring pattern established there and benefits from any lessons learned fixing
binance/aster's reconnect behavior.

## Definition of done

- `cargo check -p perps-exchanges` and `cargo build --release` clean, `streaming` feature both
  enabled and disabled (`cargo build --no-default-features` equivalent for `perps-exchanges`, or the
  project's existing convention for testing the feature flag off).
- Live smoke test with `streaming` feature enabled: kucoin opens `ceil(symbol_count / 20)`
  connections instead of one per symbol, level2 reconstruction produces valid (non-crossed, sorted)
  orderbooks matching pre-migration behavior for a handful of symbols.
- Deterministic unit test: interleave two symbols' raw messages on one fake connection, using two
  contracts with **different quantity multipliers** - assert each symbol's `Orderbook` uses its own
  contract's multiplier and neither symbol's data leaks into the other's. Sorted/uncrossed alone
  can't catch a mislabeled-symbol or wrong-multiplier bug (both produce individually valid books).
- `docs/plan/ws-orderbook-manager-unification/progress.md` updated.
- This is the last phase with any exchange still depending on `StreamManager` - after this phase,
  `StreamManager` has zero remaining callers, enabling Phase 7's deletion.
