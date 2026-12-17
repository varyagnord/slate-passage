-- Legacy orders carry one principal on the header. Each shared KKT line freezes its own INN.
ALTER TABLE npd_orders DROP CONSTRAINT npd_orders_bank_check;
ALTER TABLE npd_orders ADD CHECK(bank IN ('tochka','tbank') OR (bank='sber' AND pilot_id IS NULL));
ALTER TABLE order_items ADD COLUMN npd_inn text CHECK(npd_inn IS NULL OR
 (npd_inn ~ '^[0-9]{12}$' AND sale_legal_model='agent' AND seller_agreement_id IS NOT NULL));
CREATE INDEX npd_reserved_items ON order_items(seller_id,order_id) INCLUDE(line_total_kopecks) WHERE npd_inn IS NOT NULL;
CREATE VIEW npd_lines AS
 SELECT n.order_id,i.id AS item_id,i.seller_id,i.line_total_kopecks,n.kind,n.buyer_inn,n.buyer_name,
        coalesce(i.npd_inn,n.seller_inn) AS seller_inn,n.pilot_id,n.bank,n.source_bik,n.source_account,
        i.refunded_by,EXISTS(SELECT FROM order_items x WHERE x.order_id=i.order_id AND x.id<>i.id) AS multi
 FROM npd_orders n JOIN order_items i USING(order_id)
 WHERE i.npd_inn IS NOT NULL OR (i.npd_inn IS NULL AND i.seller_agreement_id=n.seller_agreement);
CREATE OR REPLACE VIEW npd_tax_positions AS
 SELECT n.order_id,i.seller_id,i.module_id,i.id AS item_id,i.line_total_kopecks,
    i.platform_fee_kopecks,i.seller_net_kopecks,
    CASE n.kind WHEN 'b2c_individual' THEN 4 ELSE 6 END::smallint AS rate,
    n.buyer_inn,n.buyer_name,n.seller_inn,
    date_trunc('month',c.received_at AT TIME ZONE 'Europe/Moscow')::date AS period,
    c.received_at,CASE WHEN n.multi THEN CASE WHEN i.refunded_by IS NULL THEN 0 ELSE i.line_total_kopecks END
         ELSE coalesce((SELECT sum(r.amount_kopecks) FROM marketplace_refund_operations r WHERE r.order_id=o.id),0)::bigint END AS refunded
 FROM npd_lines n JOIN orders o ON o.id=n.order_id JOIN order_items i ON i.id=n.item_id
 LEFT JOIN npd_collections c ON c.order_id=o.id
 WHERE o.status IN ('paid','refunded') AND o.paid_at IS NOT NULL;

CREATE OR REPLACE FUNCTION npd_store_capacity(seller uuid,additional bigint) RETURNS boolean LANGUAGE sql STABLE AS $$
 WITH clock AS (SELECT (now() AT TIME ZONE 'Europe/Moscow')::date AS today)
 SELECT coalesce((SELECT e.outside_income+npd_year_income(seller,today)+additional+
    coalesce((SELECT sum(n.line_total_kopecks) FROM npd_lines n
      JOIN orders o ON o.id=n.order_id LEFT JOIN cloudpayments_orders c ON c.order_id=o.id
      WHERE n.seller_id=seller AND o.status='pending' AND
         (c.order_id IS NULL OR c.expires_at>now() OR c.checked_at IS NOT NULL)),0)<=npd_tax_limit()
  FROM payout_npd_evidence e JOIN seller_profiles sp ON sp.user_id=e.seller_id AND sp.inn=e.inn
  WHERE e.seller_id=seller AND e.business_day=today ORDER BY e.id DESC LIMIT 1),false)
 FROM clock
$$;

