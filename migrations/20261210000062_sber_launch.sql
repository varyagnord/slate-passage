-- A staged terminal can complete a normal customer sign-in before public launch.
ALTER TABLE customer_oauth_config ADD COLUMN pilot_only boolean NOT NULL DEFAULT false
    CHECK (NOT pilot_only OR provider='sber');
CREATE TABLE sber_login_pilot (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    client_id text NOT NULL,
    ticket_hash bytea NOT NULL CHECK(octet_length(ticket_hash)=32),
    expires_at timestamptz NOT NULL
);
