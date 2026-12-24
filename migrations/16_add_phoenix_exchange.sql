-- PHOENIX (phoenix.trade) is a perpetual futures exchange on Solana (crypto, equities, commodities, FX), quoted in USDC.
-- Fees set 2026-12-24: maker 0.5 bps, taker 3.5 bps (the standard rate; Phoenix's FX markets charge a tenth of it).
INSERT INTO exchanges (name, maker_fee, taker_fee)
VALUES ('phoenix', 0.00005, 0.00035)
ON CONFLICT (name) DO NOTHING;

-- Rollback: DELETE FROM exchanges WHERE name = 'phoenix';
