-- psql -X -q -v ON_ERROR_STOP=1 -v month=2026-12-01 -f scripts/agency-journal.sql
-- Monthly accountant workpaper. Read only. No account numbers, names or fiscal secrets.
\set ON_ERROR_STOP on
BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY;
SET LOCAL TIME ZONE 'Europe/Moscow';
SET LOCAL statement_timeout = '30s';
COPY (
 WITH bounds AS (
  SELECT date_trunc('month', :'month'::date)::date AS start
 ), events AS (
  SELECT l.batch,l.operation,b.settled,l.sale,l.model,l.gross,l.acquiring,l.net,l.income,l.principal,
   CASE WHEN l.gross>0 THEN o.paid_at ELSE f.occurred_at END AS effective,
   i.seller_id,i.seller_agreement_id,ar.id AS report,d.recorded_at AS accepted,
   EXISTS (SELECT FROM payout_bank_postings x WHERE x.bank=m.bank AND x.source_digest=m.source_digest AND x.reverses=m.operation) AS reversed,
   t.reviewed_at
  FROM cp_batches b JOIN cp_lines l USING(batch) JOIN payout_bank_postings m ON m.id=b.posting
  JOIN orders o ON o.id=l.sale JOIN order_items i ON i.order_id=l.sale
  LEFT JOIN cloudpayments_refunds f ON f.order_id=l.sale AND f.transaction_id=l.operation
  LEFT JOIN cp_tax_reviews t ON t.batch=b.batch
  LEFT JOIN LATERAL (
    SELECT r.id FROM current_payout_reports r JOIN payout_report_items p ON p.report_version=r.id
    WHERE p.item_id=i.id AND r.seller_id=i.seller_id AND r.state='accepted'
    ORDER BY r.published_at DESC,r.id LIMIT 1
  ) ar ON true LEFT JOIN payout_report_decisions d ON d.report_version=ar.id
  CROSS JOIN bounds WHERE b.settled>=start AND b.settled<start+interval '1 month'
 )
 SELECT settled,batch,operation,sale,effective::date AS operation_day,model,seller_id,seller_agreement_id,
  gross AS gross_kop,acquiring AS acquiring_kop,net AS bank_kop,income AS platform_kop,principal AS principal_kop,
  report,accepted::date AS decision_day,reviewed_at::date AS tax_check_day,
  CASE WHEN reversed THEN 'BANK_REVERSAL' WHEN income IS NULL OR effective IS NULL THEN 'MANUAL'
       WHEN date_trunc('month',effective)::date<>date_trunc('month',settled)::date THEN 'PERIOD_CHECK'
       WHEN reviewed_at IS NULL THEN 'TAX_CHECK' WHEN model='agent' AND report IS NULL THEN 'REPORT_PENDING'
       WHEN gross<0 THEN 'REFUND_CHECK' ELSE 'DRAFT' END AS review
 FROM events ORDER BY settled,batch,operation
) TO STDOUT WITH (FORMAT CSV,HEADER,DELIMITER ';');
COMMIT;
