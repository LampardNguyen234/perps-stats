# Phase 1 - Architecture Overview: WS Orderbook Manager Unification

> Implementation correction (2026-09-12): the active orderbook clients live in the liquidity
> report worker, so prewarm is wired there. The old standalone WS task is not the consumer.
> Adapters use owned typed streams for session state and control writes. Extended and Pacifica
> also referenced the old manager; their plumbing was migrated while preserving their gates
> and Extended's one-symbol connection capacity. See `progress.md` and
> `../../ws-current-subscription.md` for the implemented design and verification results.

## Scope

- **`perps-core`**: new generic engine type (working name `WsOrderbookManager`), a small per-exchange
  adapter trait, and one new optional `IPerps` trait method (`prewarm_streams`, default no-op). The
  existing `OrderbookManager` (snapshot+delta reconstruction primitive, currently buried inside
  `crates/perps-core/src/stream_manager.rs`) is reused as-is, just called from a different place.
- **`perps-exchanges`**: 8 adapter implementations, one per in-scope exchange, replacing today's
  `StreamManager`-backed clients (binance, aster, kucoin), 3 bespoke managers (risex, lighter, qfex),
  and `OrderbookPushCache`-backed clients (arcus, edgex). No changes to REST-only exchanges.
- **`src/commands/start.rs`**: one new call site, `client.prewarm_streams(&validated_symbols)`, once
  per exchange, right after symbol validation and before the batch-report loop starts.
- Not in scope: DB schema, symbol aliasing, CLI flags, REST-only exchanges (`bybit`, `hyperliquid`,
  `paradex`, `extended`, `gravity`, `hibachi`, `hotstuff`, `nado`, `pacifica`, `tradexyz`), streaming
  gate mechanism per exchange (stays exactly as today per explicit user decision).

## Why one generic engine, not three patched-up ones

Today's three mechanisms differ only in **how a connection is grown and torn down** - not in what
they're fundamentally doing (cache the latest orderbook per symbol, keyed by a background WS task).
`docs/ws-current-subscription.md` (this session) shows:
- risex, lighter, qfex hand-write the same ~150 lines three times: one connection, incremental
  subscribe frame on an already-open socket, reconnect only on fault.
- `StreamManager` (binance, aster, kucoin) always opens a fresh connection per symbol - its own
  `Arc<OrderbookManager>` is already one shared, symbol-keyed instance, so the reconstruction logic
  was never the problem, only the 1-task-per-symbol connection strategy.
- `OrderbookPushCache` (arcus, edgex) is closest to the target shape already, it just lacks a cap and
  discovers symbols lazily (see "eager pre-warm" below).

Collapsing all three into one generic type with a small per-exchange adapter removes duplicated
orchestration code and gives every exchange the sharding + reconnect + pre-warm behavior for free,
while each exchange still owns 100% of its own wire-level parsing (no cross-exchange behavior
coupling, no shared runtime object).

## Architecture

```mermaid
flowchart TB
    subgraph startcmd["start command"]
        VAL["Validate symbols per exchange<br/>e.g. 25 of 32 for arcus"]
    end

    subgraph engine["Generic engine (perps-core) - one instance per exchange"]
        CFG["Config: max_symbols_per_connection,<br/>with_delta, reconnect_delay, subscribe_debounce"]
        SHARDS["Shard list<br/>append-only bin-packing"]
        CACHE[("Shared cache<br/>symbol to Orderbook")]
        RECON["OrderbookManager<br/>snapshot + delta reconstruction<br/>used only when with_delta = true"]
    end

    subgraph adapter["Per-exchange adapter (perps-exchanges)<br/>owns session state, heartbeats, control frames"]
        CONN["connect_and_subscribe(symbols)"]
        PARSE["session.parse_message(raw)<br/>-> Full(Orderbook) or Delta(DepthUpdate)<br/>+ optional outbound control frame"]
        ADD["add_symbols(conn, new_symbols)<br/>optional, protocol-dependent"]
    end

    VAL -->|"prewarm_streams(all_validated_symbols)"| engine
    SHARDS -->|"one connection per shard"| CONN
    CONN --> PARSE
    PARSE -->|"Full"| CACHE
    PARSE -->|"Delta"| RECON
    RECON --> CACHE
    SHARDS -.->|"symbol lands in existing open shard,<br/>protocol supports it"| ADD
```

## Shard assignment (symbol growth over time)

