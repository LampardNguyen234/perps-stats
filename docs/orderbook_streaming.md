# Orderbook Streaming Architecture

## Core Flow (OrderbookManager)

All WS-capable exchanges go through the same pipeline:

```
WS Message → convert_to_depth_update() → process_depth_update()
                                              ├── is_snapshot=true  → apply_snapshot()  [clears book, loads levels, replays buffer]
                                              └── is_snapshot=false → apply_delta()     [buffer → stale check → continuity check → apply]
```

### apply_snapshot()

1. Acquires snapshot lock (serializes with apply_delta)
2. Clears all bids/asks
3. Loads snapshot levels (filters qty <= 0)
4. Sets `last_update_id` to snapshot's sequence
5. Replays buffered events where `final_update_id >= last_update_id`
   - Events with `final_update_id < last_update_id` are skipped (already reflected in snapshot)
   - Straddling events (`U <= lastUpdateId AND u >= lastUpdateId`) are replayed

### apply_delta()

1. **Always buffer first** (circular buffer, size depends on exchange config)
2. **No snapshot yet** (`last_update_id=0`): buffer only, don't apply
3. **Staleness check**: drop if `final_update_id < last_update_id`
4. **Continuity check**: if `previous_id != 0` and `previous_id != last_update_id`, return error (gap detected)
5. **Apply** via `apply_delta_internal()`
6. **Bid-ask invariant check**: if `best_bid >= best_ask` after applying, invalidate the book (`clear bids/asks`, `last_update_id=0`) and return error — triggers re-snapshot on next `get_orderbook()` call

### apply_delta_internal() — Quantity Modes

- `is_incremental_delta=false` (all current exchanges): `new_qty = level.qty` (absolute replacement; qty=0 removes level)
- `is_incremental_delta=true` (reserved for future use): `new_qty = existing_qty + level.qty` (additive; qty<=0 removes level)

### Bid-Ask Invariant Enforcement

Two layers of protection:

1. **`apply_delta_internal()`**: Diagnostic logging only — warns if `best_bid >= best_ask` with top 5 bids/asks for debugging. No data modification (transient crossings during snapshot replay can self-heal as later buffered events are applied).

2. **`apply_delta()`**: Enforcement — after applying a live delta, if `best_bid >= best_ask`, the book is **invalidated** (bids/asks cleared, `last_update_id` reset to 0). This forces the OrderbookManager back into buffering mode, and the next `get_orderbook()` call triggers a fresh REST snapshot.

### OrderbookManager Configs

| Exchange | Buffer Size |
|---|---|
| Binance / Aster | 100 |
| Extended | 1000 |
| KuCoin | 100000 |
| All others | 100 |

---

## Per-Exchange Breakdown

### Binance

| Property | Value |
|---|---|
| **URL** | `wss://fstream.binance.com` |
| **Connections** | Combined stream (`/stream?streams=sym1@depth@500ms/sym2@depth@500ms/...`) |
| **is_incremental_delta** | `false` (absolute quantities for changed levels) |
| **Snapshot trigger** | REST only — WS sends deltas only (`is_snapshot=false`) |
| **Delta format** | Changed levels with absolute qty; qty=0 removes level |
| **Sequence** | `first_update_id` (U), `final_update_id` (u) |
| **previous_id** | `previous_update_id` (pu) — enables gap detection |
| **Snapshot frequency** | REST fetch on first subscription + on gap detection |
| **Ping** | Responds to native `Message::Ping` with `Message::Pong` |
| **Special** | Combined stream wrapper: `{"stream":"...","data":{...}}` |

**Correctness notes:**
- Classic snapshot+delta model: REST snapshot bootstraps the book, WS deltas maintain it.
- `previous_update_id` (pu) enables continuity checking — if `pu != last_update_id`, a gap is detected.
- Depth updates at 500ms intervals.
- 24hrTicker stream does NOT include best bid/ask (orderbook stream required for bid/ask).

### Aster

