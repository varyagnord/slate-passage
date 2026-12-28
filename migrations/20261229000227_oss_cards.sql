CREATE TABLE oss_cards (
 draft_id uuid PRIMARY KEY REFERENCES oss_autopilot_drafts(id) ON DELETE CASCADE,
 module_id uuid UNIQUE REFERENCES modules(id) ON DELETE SET NULL,
 revision bigint NOT NULL DEFAULT 0,
 copy jsonb NOT NULL DEFAULT '{}',
 attempted_at timestamptz,
 editor uuid,
 updated_at timestamptz NOT NULL DEFAULT now()
);
