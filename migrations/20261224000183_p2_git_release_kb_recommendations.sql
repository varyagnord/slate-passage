-- Consolidated Release v33 (P2):
-- GR-14 End-to-End Git Release Pipelines, GR-15 Approval-Gated Support Knowledge Base,
-- GR-16 Consent-Aware Holdout Recommendations.

SET LOCAL lock_timeout = '3s';

-- 1. End-to-End GitHub/GitLab Release Pipeline State (GR-14)
CREATE TABLE IF NOT EXISTS git_release_pipelines (
    id                  UUID PRIMARY KEY DEFAULT uuidv7(),
    module_id           UUID NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    seller_id           UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    provider            TEXT NOT NULL CHECK (provider IN ('github', 'gitlab')),
    tag_name            TEXT NOT NULL CHECK (char_length(tag_name) BETWEEN 1 AND 64),
    commit_sha          TEXT NOT NULL CHECK (char_length(commit_sha) BETWEEN 7 AND 64),
    archive_sha256      TEXT NOT NULL DEFAULT '' CHECK (char_length(archive_sha256) <= 64),
    changelog_ru        TEXT NOT NULL DEFAULT '',
    changelog_en        TEXT NOT NULL DEFAULT '',
    stage               TEXT NOT NULL DEFAULT 'received'
                        CHECK (stage IN ('received', 'archive_verified', 'translated', 'awaiting_approval', 'published', 'failed')),
    error_message       TEXT NOT NULL DEFAULT '',
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (module_id, tag_name)
);

-- 2. Approval-Gated Anonymized Support Knowledge Base Drafts (GR-15)
CREATE TABLE IF NOT EXISTS support_kb_drafts (
    id                      UUID PRIMARY KEY DEFAULT uuidv7(),
    module_id               UUID NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    seller_id               UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    question_summary        TEXT NOT NULL CHECK (char_length(btrim(question_summary)) BETWEEN 8 AND 300),
    answer_markdown         TEXT NOT NULL CHECK (char_length(btrim(answer_markdown)) BETWEEN 12 AND 6000),
    status                  TEXT NOT NULL DEFAULT 'draft'
                            CHECK (status IN ('draft', 'approved', 'rejected', 'published')),
    first_response_seconds  INT CHECK (first_response_seconds IS NULL OR first_response_seconds >= 0),
    approved_by             UUID REFERENCES users(id) ON DELETE SET NULL,
    approved_at             TIMESTAMPTZ,
    created_at              TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_support_kb_drafts_seller_pending
    ON support_kb_drafts (seller_id, created_at DESC)
    WHERE status = 'draft';

-- 3. Personalized Recommendations with Control Holdout Group (GR-16)
CREATE TABLE IF NOT EXISTS recommendation_assignments (
    user_id     UUID PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    cohort      TEXT NOT NULL CHECK (cohort IN ('treatment', 'control')),
    consent_ok  BOOLEAN NOT NULL DEFAULT false,
    assigned_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS recommendation_events (
    id                  UUID PRIMARY KEY DEFAULT uuidv7(),
    user_id             UUID REFERENCES users(id) ON DELETE SET NULL,
    cohort              TEXT NOT NULL CHECK (cohort IN ('treatment', 'control')),
    module_id           UUID NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    event_kind          TEXT NOT NULL CHECK (event_kind IN ('impression', 'click', 'dismiss', 'purchase')),
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_recommendation_events_cohort
    ON recommendation_events (cohort, event_kind, created_at DESC);
