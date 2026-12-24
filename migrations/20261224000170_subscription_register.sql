-- Share the existing physical device, its single in-flight lock and proof uniqueness.
ALTER TABLE mspos_control ADD COLUMN subscription_sdk boolean NOT NULL DEFAULT false;
ALTER TABLE mspos_jobs ALTER COLUMN order_id DROP NOT NULL,
 ADD COLUMN subscription_job uuid UNIQUE REFERENCES subscription_receipt_jobs(request_id),
 ADD CONSTRAINT exactly_one_sale_source CHECK (num_nonnulls(order_id,subscription_job)=1);
CREATE TABLE subscription_refunds (
  bank_id text PRIMARY KEY, invoice_id uuid NOT NULL REFERENCES subscription_invoices,
  amount bigint NOT NULL CHECK(amount>0), fee_return bigint NOT NULL CHECK(fee_return BETWEEN 0 AND amount),
  lines jsonb NOT NULL, created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX subscription_refunds_invoice ON subscription_refunds(invoice_id);
CREATE FUNCTION register_subscription_task() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE inv subscription_invoices; receipt jsonb; line jsonb; original jsonb; items jsonb='[]'; k bigint; total bigint=0;
BEGIN
 IF NEW.state<>'pending' THEN RETURN NEW; END IF;
 SELECT * INTO STRICT inv FROM subscription_invoices WHERE id=NEW.invoice_id;
 IF inv.fiscal_source IS DISTINCT FROM 'mspos' OR inv.is_test THEN RETURN NEW; END IF;
 receipt:=inv.receipt_payload#>'{cloudpayments,customerReceipt}';
 IF receipt IS NULL OR inv.status NOT IN ('paid','refunded') THEN RAISE EXCEPTION 'Missing subscription settlement'; END IF;
 FOR line IN SELECT value FROM jsonb_array_elements(NEW.lines) LOOP
  SELECT value INTO STRICT original FROM jsonb_array_elements(receipt->'Items') WHERE value->>'object'=line->>'object';
  k:=(line->>'amount_kopecks')::bigint;
  IF k<=0 OR k>(original->>'amount')::numeric*100 THEN RAISE EXCEPTION 'Invalid subscription item'; END IF;
  total:=total+k;
  items:=items||jsonb_build_array(original||jsonb_build_object('amount',k::numeric/100,'price',k::numeric/100,
    'label',line->>'label','method',(line->>'method')::int));
 END LOOP;
 IF total<>NEW.electronic_kopecks+NEW.offset_kopecks THEN RAISE EXCEPTION 'Unbalanced subscription receipt'; END IF;
 receipt:=receipt||jsonb_build_object('Items',items,'amounts',jsonb_build_object(
   'electronic',NEW.electronic_kopecks::numeric/100,'advancePayment',NEW.offset_kopecks::numeric/100));
 INSERT INTO mspos_jobs(subscription_job,operation,kind,amount,body)
 VALUES(NEW.request_id,CASE WHEN NEW.kind='refund' THEN 'sub:'||NEW.request_id ELSE 'sale' END,
        CASE WHEN NEW.kind='refund' THEN 'IncomeReturn' ELSE 'Income' END,total,receipt)
 ON CONFLICT(subscription_job) DO NOTHING;
 RETURN NEW;
END $$;
CREATE TRIGGER subscription_register AFTER INSERT OR UPDATE OF state ON subscription_receipt_jobs
 FOR EACH ROW EXECUTE FUNCTION register_subscription_task();
CREATE FUNCTION record_subscription_proof() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE j subscription_receipt_jobs;
BEGIN
 IF NEW.subscription_job IS NULL THEN RETURN NEW; END IF;
 IF NEW.ofd_at IS NOT NULL AND OLD.ofd_at IS NULL THEN
 UPDATE subscription_receipt_jobs SET state='issued',issued_at=now(),provider_document_id='mspos-'||NEW.id,
 fiscal_number=NEW.proof->>'fn',fiscal_document_number=NEW.proof->>'fd',fiscal_sign=NEW.proof->>'fp',
 fiscal_url='https://cash-ntt.kontur.ru/?fnSerialNumber='||(NEW.proof->>'fn')||'&fiscalDocumentNumber='||(NEW.proof->>'fd')||'&fiscalSignature='||(NEW.proof->>'fp')
 WHERE request_id=NEW.subscription_job RETURNING * INTO STRICT j;
 IF j.kind='income' THEN UPDATE subscription_invoices SET fiscal_receipt_status='issued',
 fiscal_number=j.fiscal_number,fiscal_document_number=j.fiscal_document_number,fiscal_sign=j.fiscal_sign,
 fiscal_receipt_url=j.fiscal_url WHERE id=j.invoice_id; END IF;
 ELSIF NEW.claimed_at IS NOT NULL AND OLD.claimed_at IS NULL THEN
 UPDATE subscription_receipt_jobs SET state='submitted',submitted_at=now() WHERE request_id=NEW.subscription_job;
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER subscription_proof AFTER UPDATE OF claimed_at,ofd_at ON mspos_jobs FOR EACH ROW EXECUTE FUNCTION record_subscription_proof();
