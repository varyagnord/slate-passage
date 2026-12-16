-- Keep encrypted provider profiles separate from public settings and the vector index trigger.
CREATE TABLE ai_text_routes (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0),
    config jsonb NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(config) = 'object')
);
INSERT INTO ai_text_routes DEFAULT VALUES;
