-- TXFLOW (txflow.com) is a perpetual futures exchange on its own L1 (crypto, equities, commodities, FX), quoted in USDC.
-- Fees set 2026-12-24: maker 0, taker 2.4 bps (TxFlow's highest volume tier, VIP 6; the base tier is 1.5 and 4.5 bps).
INSERT INTO exchanges (name, maker_fee, taker_fee)
VALUES ('txflow', 0, 0.00024)
ON CONFLICT (name) DO NOTHING;

-- Rollback: DELETE FROM exchanges WHERE name = 'txflow';