```mermaid
flowchart LR
    A["Symbol arrives<br/>(prewarm batch or late subscribe)"] --> B{"Room in an<br/>existing shard?"}
    B -->|"yes"| C{"Adapter implements<br/>add_symbols?"}
    C -->|"yes"| D["Send incremental subscribe<br/>frame on the live socket<br/>no reconnect"]
    C -->|"no"| E["Debounce window,<br/>then abort + reconnect<br/>that shard with its full set"]
    B -->|"no, all shards full"| F["Open a new shard<br/>connect_and_subscribe(new shard's symbols)"]
```

Bin-packing is **append-only, arrival-order** (fill shard 0 to `max_symbols_per_connection`, then
shard 1, ...) - never hash-mod. Hash-mod re-buckets every existing symbol whenever the total grows,
which would reconnect already-stable shards for no reason; append-only never touches a shard once
it's full.

## Eager pre-warm vs lazy discovery (the actual fix for the reconnect-churn bug)

The reconnect churn measured live on arcus/edgex (5 reconnects each, `perps.log` this session) was
never a debounce-tuning problem - `subscribe()` today only fires lazily, one call at a time, from
inside `get_orderbook()` (`crates/perps-exchanges/src/arcus/client.rs:375`,
`crates/perps-exchanges/src/edgex/client.rs:561`). `start` already has every exchange's full,
validated symbol list *before* the batch loop begins - handing that list to the engine at
construction time removes the trickle entirely, rather than reducing it.

```mermaid
sequenceDiagram
    participant Start as start command
    participant Client as Exchange client
    participant Engine as Generic engine
    participant Shard as Shard driver task
    participant WS as Exchange WS

    Start->>Start: validate symbols (e.g. 25 of 32 for arcus)<br/>(via a throwaway client, discarded after validation)
    Start->>Client: construct the ONE client instance used for streaming<br/>(the same instance start.rs's WS spawn task holds -<br/>never the validation client, never a report task's own instance)
    Start->>Client: prewarm_streams(validated_symbols)
    Client->>Engine: new(adapter, config, initial_symbols)
    Engine->>Engine: bin-pack into shards immediately
    par every shard, in parallel
        Engine->>Shard: spawn driver(shard_symbols)
        Shard->>WS: connect_and_subscribe(shard_symbols)
        WS-->>Shard: orderbook updates
        Shard->>Engine: write into shared cache
    end
    Note over Start,WS: one connect per shard, no debounce wait, no reconnect churn

    Start->>Client: get_orderbook(symbol) - later, in the batch loop
    Client->>Engine: cache lookup
    Engine-->>Client: Orderbook (already warm)

    Note over Start,WS: genuinely late / ad hoc symbol (e.g. serve API, not in start's list)
    Start->>Client: get_orderbook(new_symbol)
    Client->>Engine: subscribe(new_symbol)
    Engine->>Engine: debounce window, then shard assignment as above
```

## Reconnect behavior (uniform across every exchange, per shard)

```mermaid
stateDiagram-v2
    [*] --> Connected
    Connected --> Connected: message received, parsed, cache updated
    Connected --> Erred: WS error / close / inactivity timeout
    Erred --> Stale: mark this shard's symbols stale in the cache
    Stale --> Waiting: sleep(reconnect_delay)
    Waiting --> Reconnecting: connect_and_subscribe(shard_symbols)
    Reconnecting --> Connected: success
    Reconnecting --> Waiting: failure, retry
```

Blast radius of any single connection fault is bounded to that shard's `max_symbols_per_connection`
symbols, never the whole exchange - a direct improvement over today's `StreamManager` (per-symbol,
but reconnect is dead code - `crates/perps-core/src/stream_manager.rs:445,461` `TODO`) and today's
`OrderbookPushCache` (whole-exchange reconnect on any error).

`Stale` is a label, not a recovery mechanism - nothing proactively fetches a fresh snapshot on
reconnect. It clears the same way it does today: the *next* `get_orderbook(symbol, depth, fallback)`
call finds the cache stale and invokes the REST fallback (`stream_manager.rs:183-296`'s existing
contract, reused unchanged - see `02_phase_1_core_engine.md`). For `with_delta = false` exchanges a
fresh `Full` message from the reconnected socket clears it directly; no REST fallback is involved
there.

## Delta vs snapshot data path

