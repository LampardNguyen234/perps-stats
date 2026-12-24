# Phase 2 - Migrate edgex + arcus, wire start.rs pre-warm

> Implementation correction (2026-09-12): the active orderbook clients live in the liquidity
> report worker, so prewarm is wired there. The old standalone WS task is not the consumer.
> Adapters use owned typed streams for session state and control writes. Extended and Pacifica
> also referenced the old manager; their plumbing was migrated while preserving their gates
> and Extended's one-symbol connection capacity. See `progress.md` and
> `../../ws-current-subscription.md` for the implemented design and verification results.

## Goal

Prove the new engine out on the two exchanges closest to its target shape, and land the `start.rs`
pre-warm call site every later phase reuses unmodified.

## Files to create or modify

- `crates/perps-exchanges/src/edgex/client.rs`, `crates/perps-exchanges/src/arcus/client.rs`: replace
  `OrderbookPushCache` construction with the new generic engine (`with_delta = false` for both -
  each already yields a complete, ready-to-use `Orderbook` per update, per
  `crates/perps-core/src/orderbook_cache.rs`'s existing doc comment rationale); implement the small
  adapter trait for each, thin wrappers over the existing `connect_and_subscribe` in
  `crates/perps-exchanges/src/edgex/ws_client.rs` and `crates/perps-exchanges/src/arcus/ws_client.rs`
  - no wire-parsing logic changes, just relocating the connect/subscribe call behind the adapter
  trait.
- `crates/perps-exchanges/src/edgex/client.rs:375` / `crates/perps-exchanges/src/arcus/client.rs:561`
  equivalents: `get_orderbook()`'s lazy `cache.subscribe(&normalized)` call stays for late/ad hoc
  symbols; it's no longer the *only* path once pre-warm lands.
- Override `prewarm_streams` on `EdgexClient`/`ArcusClient`: forwards the given symbol list into the
  engine's eager-init constructor path.
- edgex's adapter session answers the exchange's application-level JSON `ping` with a `pong` on the
  same socket (`crates/perps-exchanges/src/edgex/ws_client.rs:494-498`, relocated behind the
  adapter's session object per `02_phase_1_core_engine.md`, not dropped) in addition to the
  transport-level ping/pong already handled by the WS library (`:646-652`).
- `src/commands/start.rs`: after symbol validation, before the batch-report loop, call
  `client.prewarm_streams(&validated_symbols)` once per exchange, **on the same client instance the
  WS streaming task (`src/commands/start.rs:234`, `spawn_websocket_streaming_task`'s
  `rest_client`) already holds** - not on `validate_symbols`'s throwaway client (`:135`), and not on
  the independent client instances the klines (`:589`), liquidity (`:1093`), or ticker (`:1354`)
  report loops construct for themselves. Default no-op for every not-yet-migrated or REST-only
  exchange, so this is safe to land now for all 8 factory exchanges at once.
- `crates/perps-core/src/orderbook_cache.rs`: deleted once both call sites are moved (no other
  exchange depends on it after this phase).

## Key decisions made

- `max_symbols_per_connection` starting value for both: 20 (see `01_overview.md` risk item; this is
  where a real limit, if discovered during live testing, gets corrected).
- No behavior change to wire-level parsing - this phase is purely "move the orchestration, keep the
  parsing."

## Dependencies on other phases

Depends on Phase 1 (core engine must exist). Nothing later depends on edgex/arcus specifically, but
the `start.rs` pre-warm call site landed here is reused verbatim by every subsequent phase.

## Definition of done

- `cargo check -p perps-exchanges` and `cargo build --release` clean.
- Live `start --exchanges edgex,arcus --symbols-file symbols.txt` smoke test (same method used
  earlier this session): connection count in `perps.log` matches
  `ceil(validated_symbol_count / max_symbols_per_connection)` per exchange, with **zero** reconnects
  during warm-up (compare directly against the 5-reconnects-per-exchange baseline captured this
  session).
- `orderbook_cache.rs` and its old test module are gone; no remaining references anywhere in the
  workspace (`grep -rl OrderbookPushCache` returns nothing).
- `docs/plan/ws-orderbook-manager-unification/progress.md` updated.
