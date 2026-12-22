-- A claim records human review of control, not a licence to republish.
CREATE TABLE import_sources (
 id uuid PRIMARY KEY DEFAULT uuidv7(),
 seller uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
 address text NOT NULL CHECK(length(address) BETWEEN 8 AND 350),
 phase text NOT NULL DEFAULT 'pending' CHECK(phase IN ('pending','verified','revoked')),
 created timestamptz NOT NULL DEFAULT now(),
 reviewed timestamptz, reviewer uuid REFERENCES users(id), reason text,
 UNIQUE(seller,address), UNIQUE(id,seller)
);
CREATE UNIQUE INDEX import_exclusive ON import_sources(address) WHERE phase='verified';
CREATE TABLE import_rows (
 id uuid PRIMARY KEY DEFAULT uuidv7(), batch uuid NOT NULL,
 seller uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
 source_id uuid, external_id text NOT NULL, title text NOT NULL,
 payload jsonb, module_id uuid REFERENCES modules(id) ON DELETE SET NULL,
 phase text NOT NULL DEFAULT 'queued' CHECK(phase IN ('queued','saved','review','cancelled')),
 notice text NOT NULL DEFAULT '', accepted_at timestamptz NOT NULL DEFAULT now(),
 FOREIGN KEY(source_id,seller) REFERENCES import_sources(id,seller) ON DELETE CASCADE
);
CREATE INDEX import_pending ON import_rows(id) WHERE phase='queued';
CREATE INDEX import_history ON import_rows(seller,id DESC);
CREATE UNIQUE INDEX import_identity ON import_rows(seller,source_id,external_id) NULLS NOT DISTINCT WHERE phase='saved' AND module_id IS NOT NULL;
ALTER TABLE import_sources ADD COLUMN last_preview timestamptz;
CREATE INDEX import_metrics ON import_rows(accepted_at) INCLUDE(phase);
ALTER TABLE import_sources ADD COLUMN challenge uuid,
 ADD COLUMN expires timestamptz, ADD COLUMN proved_at timestamptz;
CREATE INDEX import_quota ON import_rows(seller,accepted_at DESC);
-- Compact three-way comparison without retaining a second copy of the imported HTML.
ALTER TABLE import_rows ADD COLUMN baseline jsonb;
CREATE INDEX import_saved_by_module ON import_rows(seller,module_id) WHERE phase='saved';
