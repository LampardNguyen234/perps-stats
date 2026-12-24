# Test Report - txflow-integration

All runs on 2026-12-24.

## Automated tests

- TxFlow unit tests: 13 passed, plus the factory test and the alias test.
- TxFlow live tests: 8 of 8 passed (`cargo test -p perps-exchanges --test txflow_integration_tests`, 41s). One holds a stream open for 40s to prove the pings work.
- `perps-exchanges` unit suite: 310 passed, 3 failed, 2 ignored. Failures: `aster test_try_parse_ticker_valid_data`, `tradexyz test_get_ticker`, `tradexyz test_get_funding_rate`; they were already failing in the Ondo work.
- `perps-core`: 64 passed, 5 failed. `symbol_parsing_tests`: 57 passed, 1 failed (`extended alias_googl_roundtrip`). The same 6 fail on a clean `HEAD`.
- `cargo clippy` reports nothing for the new files.

## Commands

- `ticker`, `market`, `markets`, `liquidity`, `liq-dist`: real data for crypto, commodities and stocks.
- `stream` (trades and orderbooks, 20s): 96 events stored.
- `start` with `symbols.txt`, 15s interval, TxFlow only, throwaway database: 5 cycles, all 54 supported symbols in every ticker and liquidity batch, no warnings.
- API `/api/v1/exchanges` returns `txflow` with maker 0, taker 0.00024.

## Sanity check of values

`docs/exchange_sanity_check.sql`, 52 symbols with a Hyperliquid or `tradexyz` peer:

- Mark price within 30 bps on 51 symbols. `SAMSUNG` is 91 bps above `tradexyz`.
- Volume times price matches turnover within 4.1%, open interest times mark matches its notional exactly.
- Remaining flags are small high/low or 24h change differences on `LIT`, `MON` and `ZRO`.
- Raw API check on 54 symbols: funding interval 1h everywhere. Funding rates were close to peers except `KORU` and `SAMSUNG`.
- 24h turnover from 1m candles is within 5% of the ticker for BTC, ETH, XAU and NVDA.
- Depth within 10 bps is mostly 0.2x to 1.5x of the peer. BTC is 1.47x Hyperliquid (\$11.9M vs \$8.1M) while its 24h volume is only about \$16M.

## Known gaps

- Funding history is not published; only the current rate is returned.
- Whether open interest is one-sided could not be confirmed from the docs or the data.
- Reconnecting after a dropped connection or a sequence gap is covered by unit tests of the parts, not by a live outage.
- Longest continuous run was under 3 minutes (with Hyperliquid and `tradexyz` at a 30s interval), without a disconnect.
