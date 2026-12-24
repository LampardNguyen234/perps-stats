# Retro Log

Running log of gotchas and lessons surfaced by `/plan` retrospectives (`docs/plan/<plan-name>/04_retro.md`).
Read in full at the start of every `/plan` Phase 0; append new entries after each Phase 4.

## Entries

- **2026-09-11 — Verify documented WebSocket schemas with live frames before sharing REST models.**
  Arcus's AsyncAPI described the markets channel as matching REST but its explicit property list
  omitted `volume24hNotional`; the live frame included it and also confirmed REST-style OFFLINE
  field omission. Capture at least one snapshot and update before finalizing serde requirements.
- **2026-09-11 — Streaming clients should own pure symbol normalization.** A CLI-only conversion
  arm leaves direct trait callers inconsistent and can construct an unnecessary HTTP client for a
  pure formatting operation. Share free conversion functions between REST and WebSocket clients.
- **2026-09-11 — Generic WebSocket envelopes must accommodate connection-control frames.** Arcus
  sends `connected` without `channel` or `contents` before subscription acknowledgements; model
  optional/control fields defensively and dispatch by message type before channel.
- **2026-09-11 — A REST API's `data` shape can vary per endpoint, even wrapping a single-record
  query in an array.** EdgeX's `getTicker`/`getDepth`/`getLatestFundingRate` return `data` as an
  array even when queried by one `contractId`, while `getMetaData` returns an object. Verify each
  endpoint's envelope shape independently; never assume one API's wrapper is uniform across routes.
- **2026-09-11 — A "history" endpoint's data granularity can hinge on an easy-to-miss boolean
  query parameter.** EdgeX's `getFundingRatePage` returns minute-level non-settlement calculations
  unless `filterSettlementFundingRate=true` is sent. Confirm what a history endpoint actually
  returns by inspecting real values, not just its field list.
- **2026-09-12 — Untracked docs already in the repo can describe unbuilt work as if it
  were complete.** `docs/orderbook_streaming.md` and `docs/ws-current-subscription.md`
  described a full Gravity WebSocket integration, including a symbol-support test matrix,
  while no Gravity WS code existed anywhere in the tree. Before trusting a doc that claims
  a system is implemented and tested, grep/find the actual source for it - don't take a
  convincing writeup as evidence.
- **2026-09-12 — A vendor's official docs site can be Cloudflare-blocked from this
  environment (403 to both WebFetch and curl).** For GRVT (`api-docs.grvt.io`), the
  official GitHub SDK (`gravity-technologies/grvt-pysdk`) plus live WS probing was the
  working substitute - same approach already used for Extended's SDK. Try the vendor's
  official SDK repo before giving up when a docs site is blocked.
- **2026-09-12 — When wiring a new exchange into `WsOrderbookManager` via
  `FullOrderbookAdapter`, `IPerpsStream::stream_orderbooks(symbols)` always receives
  *normalized/canonical* symbols, never exchange-native ones.** There is no side channel
  to pass pre-resolved exchange-symbol pairs through the adapter - the WS client must do
  its own `parse_symbol`-equivalent conversion internally, ideally via free functions
  shared with the REST client (see Gravity's `gravity_parse_symbol`/
  `gravity_normalize_symbol` in `conversions.rs`).
- **2026-09-13 — A vendor's docs-page sample JSON can be stale/incomplete relative to the
  live API in ways that change architecture, not just field names.** StandX's
  `query_symbol_market` docs sample omitted `open_interest_notional`/`price_change_pct`/
  `volume_quote_24h`, which live responses do include - collapsing a planned 3-endpoint
  ticker merge (`query_symbol_market`+`query_depth_book`+`query_market_overview`) down to 2
  (`query_market_overview` was only needed for the symbol list). The docs' 4-symbol
  reference set was also stale - the live market had 13 symbols. Live-curl the actual
  endpoints during Phase 1 planning, not only as a Phase 4 verification step, whenever
  network access is available.
