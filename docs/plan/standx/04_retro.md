# Retrospective - standx

## What went well

- StandX's full-snapshot `depth_book` WS channel meant the `FullOrderbookAdapter`/Gravity
  pattern applied directly - no delta/continuity machinery, no Rule 1-4 risk.
- The small, low-cardinality symbol universe (13 symbols, discovered dynamically via
  `query_market_overview`) made it cheap to test every `IPerps` method against two real
  symbols (one crypto, one commodity) live, rather than mocking.
- Network access was available in this session, so every `[OPEN]` item from Phase 0/1/2 was
  resolved with real data during implementation instead of staying speculative.

## What was harder than expected

- The plan's docs-derived REST/WS samples turned out to diverge from live responses in
  several field-level ways (see below) - implementation required re-deriving `types.rs`
  against real traffic rather than transcribing the plan's sample JSON directly.
- StandX mixes JSON strings and native numbers for the same *class* of field, sometimes
  within one endpoint (`query_symbol_market`'s `last_price` is a string, `price_change` is a
  native number). A single per-field string-parse helper wasn't enough; needed a
  string-or-number-tolerant deserializer (`de_decimal` in `types.rs`).

## Plan vs. reality gaps

- **Ticker assembly collapsed from 3 endpoints to 2.** The plan called for merging
  `query_symbol_market` + `query_depth_book` + `query_market_overview` per ticker.
  Live, `query_symbol_market` alone already includes `open_interest_notional`,
  `price_change_pct`, `price_change`, and `volume_quote_24h` (turnover) - fields the plan
  (based on the docs' incomplete sample) assumed only lived in `query_market_overview`.
  `query_market_overview` is now used only to enumerate the symbol list.
- **`price_change_pct` is a percentage, not a ratio** (docs sample was ambiguous/implausible
  either way). Live cross-check: BTC `last_price=77259.99`, `open_price_24h=77212.04` ->
  `(last-open)/open*100 = 0.0621`, matching the field's raw value exactly. Divided by 100 in
  `conversions.rs` to match the project's decimal-ratio convention.
- **`funding_interval` is 1 hour**, not the 8h assumed by other exchanges' fallback defaults
  - confirmed by `query_funding_rates` history landing exactly on the hour for every entry.
- **Symbol universe is 13, not 4.** The docs' reference enum (`BTC-USD, ETH-USD, XAU-USD,
  XAG-USD`) undercounts the live market by 9 symbols (SOL, HYPE, BNB, MU, SPCX, ZEC, UNI, CL,
  TSLA). No code change was needed since `get_markets()` was already written to derive the
  list dynamically, but the plan's assumption text was wrong and would have misled anyone
  reading it as ground truth.
- **`query_funding_rates` requires `start_time`/`end_time`.** The plan flagged the exact
  query-param table as un-captured from the docs fetch; live testing showed both params are
  mandatory (400 error without them), not optional as `get_funding_rate_history`'s signature
  might suggest.
- **`public_trade`'s WS shape is not parallel to REST `query_recent_trades`.** The plan
  predicted a parallel shape; live capture showed WS trades have an integer `id`,
  `side: "buy"|"sell"` string, and millisecond-epoch `time` - all different from REST's
  `is_buyer_taker: bool` + RFC3339 `time` + no `id`.

## Reusable patterns discovered

- **String-or-number tolerant decimal deserializer** (`standx/types.rs`'s `de_decimal`): a
  `serde_json::Value`-based `#[serde(deserialize_with = ...)]` helper that accepts either a
  JSON string or native number for the same field. Worth lifting into a shared location
  (e.g. `perps-core` or a small crate-local utils module) if another exchange exhibits the
  same inconsistency - this is the second time inconsistent numeric encoding has come up
  (see the kline-endpoint float exception already documented in
  `docs/new_exchange_requirements.md` pitfall #11).
- **Live WS frame capture via a short Python script** (`websockets` library, subscribe to
  all channels, print the first frame per channel, 10-15s timeout) is a fast, low-ceremony
  way to verify WS envelope shapes before writing `ws_client.rs`, cheaper than standing up a
  throwaway Rust binary for the same purpose.

## Gotchas to add to project context

- Added to `docs/retro.md` (see below): docs-sample data for a vendor API can be stale or
  incomplete relative to the live API in ways that change architecture (fewer merged
  endpoints needed, different field scale) - always live-verify sample shapes before
  finalizing conversions, even when the vendor's docs pages were already fetched.

## Suggested improvements to /plan itself

- When network access turns out to be available during Phase 1 (architecture/planning),
  the plan checklist should explicitly suggest a live-curl pass *before* writing
  `02_phase_*.md` files, not just as a Phase 4 verification step - in this case, doing it
  earlier would have avoided writing two full plan docs (`02_phase_1_rest_client.md`,
  `02_phase_2_ws_streaming.md`) around field assumptions that live data immediately
  contradicted.
