# Retrospective - bulk-integration

## What went well
- Live probes during planning settled units, limits and WS cadence before any code was written.
- StandX was an accurate template.

## What was harder than expected
- A unit test that loaded the alias file broke an unrelated `tradexyz` test, because aliases are process-wide.

## Plan vs. reality gaps
- The plan missed that `/klines` omits the current candle.
- `volatility` is `stats volatility`, not a top-level command.

## Reusable patterns discovered
- `crates/perps-exchanges/src/bulk/ws_client.rs`: one connection routine for all `IPerpsStream` methods, with a tagged enum for frames.
- `crates/perps-exchanges/src/bulk/types.rs`: decimals parsed from the number's text, avoiding `f64` noise.
- A token bucket fits `RateLimiter` as a long window (120 per 30s), which allows bursts.

## Gotchas to add to project context
- Added to `docs/retro.md`.

## Suggested improvements to /plan itself
- Record the list of already failing tests before implementation starts.
- Update the "Binance-only" WebSocket wording; 15 clients had streaming before this one.