```mermaid
flowchart TD
    MSG["Raw WS message"] --> PARSE["adapter.parse_message(raw)"]
    PARSE -->|"Full(Orderbook)<br/>edgex, arcus, lighter, risex, qfex"| DIRECT["Write directly to shared cache"]
    PARSE -->|"Delta(DepthUpdate)<br/>binance, aster, kucoin"| OM["OrderbookManager.apply_snapshot / apply_update<br/>existing, unchanged, symbol-keyed"]
    OM -->|"reconstructed Orderbook"| DIRECT
    DIRECT --> CACHE[("Shared cache: symbol to Orderbook")]
```

`with_delta` is a config flag, not a code fork the adapter author has to think about beyond it: the
engine owns the branch, the adapter only ever returns `Full` or `Delta` from `parse_message`.

## Key architectural decisions

- **Crate placement**: generic engine + adapter trait live in `perps-core` (shared, protocol-agnostic
  orchestration); each adapter implementation lives in its own exchange module in `perps-exchanges`,
  same placement convention as today's clients.
- **`prewarm_streams` as a default-no-op `IPerps` method**, not a new parallel trait: keeps `start.rs`
  able to call it uniformly across every exchange (REST-only ones inherit the no-op) without a
  downcast or an `Option<dyn Any>` dance. Additive, non-breaking.
- **Reconstruction untouched for binance/aster**: `StreamManager.orderbook_manager: Arc<OrderbookManager>`
  is already one shared, symbol-keyed instance (`crates/perps-core/src/stream_manager.rs:91`,
  `apply_snapshot(symbol, ...)` / `apply_update(symbol, ...)`). Only the connection-topology changes
  (1 task/symbol to shard-per-N); this was explicitly discussed and decided earlier in this
  conversation specifically to avoid risking correctness on the two most-used exchanges.
- **No hash-mod sharding** (see above) - append-only bin-packing only.
- **`add_symbols` is deferred for every exchange, not just binance/aster.** Verified no call site in
  this codebase ever adds a symbol after a manager is constructed: `start.rs` reads its symbols file
  once at launch (no hot-reload), `serve` never touches a live exchange client (its handlers read
  stored history from Postgres only), and standalone CLI commands already know their full symbol
  list up front. So the adapter trait's optional `add_symbols` method is simply not implemented for
  any exchange in Phases 2-6 - the debounce-batch-reconnect fallback (bounded to one shard) is the
  only growth path needed, and doubles as the safety net for the theoretical case (aliasing mismatch,
  a future caller) alongside `get_orderbook()`'s existing cache-miss-falls-back-to-REST behavior.
- **Gating stays untouched** per explicit user decision - this plan is the connection/sharding/prewarm
  mechanism only, not exchange-level enable/disable policy.

## Risks

- **[OPEN] `max_symbols_per_connection` value is unverified against any real exchange limit.** No
  exchange documents one (confirmed via `docs/ws-current-subscription.md`). [ASSUMPTION] ship with a
  conservative default (20) and treat any exchange-specific correction as a one-line config change
  discovered during that exchange's own migration phase, not a blocking unknown for the whole plan.
- **`add_symbols` deferred everywhere (resolved, not open).** Verified no exchange needs it given
  `start`'s static per-launch symbol list, `serve`'s DB-only reads, and standalone commands' upfront
  symbol lists (see Phase 0). If a future caller ever does add a symbol post-construction, that shard
  reconnects (bounded to `max_symbols_per_connection` symbols) rather than growing in place - a
  large improvement over today's unbounded per-symbol churn even in that untested-in-practice case.
