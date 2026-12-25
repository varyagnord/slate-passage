-- A reconciliation view, never an instruction to the cash register. Group by legal
-- counterparty and signed contract within one collection. Historical seller type
-- comes from the signed agreement. No substitution of today's profile.
CREATE VIEW npd_fee_lines AS
 SELECT n.order_id,n.item_id,n.seller_id,i.seller_agreement_id AS agreement_id,
        a.doc_version,n.received_at,n.platform_fee_kopecks AS fee,n.line_total_kopecks AS gross,
        n.refunded, i.refunded_by, n.seller_net_kopecks AS net,
        l.created_at AS booked, l.amount_kopecks AS booked_fee,
        i.activation_mode='deferred' OR EXISTS (
          SELECT FROM marketplace_activation_events v WHERE v.item_id=i.id AND v.kind='grant'
        ) OR (i.builtin_license AND i.qty<>(SELECT count(*) FROM license_grants g WHERE g.order_item_id=i.id))
        AS check_access
 FROM npd_tax_positions n JOIN order_items i ON i.id=n.item_id AND i.order_id=n.order_id
 JOIN seller_agreements a ON a.id=i.seller_agreement_id AND a.user_id=n.seller_id AND a.inn=n.seller_inn
 JOIN orders o ON o.id=n.order_id AND o.fiscal_receipt_status IS DISTINCT FROM 'test'
 LEFT JOIN ledger_entries l ON l.order_id=i.order_id AND l.entry_type='platform_fee'
        AND l.idempotency_key=i.id::text||':platform_fee'
 WHERE i.sale_legal_model='agent' AND a.legal_type='self_employed_npd';

CREATE VIEW npd_settlement_events AS
 SELECT 'fee'::text AS event,order_id AS reference,seller_id,agreement_id,doc_version,
        received_at AS event_at,sum(fee)::bigint AS amount,
        CASE WHEN received_at IS NULL THEN 'missing_collection'
             WHEN bool_or(fee<0 OR gross<>net+fee OR (fee>0 AND (booked IS NULL OR booked_fee IS DISTINCT FROM fee))) THEN 'mismatch'
             WHEN bool_or(check_access) THEN 'access_review'
             WHEN doc_version='2.3' THEN 'offset' ELSE 'contract_review' END AS status
 FROM npd_fee_lines
 GROUP BY order_id,seller_id,agreement_id,doc_version,received_at
 HAVING sum(fee)<>0 OR bool_or(gross<>net+fee)
 UNION ALL
 -- Partial refunds require reconciliation against the prior fiscal document.
 -- Never derive a cash amount from a fresh percentage or charge the full fee twice.
 SELECT 'refund',f.item_id,f.seller_id,f.agreement_id,f.doc_version,
        (SELECT max(e.movement_at) FROM npd_tax_events e WHERE e.item_id=f.item_id AND e.amount<0),
        CASE WHEN f.refunded=f.gross THEN f.fee END,
        CASE WHEN f.refunded=f.gross THEN 'refund_review' ELSE 'partial_review' END
 FROM npd_fee_lines f WHERE f.refunded>0 AND f.fee>0
 UNION ALL
 -- Exactly one row per bank match even if there are multiple order lines.
 SELECT CASE WHEN b.kind='executed' THEN 'payout' ELSE 'bank_return' END,
        coalesce(posting.id,p.id),p.seller_id,NULL::uuid,NULL::text,posting.booked_at,
        coalesce(b.matched_amount,posting.amount),
        CASE WHEN posting.id IS NULL OR NOT st.bank_api OR posting.currency<>'RUB'
              OR posting.amount<>coalesce(b.matched_amount,posting.amount)
              OR (b.kind='executed' AND (posting.direction<>'debit' OR posting.amount<>p.amount))
              OR (b.kind='returned' AND posting.direction<>'credit')
             THEN 'bank_review' ELSE 'payment_review' END
 FROM payout_instructions p JOIN payout_statement_matches b ON b.instruction_id=p.id
 LEFT JOIN payout_bank_postings posting ON posting.id=b.posting_id
 LEFT JOIN payout_bank_statements st ON st.id=posting.statement_id
 WHERE b.kind IN ('executed','returned') AND EXISTS (
 SELECT FROM payout_allocations pa JOIN npd_fee_lines f ON f.item_id=pa.item_id
 WHERE pa.instruction_id=p.id AND p.seller_id=f.seller_id
 );
