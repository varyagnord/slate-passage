ALTER TABLE seller_profiles ADD COLUMN verified_at TIMESTAMPTZ,
    ADD COLUMN verified_by UUID REFERENCES users(id) ON DELETE RESTRICT;

ALTER TABLE seller_agreements DROP CONSTRAINT seller_agreements_sign_method_check;
ALTER TABLE seller_agreements ADD CONSTRAINT seller_agreements_sign_method_check CHECK (sign_method IN (
    'pep_email_code', 'pep_sms_code', 'passkey', 'cabinet_one_click', 'tacit_after_notice',
    'paper_manual', 'goskey_cms', 'cryptopro_cms', 'diadoc_edo'
));

CREATE TABLE seller_signing_requests (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    seller_user_id UUID NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    seller_inn TEXT NOT NULL CHECK (seller_inn ~ '^[0-9]{10}([0-9]{2})?$'),
    seller_legal_type TEXT NOT NULL,
    seller_legal_name TEXT NOT NULL,
    legal_doc_id UUID NOT NULL REFERENCES legal_documents(id) ON DELETE RESTRICT,
    canonical_text TEXT NOT NULL,
    document_sha256 TEXT NOT NULL CHECK (char_length(document_sha256) = 64),
    signature_method TEXT CHECK (signature_method IN (
        'cabinet_one_click', 'pep_email_code', 'paper_manual', 'goskey_cms', 'cryptopro_cms', 'diadoc_edo'
    )),
    detached_signature BYTEA,
    cert_thumbprint TEXT,
    cert_issuer TEXT,
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN (
        'pending', 'pending_manual_review', 'signed', 'rejected'
    )),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    signed_agreement_id UUID UNIQUE REFERENCES seller_agreements(id) ON DELETE RESTRICT,
    UNIQUE (seller_user_id, legal_doc_id),
    CHECK ((status = 'signed') = (signed_agreement_id IS NOT NULL))
);

CREATE TRIGGER seller_signed_requests_immutable
    BEFORE UPDATE OR DELETE ON seller_signing_requests
    FOR EACH ROW WHEN (OLD.status = 'signed')
    EXECUTE FUNCTION forbid_immutable_mutation();

CREATE TABLE paper_scan_verifications (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    request_id UUID NOT NULL UNIQUE REFERENCES seller_signing_requests(id) ON DELETE RESTRICT,
    media_type TEXT NOT NULL CHECK (media_type IN ('application/pdf','image/jpeg','image/png')),
    file_bytes BYTEA NOT NULL CHECK (octet_length(file_bytes) BETWEEN 16 AND 8388608),
    file_sha256 TEXT NOT NULL CHECK (char_length(file_sha256) = 64),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    reviewer_id UUID REFERENCES users(id) ON DELETE RESTRICT,
    reviewer_note TEXT,
    reviewed_at TIMESTAMPTZ
);

CREATE TABLE diadoc_dispatches (
    request_id UUID PRIMARY KEY REFERENCES seller_signing_requests(id) ON DELETE RESTRICT,
    box_id UUID NOT NULL,
    state TEXT NOT NULL DEFAULT 'approval_required' CHECK (state IN (
        'approval_required', 'queued', 'invitation_sent', 'manual_roaming', 'recipient_signature', 'complete', 'failed'
    )),
    platform_signature BYTEA,
    approved_by UUID REFERENCES users(id) ON DELETE RESTRICT,
    invite_task_id TEXT,
    invitation_started BOOLEAN NOT NULL DEFAULT false,
    message_id TEXT,
    entity_id TEXT,
    lease_id UUID,
    next_attempt_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    attempts SMALLINT NOT NULL DEFAULT 0,
    last_error TEXT
);
CREATE INDEX diadoc_dispatch_due ON diadoc_dispatches(next_attempt_at)
    WHERE state IN ('queued', 'invitation_sent', 'recipient_signature');

CREATE TABLE seller_agreement_email_proofs (
    request_id UUID PRIMARY KEY REFERENCES seller_signing_requests(id) ON DELETE RESTRICT,
    digest BYTEA NOT NULL UNIQUE CHECK (octet_length(digest)=32),
    email TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at TIMESTAMPTZ NOT NULL,
    consumed_at TIMESTAMPTZ
);
