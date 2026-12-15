-- Run read-only inside the marketplace PostgreSQL database. Output contains no amounts or identifiers.
\set ON_ERROR_STOP on
BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY;
SET LOCAL TIME ZONE 'Europe/Moscow';
SET LOCAL statement_timeout = '20s';
WITH latest AS (
 SELECT DISTINCT ON (bank,source_digest) bank,source_digest,as_of FROM payout_bank_statements
 WHERE bank_api AND beneficiary='' ORDER BY bank,source_digest,as_of DESC
)
SELECT bank,count(*) AS accounts,min(as_of)::timestamp(0) AS oldest_snapshot_msk,
 count(*) FILTER(WHERE as_of<now()-interval '30 minutes') AS stale_accounts
 FROM latest GROUP BY bank ORDER BY bank;
SELECT
 count(*) AS settlements,
 count(*) FILTER(WHERE NOT reviewed OR reversed) AS unresolved,
 count(*) FILTER(WHERE mixed OR cross_period OR income IS NULL) AS special_review,
 count(*) FILTER(WHERE reversed) AS reversals
FROM treasury_checks;
SELECT count(*) AS operations_without_register
FROM cp_expected x WHERE NOT EXISTS (SELECT FROM cp_lines l WHERE l.operation=x.operation AND l.sale=x.sale AND l.gross=x.gross);
SELECT p.fiscal_source,p.smoke,count(*) AS transactions,
 count(*) FILTER(WHERE NOT EXISTS(SELECT FROM cloudkassir_receipts r WHERE r.order_id=o.id AND r.kind='Income' AND r.confirmed_at IS NOT NULL)) AS missing_receipts
FROM orders o JOIN cloudpayments_orders p ON p.order_id=o.id
WHERE o.paid_at IS NOT NULL AND NOT p.is_test GROUP BY p.fiscal_source,p.smoke;
SELECT count(*) AS refunds_without_receipt FROM cloudpayments_refunds f
JOIN cloudpayments_orders p ON p.order_id=f.order_id WHERE NOT p.is_test AND NOT EXISTS
(SELECT FROM cloudkassir_receipts r WHERE r.order_id=f.order_id AND r.refund_transaction_id=f.transaction_id AND r.confirmed_at IS NOT NULL);
COMMIT;
