-- Retain sale-level MSPOS accounting from 199. Reports only freeze buyer identity.
ALTER TABLE payout_report_items
    ADD COLUMN IF NOT EXISTS npd_buyer_name TEXT;

CREATE OR REPLACE VIEW payout_report_rows AS
SELECT v.*,
       n.rate,
       n.buyer_inn,
       n.period AS npd_period,
       CASE WHEN n.order_id IS NOT NULL THEN n.period
            ELSE date_trunc('month', v.paid_at AT TIME ZONE 'Europe/Moscow')::date END AS report_period,
       n.buyer_name
FROM payout_reportable_sales v
JOIN payout_policy p ON p.singleton
LEFT JOIN npd_tax_positions n ON n.item_id = v.item_id
WHERE v.paid_at >= p.starts_at;
