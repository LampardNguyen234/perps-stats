-- Partition klines and funding_rates by month instead of by day.
--
-- They hold little data per day, but a long history (`start --enable-backfill`). A query that is not
-- limited by time, such as "latest candle", locks every partition and each of its indexes. With one
-- partition per day, a few of them at once would exhaust the lock table.
--
-- Moves the existing rows. Stop the service first, and do not run an older version afterwards: it
-- would try to create daily partitions, which overlap the monthly ones.
DO $$
DECLARE
    parent  TEXT;
    source  TEXT;
    columns TEXT;
    month   DATE;
BEGIN
    FOREACH parent IN ARRAY ARRAY['klines', 'funding_rates'] LOOP
        -- Generated columns (funding_rates.rate_1h) cannot be inserted
        SELECT string_agg(quote_ident(attname), ', ' ORDER BY attnum) INTO columns
        FROM pg_attribute
        WHERE attrelid = parent::regclass AND attnum > 0 AND NOT attisdropped AND attgenerated = '';

        -- A partition cannot be created while the default partition holds rows that belong in it
        EXECUTE format('CREATE TABLE %I AS SELECT * FROM %I', parent || '_moving', parent || '_default');
        EXECUTE format('TRUNCATE %I', parent || '_default');

        FOR source IN
            SELECT c.relname
            FROM pg_inherits i JOIN pg_class c ON c.oid = i.inhrelid
            WHERE i.inhparent = parent::regclass AND c.relname <> parent || '_default'
        LOOP
            EXECUTE format('ALTER TABLE %I DETACH PARTITION %I', parent, source);
            EXECUTE format('INSERT INTO %I (%s) SELECT %s FROM %I',
                           parent || '_moving', columns, columns, source);
            EXECUTE format('DROP TABLE %I', source);
        END LOOP;

        FOR month IN
            EXECUTE format('SELECT DISTINCT date_trunc(''month'', ts AT TIME ZONE ''UTC'')::date FROM %I',
                           parent || '_moving')
        LOOP
            -- Same names and bounds as in partitions.rs
            EXECUTE format('CREATE TABLE %I PARTITION OF %I FOR VALUES FROM (%L) TO (%L)',
                           parent || to_char(month, '_YYYY_MM'), parent,
                           month || ' 00:00:00+00', (month + INTERVAL '1 month')::date || ' 00:00:00+00');
        END LOOP;

        EXECUTE format('INSERT INTO %I (%s) SELECT %s FROM %I', parent, columns, columns, parent || '_moving');
        EXECUTE format('DROP TABLE %I', parent || '_moving');
    END LOOP;
END $$;
