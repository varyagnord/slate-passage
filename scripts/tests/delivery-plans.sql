-- Run only on an isolated PostgreSQL fixture.
\set ON_ERROR_STOP on
BEGIN;
CREATE TEMP TABLE batches AS SELECT i id,i/100 batch,(i/100)%200 seller FROM generate_series(1,250000) i;
CREATE INDEX ON batches(seller,id DESC);
CREATE TEMP TABLE jobs AS SELECT i id,now()-i*interval '1 second' created_at,
 CASE WHEN i%500=0 THEN NULL ELSE now() END claimed_at FROM generate_series(1,250000) i;
CREATE INDEX ON jobs(created_at DESC);
CREATE TEMP TABLE leases AS SELECT i id,now()-i*interval '1 second' next_retry_at,
 CASE WHEN i%500=0 THEN 'sending' ELSE 'sent' END state FROM generate_series(1,250000) i;
CREATE TEMP TABLE invoices AS SELECT i id,now()-i*interval '1 second' created_at,
 CASE WHEN i%500=0 THEN 'pending' ELSE 'paid' END status, i%3 terminal_public_id,
 'mspos'::text fiscal_source,false is_test,'renewal'::text kind,NULL::timestamp voided_at,
 'cloudpayments'::text provider,'{}'::jsonb receipt_payload FROM generate_series(1,250000) i;
CREATE INDEX ON invoices(status);
ANALYZE batches;
ANALYZE jobs;
ANALYZE leases;
ANALYZE invoices;
PREPARE batch_q AS SELECT count(*) FILTER(WHERE seller=34), count(*) FILTER(WHERE seller<>34) FROM batches WHERE batch=1234;
PREPARE jobs_q AS SELECT id FROM jobs WHERE claimed_at IS NULL ORDER BY created_at,id LIMIT 1 FOR UPDATE SKIP LOCKED;
PREPARE lease_q AS SELECT id FROM leases WHERE state='sending' AND next_retry_at<now();
PREPARE invoice_q AS SELECT id FROM invoices WHERE status='pending' AND kind='renewal' AND terminal_public_id=1 AND fiscal_source='mspos' AND NOT is_test AND provider='cloudpayments' AND voided_at IS NULL AND receipt_payload IS NOT NULL ORDER BY created_at,id LIMIT 8;
\o
EXPLAIN (ANALYZE,BUFFERS,VERBOSE) EXECUTE batch_q;
EXPLAIN (ANALYZE,BUFFERS,VERBOSE) EXECUTE jobs_q;
EXPLAIN (ANALYZE,BUFFERS,VERBOSE) EXECUTE lease_q;
EXPLAIN (ANALYZE,BUFFERS,VERBOSE) EXECUTE invoice_q;
EXPLAIN (ANALYZE,BUFFERS,VERBOSE) EXECUTE batch_q;
EXPLAIN (ANALYZE,BUFFERS,VERBOSE) EXECUTE jobs_q;
EXPLAIN (ANALYZE,BUFFERS,VERBOSE) EXECUTE lease_q;
EXPLAIN (ANALYZE,BUFFERS,VERBOSE) EXECUTE invoice_q;
CREATE INDEX ON batches(batch,seller);
CREATE INDEX ON jobs(created_at,id) WHERE claimed_at IS NULL;
CREATE INDEX ON leases(next_retry_at) WHERE state='sending';
CREATE INDEX ON invoices(terminal_public_id,fiscal_source,is_test,created_at,id)
 WHERE kind='renewal' AND status='pending' AND voided_at IS NULL AND provider='cloudpayments' AND receipt_payload IS NOT NULL;
EXPLAIN (ANALYZE,BUFFERS,VERBOSE) EXECUTE batch_q;
EXPLAIN (ANALYZE,BUFFERS,VERBOSE) EXECUTE jobs_q;
EXPLAIN (ANALYZE,BUFFERS,VERBOSE) EXECUTE lease_q;
EXPLAIN (ANALYZE,BUFFERS,VERBOSE) EXECUTE invoice_q;
EXPLAIN (ANALYZE,BUFFERS,VERBOSE) EXECUTE batch_q;
EXPLAIN (ANALYZE,BUFFERS,VERBOSE) EXECUTE jobs_q;
EXPLAIN (ANALYZE,BUFFERS,VERBOSE) EXECUTE lease_q;
EXPLAIN (ANALYZE,BUFFERS,VERBOSE) EXECUTE invoice_q;
ROLLBACK;