- **2026-09-13 — A numeric field's scale (ratio vs. percentage) can be resolved by
  cross-checking a *related* field in the same response, without needing two time-separated
  calls.** StandX's `price_change_pct` was ambiguous from a single sample; computing
  `(last_price - open_price_24h) / open_price_24h * 100` from the *same* response and
  comparing to the field settled it immediately (it's a percentage, not a ratio - divide by
  100). Prefer this over waiting for a second live call when the response already carries
  the inputs needed to derive the expected value.
- **2026-09-13 — The same numeric quantity's wire encoding (JSON string vs. native number)
  can differ by field within one endpoint, not just across endpoints.** StandX's
  `query_symbol_market` sends `last_price` as a string but `price_change`/`price_change_pct`
  as native numbers, in the same response. A per-endpoint string-or-float switch isn't
  enough; use a value-level string-or-number-tolerant deserializer
  (`standx/types.rs`'s `de_decimal`) instead of assuming one encoding per endpoint.
- **2026-09-13 — A WS push channel's frame shape is not guaranteed to parallel its
  same-purpose REST endpoint, even when the docs imply it would.** StandX's WS
  `public_trade` frame (`id: int`, `side: "buy"|"sell"`, `time` as unix ms) has no relation
  to REST `query_recent_trades`'s shape (`is_buyer_taker: bool`, RFC3339 `time`, no `id`).
  Always capture a live WS frame per channel before finalizing its struct, even for
  channels whose REST analogue is already implemented.
- **2026-10-27 — The same REST endpoint's numeric wire encoding can change between two live
  curls minutes apart, not just across endpoints or fields.** Bitget's
  `/api/v3/market/orderbook` returned quoted-string prices/qty in one live curl (Phase 0)
  and raw JSON numbers in a later curl during Phase 1 implementation, same params. Type
  orderbook levels (and any `[price, qty]`-style array field) as a string-or-number-tolerant
  value from the start, don't commit to `String` from a single sample even if it's a fresh
  live curl.
- **2026-10-27 — `?` inside a `tokio::select!` arm does not propagate correctly through
  `async_stream::try_stream!`'s macro rewriting.** Produces confusing `FromResidual`/`Result`
  trait errors (16 of them in one file) rather than a clear diagnostic. Fix: resolve the
  `select!` into a small enum first (e.g. `enum Tick { Ping, Message(...) }`), then use `?`
  inside a plain `match` on that enum at the generator's top level, outside the `select!`
  macro entirely. Needed for any WS client that sends its own periodic ping alongside
  reading the socket (Bitget's `ws_client.rs` is the reference implementation).
- **2026-10-27 — A history endpoint can silently ignore its own documented date-range
  params.** Bitget's `/api/v3/market/history-fund-rate` returns the identical most-recent-
  `limit` page whether or not `startTime`/`endTime` are sent. Verify date-range params with
  two live curls (with and without them, diffing the output), not just a 200 response —
  matches the `filterSettlementFundingRate` EdgeX gotcha above but harder to catch since
  there's no error, just silently wrong filtering.
- **2026-10-27 — A Phase 1 implementation plan should check which `IPerps` methods a DoD
  command actually calls, not assume its name maps to one method.** Bitget's `market`
  command (listed as a Phase 1 "REST Core" DoD item) calls `get_ticker` +
  `get_funding_rate` + `get_open_interest` + `get_orderbook` together; two of those were
  planned for Phase 2 and had to be pulled forward mid-implementation. `grep` each DoD
  command's source in `src/commands/` for its actual `IPerps` call graph during Phase 1
  planning, before finalizing the phase split.
- **2026-10-27 — A single-purpose-sounding CLI command name doesn't guarantee what it
  does.** Bitget's plan assumed `orderbook --exchange X --symbol Y` would live-fetch an
  orderbook; it's actually Parquet-file read/list/export tooling unrelated to `IPerps`.
  `get_orderbook` is exercised via `liquidity`/`liq-dist` instead. Check a command's actual
  `src/commands/<name>.rs` before writing a DoD item against it.
- **2026-12-24 — Never call `init_aliases` in unit tests inside `perps-exchanges/src`.** Aliases
  are process-wide, so loading them in one test changes `normalize_symbol` for every other test
  in the binary (it broke `tradexyz`). Put alias tests in `tests/symbol_parsing_tests.rs`.
- **2026-12-24 — A klines endpoint may leave out the candle still in progress.** Bulk does, so
  "latest N" computed as `now - N * interval` returns N-1 rows. Assert the exact row count live.
- **2026-12-24 — To compare against a clean `HEAD`, give the second checkout its own target
  directory.** Sharing `target/` left stale libraries behind and caused false compile errors.
- **2026-12-24 — `prewarm_streams` is needed for WS orderbooks.** `WsOrderbookManager` only
  subscribes to symbols it was given; without it, every read falls back to REST.
- **2026-12-24 — Exchange rate limits are per IP, but `RateLimiter` is per process.** Two `start`
  processes on one machine each spend the full budget. Check for a second process
  (`pgrep -fl perps-stats`) before lowering a limit because of 429s.
- **2026-12-24 — One exchange call that never returns stops a whole report loop.** Most clients set
  no HTTP timeout and `start` waits for every call in a cycle, so tickers stopped for 18 days while
  liquidity kept running and nothing was logged. Wrap exchange calls in long-running loops with
  `with_call_timeout` (`src/commands/start.rs`).
- **2026-12-24 — A live test that skips on any transport error can hide a client that never
  connects.** Ondo accepts only TLS 1.3, which native TLS on macOS lacks, so every request failed
  while the suite reported "ok". `curl` and Node worked, so probing the API did not show it. Skip
  only if a plain TCP connection fails (`tests/ondo_integration_tests.rs`), and run the CLI before
  trusting the suite. For TLS 1.3-only hosts use `use_rustls_tls()` and `yawc` (see `ondo/`).
- **2026-12-24 — Check which funding rate a field means.** Ondo's `fundingRate` is the last settled
  hour; the live estimate that other exchanges report is `nextFundingRate`.
- **2026-12-24 — One API can use two symbol formats.** Ondo's `/history` wants `BTCUSD.P` and answers
  `BTC-USD.P` with an empty result instead of an error.
- **2026-12-24 — A WebSocket server may require traffic from the client, not just an open socket.**
  Ondo closes a connection after 60s without a client message even while it streams data. Send
  pings on a fixed schedule, and watch a new stream for longer than 60s before calling it done.
- **2026-12-24 — A plausible price field can be frozen.** Ondo's `/contracts` `indexPrice` did not
  change on any market for 35 minutes; `oraclePrice` in `/mark_prices` is live. Fetch each price
  field twice, some time apart. The sanity-check SQL does not compare index prices.
- **2026-12-24 — Check how far a REST orderbook reaches, not just that it returns levels.** TxFlow's
  20 levels end about 1 bps from mid on BTC, so depth at 5 to 20 bps would be silently understated.
  It also accepts the documented `nSigFigs`/`mantissa` parameters and ignores them. Measure the
  reach on the tightest markets; if it is short, use a deeper WebSocket channel with no REST fallback.
- **2026-12-24 — A too-wide candle range can return an empty list instead of an error.** TxFlow does
  this above 3000 candles, which looks like "no data". Find the limit live and page below it.
- **2026-12-24 — WebSocket subscribes can be rate limited too.** TxFlow accepts 100 per short window
  per IP and rejects the rest, leaving those symbols without data. Pace them, and treat a rejection
  as a failed session.
- **2026-12-24 — A quiet book is not a stale one.** TxFlow re-sends unchanged books only about every
  5s, which is the default `staleness_threshold` of `WsOrderbookManager`. Measure the longest silence
  on thin markets before accepting the default.
- **2026-12-24 — A short rate test can measure only the burst allowance.** Phoenix handled 2 req/s for
  12s but refills at 1 req/s after a burst of 23. Use up the burst first, then count successes for
  about 45s.
- **2026-12-24 — If a WebSocket sends books only on change, let the connection show liveness.** Phoenix
  books were silent for up to 52s yet correct. Subscribe to a channel that always ticks (`allMids`),
  time out on that, and allow a long `staleness_threshold`.
- **2026-12-24 — The same ticker can be a different security.** `SKHY` (about $126) is not SK Hynix's
  main listing (about $885). Compare prices before adding an alias.
