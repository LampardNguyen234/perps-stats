-- Make klines and funding_rates safe to collect continuously.
--
-- klines: `ts` was the insert time and part of the unique key, so the same candle could be stored
-- twice and the insert's ON CONFLICT target matched no constraint (every insert failed).
-- `ts` now always equals `open_time`. The column stays because partitioning, cleanup, export and
-- stats all address time-series tables through `ts`.
ALTER TABLE klines DROP CONSTRAINT klines_exchange_id_symbol_interval_open_time_ts_key;
UPDATE klines SET ts = open_time WHERE ts <> open_time;
ALTER TABLE klines ALTER COLUMN ts DROP DEFAULT;
ALTER TABLE klines ADD CONSTRAINT klines_ts_is_open_time CHECK (ts = open_time);
ALTER TABLE klines ADD CONSTRAINT klines_unique UNIQUE (exchange_id, symbol, interval, ts);
-- Same columns as klines_unique, which can also be scanned backwards.
DROP INDEX IF EXISTS idx_klines_exchange_symbol_interval_ts;

COMMENT ON COLUMN klines.ts IS 'Partition key, always equal to open_time';

-- funding_rates: a rate means nothing without the length of its period. Rows stored before this
-- migration have no known period (and some were stored in the wrong unit), so they cannot be
-- converted. Stop instead of guessing.
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM funding_rates) THEN
        RAISE EXCEPTION 'funding_rates has rows without a funding interval. Export them if needed, run TRUNCATE funding_rates, then migrate again';
    END IF;
END $$;

ALTER TABLE funding_rates
    ADD COLUMN funding_interval_hours SMALLINT NOT NULL CHECK (funding_interval_hours > 0);
ALTER TABLE funding_rates
    ADD COLUMN rate_1h NUMERIC GENERATED ALWAYS AS (rate / funding_interval_hours) STORED;
ALTER TABLE funding_rates ADD CONSTRAINT funding_rates_unique UNIQUE (exchange_id, symbol, ts);
DROP INDEX IF EXISTS idx_funding_exchange_symbol_ts;

COMMENT ON COLUMN funding_rates.rate IS 'Rate for one funding period, as a fraction (0.0001 = 0.01%)';
COMMENT ON COLUMN funding_rates.rate_1h IS 'Rate per hour, as a fraction. Compare exchanges with this column; APR = rate_1h * 8760';
COMMENT ON COLUMN funding_rates.ts IS 'Time the funding was charged, rounded to the minute';
