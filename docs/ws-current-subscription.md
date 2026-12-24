# Current WebSocket orderbook subscriptions

Updated 2026-09-12 by `ws-orderbook-manager-unification`.

All orderbook-backed clients now use `perps_core::WsOrderbookManager`. Each exchange
owns its adapter and cache; the engine handles subscription batching, connection shards,
reconnects, stale data, and task lifetime.

| Exchange | Adapter output | Symbols per connection | Existing gate |
|---|---|---:|---|
| Arcus | Complete book | 20 | `DATABASE_URL` plus `ENABLE_ORDERBOOK_STREAMING=true` |
| EdgeX | Complete book | 20 | Same |
| Lighter | Complete book, session-local nonce reconstruction | 20 | Same |
| RISEx | Complete book, session-local checksum reconstruction | 20 | Same |
| QFEX | Complete books at multiple resolutions | 20 | None; starts on prewarm or first read |
| Binance | Absolute-quantity deltas | 20 | `streaming` feature plus existing runtime gate |
| Aster | Absolute-quantity deltas | 20 | Same |
| KuCoin | Absolute-quantity deltas, per-topic contract conversion | 20 | Existing `streaming` feature gate |
| Extended | Snapshots and deltas | 1 | Existing runtime/feature gate and shared instance |
| Gravity | Complete book (`book.s`, full snapshot every push) | 20 | `DATABASE_URL` plus `ENABLE_ORDERBOOK_STREAMING=true` |

Extended also used the deleted manager, contrary to the original inventory. Its plumbing
now uses the engine with capacity 1, retaining its single-symbol protocol and reconstruction
configuration. Pacifica's disabled manager field uses the new type; streaming remains disabled.

## Startup and growth

`start` calls `IPerps::prewarm_streams` on the clients constructed inside the **liquidity
report worker**, before its processing loop. These are the clients that call `get_orderbook`;
the validation clients and separate ticker clients do not prewarm. Each override applies the
same symbol conversion as its orderbook read path; the engine deduplicates those keys.

An empty engine does not spawn tasks or require a Tokio runtime. A nonempty initial list,
or an explicit prewarm batch, assigns symbols immediately. Assignment fills the last shard
before adding another and never moves symbols out of completed shards. Late subscriptions
use a 500ms quiet period; only changed shards reconnect. Incremental subscription is deferred.

Arcus and EdgeX retain their existing shared caches. QFEX no longer has a process-wide
bootstrap that fetches and subscribes every market. Separate QFEX clients remain inert until
used; normal `start` operation prewarms only its liquidity client.

## Sessions and recovery

Adapters return owned streams of `OrderbookUpdate`. The stream owns the socket, mutable
parser/reconstruction state, heartbeat timers, and outgoing control writes. Dropping a session
also drops that state and socket. Existing `IPerpsStream` and `OrderbookStreamer` parsers are
reused through `FullOrderbookAdapter` and `DeltaOrderbookAdapter`; QFEX supplies its own
multi-resolution adapter. This avoids exposing protocol-specific control frames to the engine.

An error, EOF, or inactivity timeout invalidates only that shard, resets its reconstruction
state, and reconnects after the configured delay. Replacement waits for the old task to stop
before resetting state. Dropping the engine cancels its driver and every shard task.

For Binance, Aster, and KuCoin, one symbol-keyed `OrderbookManager` per engine continues to
perform reconstruction. Its production code is unchanged. Reads fetch REST snapshots on a
miss or stale book while WS updates buffer, retaining the previous 1s synchronization waits
before fetching and before applying a snapshot. Concurrent reads share a per-symbol refill
lock. A snapshot fetched across a reconnect, or before connection establishment, cannot
initialize the replacement session. It may still satisfy its original REST caller. Fresh
stream snapshots directly initialize Extended. Complete-book adapters become ready on their
next complete book. Cached reads are clipped without truncating stored books; depth 0 keeps
all available levels.

## Verification

Deterministic engine tests cover sharding, duplicate subscriptions, delayed growth, inert
construction, cache expiry, session shutdown, isolated control writes, snapshot replay,
concurrent refill, and reconnect races. Exchange fixtures cover KuCoin's interleaved contracts
with different multipliers, Lighter nonce state, RISEx reconstruction, and QFEX resolutions.

A read-only live harness is available without a database:

```sh
cargo run --example orderbook_shards -- --symbols-file symbols.txt
```

It validates markets, prewarms clients, and reads books at two times while engine logs expose
connection assignments and reconnects. REST fallback means a successful read alone does not
prove WS health: inspect the connection logs too. See the plan's `progress.md` for actual
validation results and outstanding limitations. The default cap of 20 remains a configurable
conservative choice, not a verified published limit for every exchange.
