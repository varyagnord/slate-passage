CREATE TABLE sber_client_certificate (
    singleton BOOLEAN PRIMARY KEY DEFAULT true CHECK (singleton),
    client_id TEXT NOT NULL CHECK (char_length(client_id) BETWEEN 1 AND 128),
    sealed_identity BYTEA NOT NULL CHECK (octet_length(sealed_identity) BETWEEN 40 AND 262176),
    certificate_sha256 TEXT NOT NULL CHECK (certificate_sha256 ~ '^[0-9a-f]{64}$'),
    expires_at TIMESTAMPTZ NOT NULL,
    uploaded_by UUID NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
