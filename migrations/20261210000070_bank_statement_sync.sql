ALTER TABLE payout_bank_postings ALTER COLUMN counterparty_digest DROP NOT NULL;
CREATE TABLE payout_statement_sync (
    bank text NOT NULL CHECK(bank IN ('tochka','tbank')),
    account_digest text NOT NULL,
    business_day date NOT NULL,
    statement_ref text,
    status text NOT NULL CHECK(status IN ('pending','running','done','failed')),
    next_attempt timestamptz NOT NULL DEFAULT now(),
    checked_at timestamptz NOT NULL DEFAULT now(),
    detail text NOT NULL DEFAULT '',
    PRIMARY KEY (bank,account_digest,business_day)
);
ALTER TABLE payout_bank_statements ADD COLUMN bank_api boolean NOT NULL DEFAULT false;
CREATE TABLE payout_bank_return_evidence (
    posting_id uuid PRIMARY KEY REFERENCES payout_bank_postings,
    instruction_id uuid NOT NULL REFERENCES payout_instructions,
    reverses text NOT NULL,
    statement_id uuid NOT NULL REFERENCES payout_bank_statements
);
CREATE TRIGGER immutable BEFORE UPDATE OR DELETE ON payout_bank_return_evidence
FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();
