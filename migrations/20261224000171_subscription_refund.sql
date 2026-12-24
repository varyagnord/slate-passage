ALTER TABLE subscription_notices ADD COLUMN lease_until timestamptz;
ALTER TABLE subscription_receipt_jobs DROP CONSTRAINT subscription_receipt_jobs_installment_check,
 ADD CHECK(installment>=1 AND (kind='refund' OR installment<=12));
-- Allocate from cumulative totals. Rounding independent portions loses pennies.
CREATE FUNCTION subscription_return(inv uuid, bank text, k bigint) RETURNS text LANGUAGE plpgsql AS $$
DECLARE i subscription_invoices; previous bigint; seq int; portion bigint; balance bigint=k;
 line jsonb; parts jsonb='[]'; remaining bigint; job subscription_receipt_jobs;
 fee bigint; review boolean=false;
BEGIN
 SELECT * INTO STRICT i FROM subscription_invoices WHERE id=inv FOR UPDATE;
 IF EXISTS(SELECT FROM subscription_refunds WHERE bank_id=bank) THEN
  IF EXISTS(SELECT FROM subscription_refunds WHERE bank_id=bank AND invoice_id=inv AND amount=k) THEN RETURN 'duplicate'; END IF;
  RETURN 'invalid';
 END IF;
 SELECT coalesce(sum(amount),0),count(*)+1 INTO previous,seq FROM subscription_refunds WHERE invoice_id=inv;
 IF i.status<>'paid' OR k<=0 OR k>i.amount_kopecks-previous THEN RETURN 'invalid'; END IF;
 FOR line IN SELECT value FROM jsonb_array_elements(i.receipt_lines) LOOP
  portion:=round((line->>'amount_kopecks')::numeric*(previous+k)/i.amount_kopecks)
          -round((line->>'amount_kopecks')::numeric*previous/i.amount_kopecks);
  IF jsonb_array_length(i.receipt_lines)=2 AND line=i.receipt_lines->1 THEN portion:=balance; END IF;
  IF portion=0 THEN CONTINUE; END IF;
  balance:=balance-portion;
  parts:=parts||jsonb_build_array(line||jsonb_build_object('amount_kopecks',portion));
  IF line->>'method'='1' THEN
   remaining:=portion;
   FOR job IN SELECT * FROM subscription_receipt_jobs WHERE invoice_id=inv AND kind='support_offset'
           AND state='awaiting_service' ORDER BY installment DESC FOR UPDATE LOOP
    EXIT WHEN remaining=0;
    IF remaining>=job.offset_kopecks THEN
     UPDATE subscription_receipt_jobs SET state='voided' WHERE request_id=job.request_id;
     remaining:=remaining-job.offset_kopecks;
    ELSE
     UPDATE subscription_receipt_jobs SET offset_kopecks=offset_kopecks-remaining,
      lines=jsonb_set(lines,'{0,amount_kopecks}',to_jsonb(offset_kopecks-remaining)) WHERE request_id=job.request_id;
     remaining:=0;
    END IF;
   END LOOP;
   review:=remaining>0;
  END IF;
 END LOOP;
 IF balance<>0 THEN RAISE EXCEPTION 'Refund amount mismatch'; END IF;
 fee:=round(i.platform_fee_kopecks::numeric*(previous+k)/i.amount_kopecks)-round(i.platform_fee_kopecks::numeric*previous/i.amount_kopecks);
 INSERT INTO subscription_refunds(bank_id,invoice_id,amount,fee_return,lines) VALUES(bank,inv,k,fee,parts);
 INSERT INTO subscription_receipt_jobs(invoice_id,kind,installment,lines,electronic_kopecks,offset_kopecks,state,due_at)
 VALUES(inv,'refund',seq,parts,k,0,CASE WHEN review OR i.fiscal_source='cloud_checks' THEN 'reconcile' ELSE 'pending' END,now());
 RETURN CASE WHEN previous+k=i.amount_kopecks THEN 'full' ELSE 'partial' END;
END $$;
