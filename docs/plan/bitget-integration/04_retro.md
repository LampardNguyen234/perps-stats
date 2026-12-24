# Retrospective — bitget-integration

## What went well

- Live-curling every endpoint during Phase 0 (per `docs/retro.md`'s standing rule) paid off immediately — several guessed endpoint names/params (`granularity` vs `interval`, funding-history path) were wrong and caught before any code was written.
- Deriving `get_market_stats`/`get_open_interest` from the already-fetched `tickers` payload (rather than calling 2 extra dedicated endpoints) kept almost every `IPerps` method to exactly 1 API call — the cheapest exchange integration in the project so far.
- The `bybit`/`gravity`/`standx` reference files were accurate, current templates — very little trial and error in the REST/WS client structure itself.

## What was harder than expected

- The WS push-frame shape needed a *second* live probe during Phase 1/3 implementation — Phase 0's WS findings table (written from docs + an earlier probe) was close but imprecise enough (field names, exact envelope) that re-probing live right before writing `ws_types.rs` was the right call rather than trusting the summary.
- `?` inside a `tokio::select!` arm silently fails to compile correctly inside `async_stream::try_stream!` — not obvious from the macro's documentation, cost 16 compile errors and a restructure (resolve the select into an enum first, then `match` + `?` outside the macro).
- Bitget's own data wasn't internally consistent between calls: the orderbook endpoint returned quoted-string prices in one live curl and raw JSON numbers in a later one (same endpoint, same params). This is a server-side inconsistency, not a documentation gap — worth remembering that *re-curling the same endpoint twice* is itself informative, not redundant.

## Plan vs. reality gaps

- Phase 1's plan scoped `get_funding_rate`/`get_open_interest` to Phase 2, but the `market` CLI command (a Phase 1 "definition of done" item) calls both — they had to be pulled forward. A tighter Phase 1 plan would have cross-checked each DoD command's actual `IPerps` call graph (via `grep` on `src/commands/`) before finalizing the phase split, rather than assuming method groupings mapped cleanly onto CLI commands.
- Phase 1's plan assumed a standalone `orderbook` CLI command existed for live orderbook verification; it's actually Parquet-file tooling. `get_orderbook` is exercised via `liquidity`/`liq-dist` instead — worth noting in the planning checklist so future plans don't write a DoD item against a command that does something else.
- The planned 5s response cache (per `docs/new_exchange_requirements.md`'s house style) was skipped — the ticker-direct-conversion decision eliminated the duplicate-call hot path it would have solved, and no rate-limit pressure appeared without it. Right call, but worth stating explicitly in the plan next time: "add a cache only if a concrete duplicate-call path exists," not as a default per-exchange checklist item.

## Reusable patterns discovered

- **Ticker-direct `MarketStats` conversion** (`bitget/conversions.rs::ticker_data_to_market_stats`): when a domain type needs a field that the common intermediate type (`Ticker`) doesn't carry (here: `funding_rate`), convert straight from the raw API payload instead of composing from already-converted types — avoids both a type change and an extra API call. Worth checking for on any new exchange whose `tickers` endpoint is similarly rich.
- **`WsTick` enum pattern** for `tokio::select!` + `async_stream::try_stream!` combinations needing a client-side ping loop (see Gotchas below) — reusable verbatim for the next WS exchange needing the same ping/message race.
- **Tolerant numeric deserialization** (`parse_decimal_value` accepting `serde_json::Value::String` or `::Number`): worth considering as a *default* typing choice for any numeric array-pair field (`[price, qty]` orderbook levels) on a new exchange, rather than committing to `String` from a single sample.

## Gotchas to add to project context

- Bitget's `/api/v3/market/orderbook` returns price/qty as quoted strings in some responses and raw JSON numbers in others (same endpoint/params, different point in time) — type orderbook levels as `serde_json::Value` defensively, don't assume a single live curl settles the format.
- `?` used inside a `tokio::select!` arm does not propagate correctly through `async_stream::try_stream!`'s macro rewriting (compiles with 16+ confusing `FromResidual` errors). Fix: resolve the `select!` into an enum first (e.g. `WsTick::{Ping, Message(...)}`), then use `?` in a plain `match` at the generator's top level, outside the `select!` macro.
- Bitget's `/api/v3/market/history-fund-rate` silently ignores `startTime`/`endTime` query params (returns the same most-recent-`limit` page regardless) — always verify date-range params are actually honored with two live curls (with and without the params, comparing output), not just checked for a 200 response.

## Suggested improvements to `/plan` itself

- Phase 1 planning checklist item 9 ("CLI impact") should explicitly say: *grep each DoD command's source for which `IPerps` methods it actually calls*, not just assume the command name maps to the obviously-named method. This would have caught the `market` command's funding/OI dependency in Phase 1 instead of mid-implementation.
- Add a planning-checklist line: "verify any standalone single-purpose CLI command name (e.g. `orderbook`) actually does what its name suggests before writing a DoD item against it" — `orderbook` here was Parquet tooling, not a live fetch.
