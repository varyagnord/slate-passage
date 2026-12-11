CREATE TABLE acquiring_routes (
    provider text PRIMARY KEY CHECK(provider IN ('cloudpayments','tochka','tbank')),
    cards boolean NOT NULL, sbp boolean NOT NULL, priority smallint NOT NULL CHECK(priority BETWEEN 1 AND 3),
    revision bigint NOT NULL DEFAULT 0
);
INSERT INTO acquiring_routes(provider,cards,sbp,priority) VALUES
    ('cloudpayments',true,false,1),('tochka',false,false,2),('tbank',false,false,3);
CREATE TABLE bank_webhook_receipts(
    id uuid PRIMARY KEY DEFAULT uuidv7(),
    stream text NOT NULL CHECK(stream IN ('tochka','tbank-business','tbank-acquiring')),
    operation text NOT NULL, kind text NOT NULL, digest text NOT NULL CHECK(length(digest)=64),
    received_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE(stream,digest)
);
CREATE INDEX bank_receipt_operation ON bank_webhook_receipts(stream,operation,received_at DESC);
CREATE TRIGGER bank_receipt_immutable BEFORE UPDATE OR DELETE ON bank_webhook_receipts
FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();
-- Date of first transmission, independent of acknowledgements on a later day.
CREATE OR REPLACE FUNCTION payout_needs_approval(target uuid) RETURNS boolean LANGUAGE sql STABLE AS $$
 SELECT i.amount+coalesce((SELECT sum(prev.amount) FROM payout_instructions prev
   WHERE prev.seller_id=i.seller_id AND prev.id<>i.id AND (
     SELECT (min(e.recorded_at) AT TIME ZONE 'Europe/Moscow')::date FROM payout_instruction_events e
     WHERE e.instruction_id=prev.id AND e.kind IN ('submitted','exported','unknown')
   )=(now() AT TIME ZONE 'Europe/Moscow')::date),0)>=15000000
 FROM payout_instructions i WHERE i.id=target
$$;
