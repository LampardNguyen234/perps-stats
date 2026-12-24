-- BULK (bulk.trade) is a perpetual futures DEX (crypto, equities, indices, commodities), quoted in USD.
-- Fees set 2026-12-24: maker 0, taker 2.2 bps (Bulk's highest volume tier for crypto markets).
INSERT INTO exchanges (name, maker_fee, taker_fee)
VALUES ('bulk', 0, 0.00022)
ON CONFLICT (name) DO NOTHING;

-- Rollback: DELETE FROM exchanges WHERE name = 'bulk';
