-- A fee belongs to the signed supplier of each line. Neither a report
-- nor a payout can enqueue a job. No historical rescan.
SET lock_timeout='5s';
ALTER TABLE mspos_control ADD COLUMN sale_fee_sdk boolean NOT NULL DEFAULT false;
ALTER TABLE mspos_jobs ADD COLUMN fee_order uuid REFERENCES npd_orders(order_id),
 ADD COLUMN fee_contract uuid REFERENCES seller_agreements(id),
 ADD UNIQUE (fee_order,fee_contract),
 ADD CHECK ((fee_order IS NULL)=(fee_contract IS NULL)),
 DROP CONSTRAINT exactly_one_sale_source, DROP CONSTRAINT mspos_jobs_check,
 ADD CONSTRAINT exactly_one_sale_source CHECK(num_nonnulls(order_id,subscription_job,fee_order)=1),
 ADD CONSTRAINT sale_fee_kind CHECK (
    (fee_order IS NULL AND (kind='Income')=(operation='sale') AND operation<>'sale_fee')
    OR (fee_order IS NOT NULL AND operation='sale_fee' AND kind='Income'));

CREATE VIEW npd_sale_offsets AS
SELECT n.order_id,e.seller_id,e.agreement_id AS seller_agreement, greatest(o.paid_at,e.event_at) settled_at,
       e.amount,u.email::text email,s.legal_name
FROM npd_orders n
JOIN npd_settlement_events e ON e.reference=n.order_id AND e.event='fee' AND e.status='offset'

JOIN seller_agreements a ON a.id=e.agreement_id AND a.kind='joining_statement'
JOIN seller_profiles s ON s.user_id=e.seller_id AND s.legal_type='self_employed_npd'
 AND s.tax_regime='npd' AND s.inn=a.inn
JOIN users u ON u.id=s.user_id AND u.email_verified_at IS NOT NULL AND NOT u.is_anonymized
JOIN orders o ON o.id=n.order_id AND o.status='paid' AND o.paid_at IS NOT NULL AND a.signed_at<=o.created_at
JOIN npd_collections c ON c.order_id=o.id AND c.source='cloud_webhook' AND c.reference=o.external_payment_id
JOIN cloudpayments_orders p ON p.order_id=o.id AND p.fiscal_source='mspos'
 AND NOT p.is_test AND NOT p.smoke AND p.refunded_kopecks=0
WHERE n.kind='b2c_individual' AND e.amount BETWEEN 1 AND 100000000
 AND length(u.email)<=64 AND u.email::text ~ '^[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+[.][A-Za-z]{2,}$'
 AND length(btrim(s.legal_name))>0
 AND EXISTS(SELECT FROM platform_fiscal_config WHERE kkt_taxation_system=1 AND direct_vat_code IS NULL)
 AND NOT EXISTS(SELECT FROM marketplace_refund_operations r WHERE r.order_id=o.id)
 AND NOT EXISTS(SELECT FROM order_items i WHERE i.order_id=o.id AND i.seller_agreement_id=a.id AND
    (coalesce(i.npd_inn,n.seller_inn) IS DISTINCT FROM a.inn OR i.seller_id IS DISTINCT FROM a.user_id
      OR i.sale_legal_model IS DISTINCT FROM 'agent' OR i.refunded_by IS NOT NULL OR i.pending_slots>0))
 AND (SELECT sum(i.platform_fee_kopecks) FROM order_items i WHERE i.order_id=o.id AND i.seller_agreement_id=a.id)=e.amount
 AND (SELECT sum(i.line_total_kopecks) FROM order_items i WHERE i.order_id=o.id)=o.total_kopecks
 AND EXISTS(SELECT FROM mspos_jobs j WHERE j.order_id=o.id AND j.operation='sale' AND j.amount=o.total_kopecks);

CREATE FUNCTION queue_sale_fee(target uuid) RETURNS void LANGUAGE sql AS $$
 INSERT INTO mspos_jobs(fee_order,fee_contract,operation,kind,amount,body)
 SELECT order_id,seller_agreement,'sale_fee','Income',amount,jsonb_build_object(
   'Items',jsonb_build_array(jsonb_build_object('quantity',1,'unitCode',0,'object',11,'method',4,
     'vat',NULL,'label','Агентское вознаграждение по заказу '||order_id::text,
     'price',amount/100.0,'amount',amount/100.0)),
   'amounts',jsonb_build_object('provision',amount/100.0),
   'taxationSystem',1,'calculationPlace','miropencart.ru','russiaTimeZone',2,
   'isInternetPayment',true,'isBso',false,'customerInfo',legal_name,'email',email)
 FROM npd_sale_offsets WHERE order_id=target
 ON CONFLICT(fee_order,fee_contract) DO NOTHING
$$;

CREATE FUNCTION protect_sale_fee() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF OLD.fee_order IS NOT NULL THEN
   IF TG_OP='DELETE' OR ROW(NEW.id,NEW.fee_order,NEW.fee_contract,NEW.body,NEW.amount,NEW.kind,NEW.operation,NEW.created_at)
        IS DISTINCT FROM ROW(OLD.id,OLD.fee_order,OLD.fee_contract,OLD.body,OLD.amount,OLD.kind,OLD.operation,OLD.created_at)
      OR (OLD.claimed_at IS NOT NULL AND NEW.claimed_at IS DISTINCT FROM OLD.claimed_at)
      OR (OLD.proof IS NOT NULL AND NEW.proof IS DISTINCT FROM OLD.proof)
      OR (OLD.ofd_at IS NOT NULL AND NEW.ofd_at IS DISTINCT FROM OLD.ofd_at) THEN
     RAISE EXCEPTION 'immutable sale offset';
   END IF;
 ELSIF TG_OP='UPDATE' AND NEW.fee_order IS NOT NULL THEN
   RAISE EXCEPTION 'immutable source';
 END IF;
 IF TG_OP='DELETE' THEN RETURN OLD; END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER preserve_sale_fee BEFORE UPDATE OR DELETE ON mspos_jobs
 FOR EACH ROW EXECUTE FUNCTION protect_sale_fee();
RESET lock_timeout;