-- Preserve the actual KKT operation for OFD matching. Evidence is unique per item in a basket.
CREATE OR REPLACE VIEW npd_tax_events AS
 SELECT n.order_id,n.seller_id,n.period,r.movement_at,n.rate,n.buyer_inn,
    r.op||k.suffix AS operation,r.amount,
    CASE WHEN n.period IS NULL OR r.movement_at IS NULL OR r.movement_at<n.received_at THEN 'review'
      WHEN e.method IS NOT NULL THEN 'confirmed'
      WHEN n.rate=6 THEN 'manual'
      WHEN EXISTS(SELECT FROM mspos_jobs mj WHERE mj.order_id=n.order_id AND mj.operation=r.op AND mj.ofd_at IS NOT NULL) THEN 'fns_check'
      WHEN j.state='confirmed' THEN 'fns_check'
      ELSE coalesce(j.state,'review') END AS status,n.item_id
 FROM npd_tax_positions n JOIN npd_lines l USING(item_id)
 CROSS JOIN LATERAL (SELECT CASE WHEN l.multi THEN ':'||n.item_id::text ELSE '' END AS suffix) k
 CROSS JOIN LATERAL (
    SELECT 'sale'::text AS op,n.received_at AS movement_at,n.line_total_kopecks AS amount
    UNION ALL SELECT f.operation,f.occurred_at,CASE WHEN l.multi THEN -n.line_total_kopecks ELSE -f.amount_kopecks END
      FROM marketplace_refund_operations f WHERE f.order_id=n.order_id AND (NOT l.multi OR f.operation='cloud:'||l.refunded_by)
 ) r
 LEFT JOIN npd_fns_evidence e ON e.order_id=n.order_id AND e.operation=r.op||k.suffix
 LEFT JOIN npd_receipt_jobs j ON j.order_id=n.order_id AND j.operation=r.op;
CREATE OR REPLACE VIEW cp_release AS
 SELECT l.sale,p.bank,(p.accounts->p.bank->>'bik') bik,(p.accounts->p.bank->>'account') account
 FROM cp_lines l JOIN cp_batches b USING(batch) JOIN cp_tax_reviews t USING(batch)
 JOIN payout_bank_postings m ON m.id=b.posting JOIN payout_bank_statements st ON st.id=m.statement_id AND st.bank_api
 JOIN (SELECT s.entity,coalesce(cs.bank,s.bank) bank,f.accounts,cs.digest FROM settlement_bindings s JOIN settlement_profiles f USING(revision) LEFT JOIN cp_order_sources cs ON cs.sale=s.entity WHERE s.scope='market') p
 ON p.entity=l.sale AND p.bank=m.bank AND (p.digest IS NULL OR p.digest=m.source_digest)
 AND m.source_digest=encode(sha256(convert_to('bank-account-v1/'||(p.accounts->p.bank->>'bik')||'/'||(p.accounts->p.bank->>'account'),'UTF8')),'hex')
 WHERE l.gross>0 AND l.model IN ('agent','mixed') AND l.income IS NOT NULL
 AND EXISTS(SELECT FROM cloudkassir_receipts r WHERE r.order_id=l.sale AND r.kind='Income' AND r.confirmed_at IS NOT NULL)
 AND NOT EXISTS(SELECT FROM cloudpayments_refunds f WHERE f.order_id=l.sale AND NOT EXISTS(
 SELECT FROM cp_lines x JOIN cp_tax_reviews tx USING(batch) JOIN cloudkassir_receipts rc ON rc.order_id=x.sale
 JOIN cp_batches fb ON fb.batch=x.batch JOIN payout_bank_postings fm ON fm.id=fb.posting
 AND fm.bank=m.bank AND fm.source_digest=m.source_digest
 AND NOT EXISTS(SELECT FROM payout_bank_postings rr WHERE rr.bank=fm.bank AND rr.source_digest=fm.source_digest AND rr.reverses=fm.operation)
 WHERE rc.refund_transaction_id=x.operation AND rc.confirmed_at IS NOT NULL
 AND x.sale=l.sale AND x.operation=f.transaction_id AND x.gross=-f.amount_kopecks))
 AND NOT EXISTS(SELECT FROM payout_bank_postings rev WHERE rev.bank=m.bank AND rev.source_digest=m.source_digest AND rev.reverses=m.operation);
