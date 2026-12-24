-- Compare one exchange's stored tickers and liquidity depth with every other exchange.
-- Read-only. Peers are matched on symbol and batch timestamp, over the last hour.
--
-- Usage: psql "$DATABASE_URL" -v exchange=bulk -f docs/exchange_sanity_check.sql
--
-- `flags` lists what needs an explanation; empty means every check passed. A flag is not
-- always a bug: see "Cross-Exchange Sanity Check" in docs/new_exchange_requirements.md.

SET default_transaction_read_only = on;

\echo 'Tickers (median over batches)'
WITH t AS (
    SELECT e.name AS exchange, t.*
    FROM tickers t
    JOIN exchanges e ON e.id = t.exchange_id
    WHERE t.ts > now() - interval '1 hour' AND t.mark_price > 0
),
-- One row per symbol and batch: the exchange under test next to its peers' medians.
paired AS (
    SELECT x.symbol, x.ts,
           count(DISTINCT p.exchange) AS peers,
           x.mark_price, x.volume_24h, x.turnover_24h, x.open_interest, x.open_interest_notional,
           x.price_change_pct, x.high_24h, x.low_24h,
           percentile_cont(0.5) WITHIN GROUP (ORDER BY p.mark_price) AS peer_mark,
           percentile_cont(0.5) WITHIN GROUP (ORDER BY p.price_change_pct) AS peer_change,
           percentile_cont(0.5) WITHIN GROUP (ORDER BY nullif(p.high_24h, 0)) AS peer_high,
           percentile_cont(0.5) WITHIN GROUP (ORDER BY nullif(p.low_24h, 0)) AS peer_low
    FROM t x
    JOIN t p ON p.symbol = x.symbol AND p.ts = x.ts AND p.exchange <> x.exchange
    WHERE x.exchange = :'exchange'
    GROUP BY x.symbol, x.ts, x.mark_price, x.volume_24h, x.turnover_24h, x.open_interest,
             x.open_interest_notional, x.price_change_pct, x.high_24h, x.low_24h
),
stats AS (
    SELECT symbol,
           count(*) AS batches,
           max(peers) AS peers,
           percentile_cont(0.5) WITHIN GROUP (ORDER BY (mark_price / peer_mark - 1) * 1e4) AS mark_bps,
           percentile_cont(0.5) WITHIN GROUP (ORDER BY (price_change_pct - peer_change) * 100) AS change_pts,
           percentile_cont(0.5) WITHIN GROUP (ORDER BY (high_24h / peer_high - 1) * 1e4) AS high_bps,
           percentile_cont(0.5) WITHIN GROUP (ORDER BY (low_24h / peer_low - 1) * 1e4) AS low_bps,
           percentile_cont(0.5) WITHIN GROUP (ORDER BY volume_24h * mark_price / nullif(turnover_24h, 0)) AS volume_ratio,
           percentile_cont(0.5) WITHIN GROUP (ORDER BY open_interest * mark_price / nullif(open_interest_notional, 0)) AS oi_ratio
    FROM paired
    GROUP BY symbol
)
SELECT symbol, batches, peers,
       round(mark_bps::numeric, 1) AS mark_bps,
       round(change_pts::numeric, 2) AS change_pts,
       round(high_bps::numeric) AS high_bps,
       round(low_bps::numeric) AS low_bps,
       round(volume_ratio::numeric, 3) AS volume_ratio,
       round(oi_ratio::numeric, 3) AS oi_ratio,
       concat_ws(', ',
           CASE WHEN abs(mark_bps) > 30 THEN 'mark' END,
           CASE WHEN abs(change_pts) > 0.5 THEN 'change' END,
           CASE WHEN abs(high_bps) > 50 THEN 'high' END,
           CASE WHEN abs(low_bps) > 50 THEN 'low' END,
           -- NULL means turnover or OI notional is zero in every batch.
           CASE WHEN volume_ratio IS NULL OR volume_ratio NOT BETWEEN 0.95 AND 1.05 THEN 'volume/turnover' END,
           CASE WHEN oi_ratio IS NULL OR oi_ratio NOT BETWEEN 0.98 AND 1.02 THEN 'open interest' END
       ) AS flags
FROM stats
ORDER BY symbol;

\echo 'Liquidity depth within 10 bps, USD, bid + ask (median over batches)'
WITH d AS (
    SELECT e.name AS exchange, l.symbol, l.ts,
           l.bid_10bps + l.ask_10bps AS depth,
           l.bid_1bps <= l.bid_2_5bps AND l.bid_2_5bps <= l.bid_5bps
               AND l.bid_5bps <= l.bid_10bps AND l.bid_10bps <= l.bid_20bps
               AND l.ask_1bps <= l.ask_2_5bps AND l.ask_2_5bps <= l.ask_5bps
               AND l.ask_5bps <= l.ask_10bps AND l.ask_10bps <= l.ask_20bps AS grows
    FROM liquidity_depth l
    JOIN exchanges e ON e.id = l.exchange_id
    WHERE l.ts > now() - interval '1 hour'
),
per_exchange AS (
    SELECT exchange, symbol, bool_and(grows) AS grows,
           percentile_cont(0.5) WITHIN GROUP (ORDER BY depth) AS depth
    FROM d
    GROUP BY exchange, symbol
),
stats AS (
    SELECT x.symbol, x.depth, x.grows,
           percentile_cont(0.5) WITHIN GROUP (ORDER BY p.depth) AS peer_depth
    FROM per_exchange x
    JOIN per_exchange p ON p.symbol = x.symbol AND p.exchange <> x.exchange
    WHERE x.exchange = :'exchange'
    GROUP BY x.symbol, x.depth, x.grows
)
SELECT symbol,
       round(depth::numeric) AS depth,
       round(peer_depth::numeric) AS peer_depth,
       round((depth / nullif(peer_depth, 0))::numeric, 2) AS ratio,
       concat_ws(', ',
           CASE WHEN NOT grows THEN 'shrinks with spread' END,
           CASE WHEN depth = 0 THEN 'zero' END,
           CASE WHEN depth > 0 AND depth / nullif(peer_depth, 0) NOT BETWEEN 0.1 AND 10 THEN 'scale' END
       ) AS flags
FROM stats
ORDER BY symbol;