| Property | Value |
|---|---|
| **URL** | `wss://fstream.asterdex.com` |
| **Connections** | Combined stream (identical to Binance) |
| **is_incremental_delta** | `false` |
| **Snapshot trigger** | REST only — WS sends deltas only |
| **Delta format** | Identical to Binance |
| **Sequence** | `first_update_id` (U), `final_update_id` (u) |
| **previous_id** | `previous_update_id` (pu) — enables gap detection |
| **Snapshot frequency** | REST fetch on first subscription + on gap detection |
| **Ping** | Responds to native `Message::Ping` with `Message::Pong` |
| **Special** | Binance-compatible API; same combined stream wrapper format |

**Correctness notes:**
- Fully Binance-compatible protocol — same delta format, same sequence fields, same gap detection.
- Depth updates fixed at 500ms.

### Extended

| Property | Value |
|---|---|
| **URL** | `wss://api.starknet.extended.exchange/stream.extended.exchange/v1/orderbooks/{MARKET}` |
| **Connections** | One per symbol (market-specific URLs) |
| **is_incremental_delta** | `false` (absolute quantities for changed levels) |
| **Snapshot trigger** | `update_type == "SNAPSHOT"` field in message |
| **Delta format** | `update_type == "DELTA"` — only changed levels, absolute qty |
| **Sequence** | Millisecond timestamps (`seq` field) |
| **previous_id** | `0` (no gap detection) |
| **Negative qty** | Clamped to 0 at conversion (Extended's removal signal) |
| **Snapshot frequency** | First message + every ~60s on WS |
| **Ping** | Server pings every 15s, expects pong within 10s |
| **Special** | Requires `User-Agent` header or 403 Forbidden |

**Correctness notes:**
- Between snapshots (~60s), stale levels can linger if removal deltas are missed.
- Periodic WS snapshots self-heal any drift.
- Gap detection (`previous_id`) is not used because REST snapshot fallback in `get_orderbook()` sets a different `last_update_id` than the WS stream tracks, causing false gap errors.
- Extended sends negative quantities in delta messages to signal level removal — these are clamped to zero before reaching OrderbookManager.
- **Known issue (fixed):** When ticker and liquidity tasks used separate clients, each created independent WS connections + REST snapshots for the same symbol, causing divergent orderbook state and bid-ask violations. Fixed by sharing a single client per exchange across all tasks.

### Lighter

| Property | Value |
|---|---|
| **URL** | `wss://mainnet.zklighter.elliot.ai/stream` |
| **Connections** | Shared (multiple symbols on one WS via channels) |
| **is_incremental_delta** | `false` (absolute replacement) |
| **Snapshot trigger** | First message per `market_id` (tracked via `HashSet<u64>`) |
| **Delta format** | Subsequent messages — small level updates (1-6 levels), absolute qty |
| **Sequence** | Monotonic counter incremented per message |
| **previous_id** | `0` |
| **Snapshot frequency** | Once per market at subscription time |
| **Ping** | Client sends native WS ping every 30s |
| **Special** | Market ID fetched from REST API; subscribe per `order_book/{market_id}` channel |

**Correctness notes:**
- First message per market is a full snapshot (thousands of levels). All subsequent messages are small delta updates with absolute quantities.
- The `seen_first: HashSet<u64>` tracks which market IDs have received their initial snapshot. `HashSet::insert()` returns `true` on first insert (= snapshot), `false` on subsequent (= delta).
- No periodic re-snapshots — relies on the initial snapshot plus absolute-quantity deltas to maintain correctness.

### Pacifica

| Property | Value |
|---|---|
| **URL** | `wss://ws.pacifica.fi/ws` |
| **Connections** | One per symbol |
| **is_incremental_delta** | `false` |
| **Snapshot trigger** | Always `true` — every message is a full book (10 levels/side) |
| **Sequence** | `sequence` field, fallback to `timestamp` |
| **previous_id** | `0` |
| **Snapshot frequency** | Every message (~250ms) |
| **Ping** | JSON `{"method":"ping"}`, server responds `{"channel":"pong"}` |
| **Special** | Subscribe with `{"method":"subscribe","params":{"source":"book","symbol":"...","agg_level":10}}` |

**Correctness notes:**
- Full snapshot every message — no state drift possible.
- Connection closes after 60s of inactivity or 24h of continuous connection.

### Hyperliquid

| Property | Value |
|---|---|
| **URL** | `wss://api.hyperliquid.xyz/ws` |
| **Connections** | Shared (all symbols on one WS) |
| **is_incremental_delta** | `false` |
| **Snapshot trigger** | Always `true` — every message is full book |
| **Sequence** | Timestamp in milliseconds |
| **previous_id** | `0` |
| **Snapshot frequency** | Every message |
| **Ping** | Client sends native WS ping every 20s |
| **Special** | Subscribe with `{"method":"subscribe","subscription":{"type":"l2Book","coin":"BTC"}}` |

**Correctness notes:**
- Full snapshot every message — no state drift possible.
- Levels format: `levels[0]` = bids, `levels[1]` = asks (array of `[price, size, num_orders]`).

### Paradex

| Property | Value |
|---|---|
| **URL** | `wss://ws.api.prod.paradex.trade/v1` |
| **Connections** | Shared (all symbols on one WS) |
| **is_incremental_delta** | `false` |
| **Snapshot trigger** | Always `true` — every message is full book (15 levels/side) |
| **Sequence** | `last_updated_at` timestamp |
| **previous_id** | `0` |
| **Snapshot frequency** | Every 50-100ms |
| **Ping** | Text-based: server sends `{"type":"ping"}`, client responds `{"msg_type":"pong"}` |
| **Special** | Subscribe with `{"method":"SUBSCRIBE","params":{"channel":"order_book","market":"BTC-USD-PERP"}}` |

**Correctness notes:**
- Full snapshot every message — no state drift possible.
- Uses `(price_string, quantity_string)` tuples instead of structured level objects.

### Gravity

| Property | Value |
|---|---|
| **URL** | `wss://market-data.grvt.io/ws/full` |
| **Connections** | Shared (all symbols on one WS) |
| **is_incremental_delta** | `false` |
| **Snapshot trigger** | Always `true` (uses `book.s` snapshot stream) |
| **Sequence** | Nanosecond timestamp / 1,000,000 |
| **previous_id** | `0` |
| **Snapshot frequency** | Every 500ms (configurable via selector) |
| **Ping** | Client sends native WS ping every 30s |
| **Special** | JSON-RPC subscribe; selector format `{instrument}@{rate_ms}-{depth}` (e.g. `BTC_USDT_Perp@500-50`) |

**Correctness notes:**
- Full snapshot every 500ms — no state drift possible.
- Symbol conversion: global format (BTC) -> Gravity format (BTC_USDT_Perp).

### Nado

| Property | Value |
|---|---|
| **URL** | `wss://gateway.prod.nado.xyz/v1/subscribe` |
| **Connections** | Shared (all symbols on one WS) |
| **is_incremental_delta** | `false` |
| **Snapshot trigger** | Always `true` — every message is full book |
| **Sequence** | `min_timestamp` / `max_timestamp` from data |
| **previous_id** | `0` |
| **Snapshot frequency** | Every message |
| **Ping** | Client sends native WS ping every 30s |
| **Special** | Product ID mapping via REST API; subscribe with `{"method":"subscribe","stream":{"type":"book_depth","product_id":N}}` |

**Correctness notes:**
- Full snapshot every message — no state drift possible.
- Malformed price levels are filtered during conversion.

---

## REST-Only Exchanges

### 01

- No WebSocket implementation — all data fetched via REST polling.
- Orderbooks fetched fresh on every `get_orderbook()` call.
- No state drift possible (each call is a full snapshot).
- Limited symbol support (3/6 in test run: BTC, HYPE, ZEC).

---

## Correctness Summary

| Exchange | Model | Gap Detection | Invariant Risk | Self-Healing |
|---|---|---|---|---|
| **Pacifica** | Full snapshot every message | N/A | **None** | Every message |
| **Hyperliquid** | Full snapshot every message | N/A | **None** | Every message |
| **Paradex** | Full snapshot every 50-100ms | N/A | **None** | Every message |
| **Gravity** | Full snapshot every 500ms | N/A | **None** | Every 500ms |
| **Nado** | Full snapshot every message | N/A | **None** | Every message |
| **01** | REST-only (full snapshot per call) | N/A | **None** | Every call |
| **Lighter** | Snapshot once + absolute deltas | None (`previous_id=0`) | **Low** | No periodic resync |
| **Extended** | Snapshot ~60s + absolute deltas | None (`previous_id=0`) | **Medium** | Every ~60s via WS snapshot + invariant re-snapshot |
| **Binance** | REST snapshot + WS deltas | **Yes** (`previous_update_id`) | **Low** | Gap detection triggers re-snapshot |
| **Aster** | REST snapshot + WS deltas | **Yes** (`previous_update_id`) | **Low** | Gap detection triggers re-snapshot |

### Key Design Decisions

1. **No exchange uses `is_incremental_delta=true`** — all send absolute quantities. The incremental mode exists in OrderbookManager for future exchanges that send additive deltas.

2. **Only Binance/Aster use `previous_id` gap detection.** All other exchanges set `previous_id=0`. For most, gap detection is unnecessary (full-snapshot models). For Extended, it's incompatible with the REST snapshot fallback which updates `last_update_id` independently of the WS stream.

3. **Bid-ask invariant enforcement** invalidates the book on crossing (clears bids/asks, resets `last_update_id=0`), forcing a fresh REST snapshot. This is a safety net for snapshot+delta exchanges (Binance, Aster, Extended, Lighter) where state drift could produce crossed books.

4. **Shared client architecture** ensures one WS connection per exchange per symbol across all tasks (ticker, liquidity). Previously, each task created its own client, causing duplicate connections and divergent orderbook state — the root cause of Extended's bid-ask violations.

### Exchange Categories

**Full-snapshot-every-message** (safest — no drift possible):
- Pacifica, Hyperliquid, Paradex, Gravity, Nado

**Snapshot + absolute deltas** (drift possible between snapshots):
- Binance (REST snapshot + WS deltas, `previous_id` gap detection)
- Aster (same as Binance — Binance-compatible)
- Extended (WS snapshot every ~60s + WS deltas, no gap detection)
- Lighter (single initial snapshot + WS deltas, no re-snapshot)

**REST-only** (no WS — fresh fetch every call):
- 01

---

## Symbol Support Matrix (from test run with BTC, HYPE, OP, DOGE, XAU, ZEC)

| Exchange | BTC | HYPE | OP | DOGE | XAU | ZEC | Total |
|---|---|---|---|---|---|---|---|
| binance | Y | Y | Y | Y | Y | Y | 6/6 |
| aster | Y | Y | Y | Y | Y | Y | 6/6 |
| extended | Y | Y | Y | Y | Y | Y | 6/6 |
| lighter | Y | Y | Y | Y | Y | Y | 6/6 |
| gravity | Y | Y | Y | Y | Y | Y | 6/6 |
| hyperliquid | Y | Y | Y | Y | - | Y | 5/6 |
| paradex | Y | Y | Y | Y | - | Y | 5/6 |
| pacifica | Y | Y | - | Y | Y | Y | 5/6 |
| nado | Y | Y | - | Y | - | Y | 4/6 |
| 01 | Y | Y | - | - | - | Y | 3/6 |

---

## Fixes Applied

### Fix 1: Shared Exchange Clients (`src/commands/start.rs`)

**Problem:** Each task (ticker, liquidity) called `factory::get_exchange()` independently, creating separate client instances. For WS-capable exchanges, each client spawned its own `StreamManager` → `OrderbookManager` → WS connections → REST snapshots. This caused divergent orderbook state between tasks.

**Fix:** Exchange clients are now created once before task spawning and shared via `Arc<HashMap<String, Arc<dyn IPerps + Send + Sync>>>`. Both ticker and liquidity tasks use the same client instance per exchange.

### Fix 2: Bid-Ask Invariant Enforcement (`crates/perps-core/src/orderbook_manager.rs`)

**Problem:** When a snapshot+delta exchange produces a crossed book (`best_bid >= best_ask`), the stale data was served to callers.

**Fix:** After applying a live delta in `apply_delta()`, the bid-ask invariant is checked. On violation, the book is invalidated (cleared, `last_update_id=0`), forcing a re-snapshot on the next `get_orderbook()` call. This only applies to live deltas — transient crossings during snapshot buffer replay in `apply_delta_internal()` are allowed to self-heal.
