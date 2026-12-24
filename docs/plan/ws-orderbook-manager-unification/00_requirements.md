# Phase 0 - Requirements: WS Orderbook Manager Unification

## Retro warnings applied

Read `docs/retro.md` in full. No entry is directly about connection topology/sharding (all four
existing entries are about serde/schema parsing pitfalls for arcus/edgex specifically). Tangentially
relevant to whoever writes each per-exchange adapter's `parse_message`:
- Verify documented WS schemas against live frames before trusting them (arcus's `volume24hNotional`
  omission from its AsyncAPI spec).
- Model connection-control frames (e.g. arcus's `connected` message with no `channel`/`contents`)
  defensively, dispatch by message type before channel.
- A REST/WS envelope shape is not uniform across endpoints even within one exchange - verify each one.

None of these block this plan; they're implementation-time reminders for Phase 2+ adapter authors.

## Restated request

- Replace the 3 divergent, ad-hoc WS-orderbook-streaming mechanisms currently spread across 8
  exchanges (`StreamManager` for binance/aster/kucoin, 3 near-identical bespoke managers for
  risex/lighter/qfex, `OrderbookPushCache` for arcus/edgex) with **one generic engine type**,
  instantiated once per exchange with exchange-specific configuration.
- Cap symbols-per-physical-connection (`max_symbols_per_connection`), sharding overflow into
  additional connections instead of either "1 connection per symbol" (today's binance/aster/kucoin)
  or "1 unbounded connection for the whole symbol universe" (today's risex/lighter/qfex/arcus/edgex).
- Eliminate the reconnect churn observed live on arcus/edgex (5 reconnects per exchange during
  `start` warm-up, see `perps.log` analysis this session) by letting `start` hand the full,
  already-validated symbol list to each exchange's manager **at construction time** instead of
  discovering it one lazy `subscribe()` call at a time during the first batch cycle.
- Each exchange keeps its own instance and its own adapter implementation (wire-level connect/
  subscribe/parse) - this is explicitly **not** a single shared object multiplexing across exchanges.
- Delta-based exchanges (binance, aster, kucoin-to-be) keep using the existing `OrderbookManager`
  snapshot+gap-detection primitive for reconstruction, untouched - only the connection topology
  (1 task per symbol to shard-per-N-symbols) changes for them.
- This is a planning-only pass: Phase 0 + Phase 1 (architecture, no code, no function signatures).

## Unknowns

| Item | Status | Assumption / note |
|---|---|---|
| Crates affected | known | `perps-core` (new generic engine + adapter trait + shard logic), `perps-exchanges` (per-exchange adapter impls, replacing `StreamManager`/`RisexOrderbookManager`/`LighterOrderbookManager`/qfex's `OrderbookManager`/`OrderbookPushCache`), `src/commands/start.rs` (new `prewarm_streams` call site) |
| `IPerps`/`IPerpsStream` signature change | known | Adds one new **optional, default-no-op** trait method (working name `prewarm_streams`) - additive, not breaking; every existing REST-only client needs zero changes |
| Breaking vs backward-compatible | known | Backward-compatible by construction (default no-op method, existing `get_orderbook()` call sites unchanged - `subscribe()` on the new engine keeps working exactly like today's `OrderbookPushCache.subscribe()` for late/ad hoc symbols) |
| Symbol aliasing touched | known | No - this is purely a connection/caching layer under `get_orderbook()`; symbols arrive already normalized the same way they do today |
| DB migration / schema change | known | No - no new table, no repository change |
| New CLI command or flag | known | No - `start.rs` gains one internal call, no new flag; `max_symbols_per_connection` is a per-exchange constant, not user-facing config (see [OPEN] below) |
| Performance-sensitive | known | Yes - this is precisely the "reduce WS connection count, remove reconnect churn, cut warm-up latency" work; the whole point is a hot-path improvement at `start` launch |
| WebSocket streaming confirmed | known | Yes, explicitly - this entire plan **is** the WS streaming redesign, confirmed across the whole conversation that produced this plan |
| Field semantics (volume/turnover/OI/funding/timestamps) | known | Not touched - this plan only changes how `Orderbook` data reaches the cache, never what's in an `Orderbook`/`Ticker`/etc. |
| Per-exchange `max_symbols_per_connection` value | [OPEN] - must decide before Phase 2 implementation, not before Phase 1 | No exchange publishes a documented channel-per-connection limit (confirmed via `docs/ws-current-subscription.md` research). [ASSUMPTION] start with one conservative default (20, per the user's own instinct earlier in this conversation) applied uniformly, override per-exchange only if a real limit surfaces during that exchange's migration phase. |
| `add_symbols` (incremental subscribe on an already-open socket), any exchange | resolved - deferred everywhere, not exchange-specific | Verified this has no live call site: `start.rs:1591` reads `symbols_file` once at launch (no hot-reload), `serve`'s `AppState` (`src/commands/serve/state.rs`) only reads stored history from Postgres and never calls a live client's `get_orderbook()`, and every standalone CLI command already knows its full `--symbols` list before constructing a client. So no exchange ever actually needs to add a symbol to an already-open connection post-construction - `add_symbols` is deferred for **every** exchange in this plan (not just binance/aster), not built at all in Phases 2-6. The engine's debounce-batch-reconnect fallback (bounded to `max_symbols_per_connection` per shard) stays as the safety net for the theoretical case (aliasing mismatch, future caller) and doubles as `get_orderbook()`'s existing cache-miss-falls-back-to-REST behavior (`arcus/client.rs:376-382`) for anything outside the prewarmed set. |
| Gating mechanism per exchange (`ENABLE_ORDERBOOK_STREAMING` env var vs kucoin's compile-time `streaming` feature vs qfex's always-on singleton) | known - explicitly out of scope | User confirmed: leave exactly as-is. This plan touches only the connection/sharding/prewarm mechanism, never whether an exchange's streaming is enabled at all. |
| Reconstruction relocation for binance/aster (`OrderbookManager` logic moving into `stream_orderbooks`) | known - explicitly rejected | Discussed and resolved earlier in this conversation: do **not** move reconstruction logic. `StreamManager.orderbook_manager: Arc<OrderbookManager>` is already one shared, symbol-keyed instance per exchange - only the connection-topology (1 task/symbol to shard) changes. Reconstruction code is reused byte-for-byte. |

## Confirmed answers (from this conversation, prior to this Phase 0 write-up)

- One generic engine type, many per-exchange instances (not a cross-exchange singleton) - confirmed.
- Config knobs per instance: `max_symbols_per_connection`, `with_delta: bool`, `reconnect_delay`,
  `subscribe_debounce` - confirmed.
- Shard fill strategy: append-only bin-packing (fill shard 0 to cap, then shard 1, ...) - never
  hash-mod, since hash-mod reshuffles every existing shard's assignment as the symbol universe grows
  - confirmed (this was also the resolution for the earlier arcus/edgex-only sharding discussion).
- Per-exchange adapter surface: `connect_and_subscribe(symbols)`, `parse_message(raw)`, optional
  `add_symbols(&mut conn, new_symbols)` - confirmed.
- Eager pre-warm: engine constructor accepts `initial_symbols`, connects immediately, no debounce
  wait; `start.rs` needs a new hook to pass its already-validated per-exchange symbol list in before
  the batch loop starts - confirmed, this is this plan's second half.
- Mermaid diagrams required in the Phase 1 overview and/or phase docs - confirmed, user was explicit.

## Todo (this Phase 0 -> Phase 1 handoff)

1. Write `01_overview.md`: scope, architecture, diagrams, risks, the two `[OPEN]` items carried forward as explicit risk callouts.
2. Break implementation into sequenced, independently reviewable phase files (`02_phase_N_*.md`),
   ordered lowest-risk/closest-fit-first, hardest/newest-work-last.
3. Stop before Phase 2 (implementation) - this run covers Phase 0 + Phase 1 only, per this turn's
   explicit request.