CREATE OR REPLACE VIEW payout_candidates AS
 SELECT v.*,r.mode,r.preferred_bank,r.account_id,r.beneficiary_ref,
 coalesce(n.source_bik,funding.accounts->r.preferred_bank->>'bik',cp.bik,b.billing_snapshot#>>'{bank,bik}') AS bik,
 coalesce(n.source_account,funding.accounts->r.preferred_bank->>'account',cp.account,b.billing_snapshot#>>'{bank,account}') AS account,
 ri.report_version,v.remaining-coalesce(t.booked,0)-coalesce(t.sent,0) AS free
 FROM payout_sale_balances v JOIN payout_order_routes r USING(order_id)
 LEFT JOIN cp_release cp ON cp.sale=v.order_id
 LEFT JOIN cp_order_sources cs ON cs.sale=v.order_id
 LEFT JOIN settlement_bindings bind ON bind.scope='market' AND bind.entity=cs.sale
 LEFT JOIN settlement_profiles funding ON funding.revision=bind.revision
 LEFT JOIN business_orders b USING(order_id)
 LEFT JOIN npd_lines n ON n.item_id=v.item_id
 LEFT JOIN seller_profiles sp ON sp.user_id=v.seller_id
 JOIN payout_policy policy ON policy.singleton
 JOIN payout_report_items ri ON ri.item_id=v.item_id AND ri.amount=v.remaining
 JOIN current_payout_reports rep ON rep.id=ri.report_version AND rep.seller_id=v.seller_id AND rep.state='accepted'
 LEFT JOIN payout_item_totals t ON t.item_id=v.item_id
 WHERE v.check_state='matched' AND v.sale_legal_model='agent'
 AND v.available_after<=now() AND v.paid_at>=policy.starts_at
 AND (
    (n.order_id IS NULL AND sp.legal_type IN ('ooo','ip') AND sp.tax_regime<>'npd'
        AND ((v.source='bank_invoice' AND NOT b.is_test) OR (v.source='cloudpayments' AND r.mode='operating' AND cp.sale IS NOT NULL AND ((cs.sale IS NULL AND cp.bank=r.preferred_bank) OR (cs.sale IS NOT NULL AND funding.accounts->r.preferred_bank->>'account' IS NOT NULL AND funding.accounts->r.preferred_bank->>'bik' IS NOT NULL))))
        AND (r.mode='operating' OR EXISTS(SELECT FROM payout_nominal_credits c WHERE c.order_id=v.order_id AND c.account_id=r.account_id AND c.beneficiary_ref=r.beneficiary_ref)))
    OR (n.order_id IS NOT NULL AND sp.tax_regime='npd' AND sp.legal_type IN ('ip','self_employed_npd')
        AND r.mode='operating' AND ((n.pilot_id IS NOT NULL AND EXISTS(SELECT FROM npd_settlement_items x WHERE x.order_id=v.order_id))
           OR (n.pilot_id IS NULL AND cs.sale IS NOT NULL AND cp.sale IS NOT NULL AND n.bank=r.preferred_bank))
        AND EXISTS(SELECT FROM payout_reportable_sales x JOIN npd_tax_positions t ON t.item_id=x.item_id
             WHERE x.item_id=v.item_id AND x.gross_refund=ri.refunded AND x.line_total_kopecks=ri.gross
             AND x.fee_after_refund=ri.fee AND t.period=ri.npd_tax_period AND t.rate=ri.npd_rate
             AND t.buyer_inn IS NOT DISTINCT FROM ri.npd_buyer_inn)
        AND NOT EXISTS(SELECT FROM npd_tax_events e WHERE e.item_id=v.item_id AND e.status<>'confirmed'))
 );