- **kucoin is net-new work, not a port** (remove the hard-coded single-symbol restriction, build a
  real multi-topic-per-socket subscribe loop, `with_delta = true` since level2 is incremental per
  the existing code's own comment). Sequenced last among the exchange migrations for this reason.
- **Binance/aster migration touches the two highest-traffic exchanges.** Mitigated by explicitly not
  touching reconstruction logic (see above) and by sequencing them after edgex/arcus/lighter/risex/qfex
  have already proven the engine out in this same conversation's risk ordering.
- **`StreamManager`, `RisexOrderbookManager`, `LighterOrderbookManager`, and qfex's own
  `OrderbookManager` struct can only be deleted once every one of their subscribers has migrated** -
  deletion is deliberately the last phase, not bundled into each migration, so a partially-migrated
  state never leaves a dangling caller.
- **[Resolved by review] Adapter trait needed session state, not just a stateless parser.** edgex
  answers an application-level ping/pong on the same socket
  (`crates/perps-exchanges/src/edgex/ws_client.rs:494-498`); lighter carries per-connection
  reconstruction state and a keepalive timer across messages
  (`crates/perps-exchanges/src/lighter/ws_client.rs:279,293`). Fixed in `02_phase_1_core_engine.md`:
  adapter owns a per-connection session object, may emit outbound control frames, owns its own
  heartbeat timer.
- **[Resolved by review] kucoin's parser is keyed to one symbol/contract per connection, not
  per-topic.** `crates/perps-exchanges/src/kucoin/ws_client.rs:614` looks up contract info once for
  the connection's single symbol; naively reusing it for multi-topic-per-socket would mislabel other
  markets' updates and apply the wrong quantity multiplier. Fixed in
  `02_phase_6_kucoin.md`: routing dispatches each inbound message by its topic to the correct symbol,
  contract lookup happens per-symbol, not once per connection.
- **[Resolved by review] `start.rs` constructs a client per call site, not once per exchange** -
  a throwaway client in `validate_symbols` (`src/commands/start.rs:135`), a separate instance for the
  WS streaming task (`:234`), and independent instances inside the klines (`:589`), liquidity
  (`:1093`), and ticker (`:1354`) report loops. `prewarm_streams` must be called on the one instance
  the WS streaming task holds - calling it elsewhere either no-ops uselessly or, if engine
  construction weren't lazy, could open redundant connections per call site. Fixed by pinning the
  call site explicitly (see the pre-warm sequence diagram above) and by requiring engine construction
  be inert until `prewarm_streams`/`subscribe()` is actually called (see qfex fix below).
- **[Resolved by review] qfex's current process-wide singleton (`OnceLock`, first-caller-wins) exists
  precisely because any of those five call sites could construct a `QfexClient` first** - removing
  the singleton without also making engine construction lazy would mean every one of those five
  independent constructions opens its own WS connection instead of sharing one. Fixed in
  `02_phase_4_risex_qfex.md`: the generic engine opens no connection until `prewarm_streams` or
  `subscribe()` is explicitly called, so only the one pinned WS-streaming-task instance ever
  connects; the other four constructions stay fully inert (no singleton needed). qfex's
  `prewarm_streams` also switches from "every known symbol" to the same validated-symbols-only list
  every other exchange uses, so its connection count matches the same shard math as everyone else.

## Phase sequencing

```mermaid
flowchart LR
    P1["Phase 1<br/>Core engine + adapter trait<br/>+ prewarm hook (perps-core)"] --> P2["Phase 2<br/>Migrate edgex + arcus<br/>+ wire start.rs prewarm"]
    P2 --> P3["Phase 3<br/>Migrate lighter"]
    P3 --> P4["Phase 4<br/>Migrate risex + qfex"]
    P4 --> P5["Phase 5<br/>Migrate binance + aster<br/>topology only"]
    P5 --> P6["Phase 6<br/>kucoin new adapter<br/>protocol fix + delta"]
    P6 --> P7["Phase 7<br/>Delete StreamManager +<br/>3 bespoke managers<br/>full-fleet smoke test"]
```

Ordered lowest-risk/closest-fit first (edgex, arcus, lighter already shaped almost exactly right),
hardest/newest work last (kucoin needs a real protocol fix, not a port); binance/aster sit after the
lower-stakes exchanges have already proven the engine, before kucoin needs the same
delta-reconstruction wiring pattern. Cleanup is strictly last so no phase ever leaves a dangling
caller to a deleted type.

## Todo (prioritized)

1. Phase 2 (`02_phase_1_core_engine.md`): generic engine + adapter trait + `prewarm_streams` hook in
   `perps-core`. No exchange touched yet.
2. Phase 3 (`02_phase_2_edgex_arcus.md`): migrate edgex + arcus onto the new engine (closest fit,
   lowest risk); wire `start.rs`'s `prewarm_streams` call site here, ready for every later migration.
3. Phase 4 (`02_phase_3_lighter.md`): migrate lighter.
4. Phase 5 (`02_phase_4_risex_qfex.md`): migrate risex + qfex.
5. Phase 6 (`02_phase_5_binance_aster.md`): migrate binance + aster (topology-only change).
6. Phase 7 (`02_phase_6_kucoin.md`): kucoin new adapter (protocol fix + delta reconstruction).
7. Phase 8 (`02_phase_7_cleanup.md`): delete `StreamManager` + 3 bespoke managers; full 8-exchange
   `start` smoke test; confirm connection counts and zero unexpected reconnects in `perps.log`.
