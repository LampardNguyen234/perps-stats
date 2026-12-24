# Phase 0: Requirements, TxFlow Integration

Findings come from live mainnet probes on 2026-12-24 unless marked "docs". Docs: `https://docs.txflow.com/llms.txt` (marked Beta).

## Retro warnings applied

- **Live-curl every endpoint while planning.** Done. Two documented book parameters turned out to do nothing.
- **Percent vs. ratio.** `funding` is a percentage: `0.00125000` means 0.00125%. BTC on Hyperliquid had the same value as a ratio times 100.
- **A server may require client traffic.** Docs: `/ws` closes about 16s after the last client frame, whatever it is sending.
- **`prewarm_streams` is needed for WS books.** Included.
- **Live tests that skip on transport errors can hide a client that never connects.** Skip only if a plain TCP connection fails.
- **TLS 1.3-only hosts break native TLS.** Checked: `rpc.txflow.com` also accepts TLS 1.2, so the default client works.
- **Wrap exchange calls with a timeout.** Requests get their own HTTP timeout.

## Restated request

- Add exchange `txflow` (perps DEX on its own L1) in `crates/perps-exchanges/src/txflow/`.
- REST for markets, tickers, trades and candles. **WebSocket `l2BookDepth` is the only orderbook source** (user, 2026-12-24).
- Must work: `ticker`, `market`, `markets`, `liquidity`, `liq-dist`, `start`, `serve`.

## Unknowns

| Item | Status | Answer or assumption |
|---|---|---|
| Base URL, auth | known | `POST https://rpc.txflow.com/info`, `wss://rpc.txflow.com/ws`, no auth |
| REST rate limit | known | Docs say 50 req/s per IP. A scan averaging about 27 req/s was cut off with 429 (Cloudflare error 1015) and `retry-after` over 40s |
| WS subscribe limit | known | 100 subscribe frames per short window per IP, shared across connections |
| Crates affected | known | `perps-exchanges`, `perps-core` (rate limiter preset only), `src/commands/stream.rs`, `migrations/` |
| `IPerps` changes | known | None |
| DB | known | One migration, `migrations/15_add_txflow_exchange.sql` |
| Funding history | known | No public endpoint in the docs; return the current rate only, as `gravity` does |
| Open interest one-sided or doubled | assumed | One-sided. Check during testing |
| Candle row cap and behaviour for long ranges | assumed | Unknown; measure in Phase 1 before writing the paging |
| Fees | known | Maker 0, taker 0.00024 (user, 2026-12-24) |

## REST endpoints

| `type` | Used for | Notes |
|---|---|---|
| `perpMeta` | markets | 258 markets, 237 active (`delisted` and `haltTrading` both false), all quoted in USDC. `index` is the numeric id |
| `activeAssetCtx` | ticker, funding, OI, stats | One request per symbol has everything except best bid/ask |
| `trades` | recent trades | Latest 300, newest first |
| `candleSnapshot` | klines | `1m 3m 5m 15m 30m 1h 2h 4h 8h 12h 1d`; no `1w`. No USD turnover field |
| `l2Book` | **not used** | 20 levels per side: 0.4 to 1.3 bps on BTC. `nSigFigs`, `mantissa` and `tick` are accepted but ignored |

- `coin` is the numeric id as a string, e.g. `"1"` for BTC. `l2Book` rejects names.
- Without the `x-api-version` header, responses come bare. With `2026-08-16` they are wrapped in `{success, code, data}` as documented. Always send the header.
- `meta`, `metaAndAssetCtxs` and `allMids` return 403, so the Hyperliquid client cannot be reused.

## Orderbook stream (`l2BookDepth`)

- First frame is a snapshot of up to 200 levels per side at full price detail, then deltas. Size `0` removes a level.
- Every delta carried `prevSeq` equal to the previous `seq`: no gaps seen on 61 books in 40s.
- The server repeats full snapshots for a symbol every few seconds, with `seq` continuing.
- Reach from mid: BTC 162 bps, XAU 152, SPY 266, ETH and SOL over 1000. All 100 books received reached at least 20 bps, none crossed after applying deltas.
- First snapshot arrives 0.1 to 0.4s after subscribing, with 120 books on one connection at 10 subscribes per second.
- Sending 237 subscribes at once: 100 accepted, the rest rejected with `RISK_RATE_LIMITED`.
- **Quiet books can go 5.2s between frames.** The default 5s staleness limit would drop them.

## Field semantics

| Domain field | Source | Rule |
|---|---|---|
| `volume_24h` | `coinVlm` | Base quantity |
| `turnover_24h` | `dayNtlVlm` | USD |
| `open_interest` | `openInterest` | Base quantity |
| `open_interest_notional` | derived | `openInterest * markPx` |
| `price_change_pct` | derived | `lastPrice / prevDayPx - 1`, already a ratio |
| `funding_rate` | `nodeCtx.funding` | **Divide by 100** |
| `funding_interval` | `nextFundingTime - prevFundingTime` | 1 hour on all 177 markets checked |
| `index_price` | `oraclePx` | Direct |
| best bid/ask | WS book | Top level |
| `Kline.turnover` | derived | `v * close`, an estimate |
| Timestamps | integer | Unix milliseconds |

## Symbols

- Global `BTC` to `BTC-USDC`, then to the numeric id through cached `perpMeta`.
- `[txflow]` aliases: `BRENTOIL = "BZ"` (87.75 vs 87.74 on `tradexyz`), `KBONK = "1000BONK"`.
- **No `KPEPE` alias.** TxFlow lists plain `PEPE` (0.000003889), 1000x smaller than `KPEPE`.
- `symbols.txt` coverage: 54 of 59 with the aliases. Missing: `DRV`, `KPEPE`, `LLY`, `SNDK`, `UNITREE`.

## Data check

- Crypto: 89 markets compared with Hyperliquid, 88 within 1%. `CYBER` differs because it is delisted there.
- Stocks and commodities: every shared name compared with `tradexyz` was within 1%, except `QNT` (117.70 vs 62.85), which looks like two different assets sharing a ticker. Not in `symbols.txt`.
- `SAMSUNG` is 137.64, so Korean stocks are quoted in USD, not won.

## Confirmed answers

- Fees (user, 2026-12-24): **VIP 6, maker 0%, taker 0.024%**. This is TxFlow's top volume tier; the base tier is 0.015% and 0.045%. `bulk` and `ondo` also store their best tiers.
