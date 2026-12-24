-- ONDO PERPS (ondoperps.xyz) is a perpetual futures exchange (crypto, equities, indices, commodities, FX), quoted in USD.
-- Fees set 2026-12-24: maker -0.5 bps (rebate), taker 2.2 bps (Ondo's highest volume tier).
INSERT INTO exchanges (name, maker_fee, taker_fee)
VALUES ('ondo', -0.00005, 0.00022)
ON CONFLICT (name) DO NOTHING;

-- Rollback: DELETE FROM exchanges WHERE name = 'ondo';
