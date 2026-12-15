-- A request wakes only the already configured, read-only statement importers.
CREATE TABLE treasury_refresh (
 singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton),
 requested_at timestamptz NOT NULL DEFAULT now(),
 requested_by uuid NOT NULL REFERENCES users
);
CREATE INDEX treasury_latest ON payout_bank_statements(bank,source_digest,as_of DESC)
 WHERE bank_api AND beneficiary='';
CREATE VIEW treasury_checks AS
 SELECT c.*,m.bank,right(m.operation,10) AS bank_ref,
 EXISTS (SELECT FROM payout_bank_postings r WHERE r.bank=m.bank AND r.source_digest=m.source_digest AND r.reverses=m.operation) AS reversed,
 EXISTS (SELECT FROM cp_lines l JOIN orders o ON o.id=l.sale
 LEFT JOIN cloudpayments_refunds f ON f.order_id=l.sale AND f.transaction_id=l.operation
 WHERE l.batch=c.batch AND date_trunc('month',(CASE WHEN l.gross>0 THEN o.paid_at ELSE f.occurred_at END) AT TIME ZONE 'Europe/Moscow')::date
 IS DISTINCT FROM date_trunc('month',c.settled::timestamp)::date) AS cross_period,
 (SELECT count(DISTINCT model)>1 FROM cp_lines l WHERE l.batch=c.batch) AS mixed
 FROM cp_summary c JOIN payout_bank_postings m ON m.id=c.posting;
ALTER TABLE payout_statement_sync ADD COLUMN started_at timestamptz;
