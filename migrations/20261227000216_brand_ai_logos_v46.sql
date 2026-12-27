-- v46: Saved AI holiday logos library for /admin/brand
CREATE TABLE IF NOT EXISTS brand_saved_logos (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    title TEXT NOT NULL,
    prompt TEXT NOT NULL,
    media_url TEXT NOT NULL,
    media_id UUID REFERENCES media_images(id) ON DELETE SET NULL,
    created_by UUID,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT brand_saved_logos_title_len CHECK (char_length(trim(title)) BETWEEN 1 AND 80),
    CONSTRAINT brand_saved_logos_prompt_len CHECK (char_length(trim(prompt)) BETWEEN 1 AND 500),
    CONSTRAINT brand_saved_logos_media_url_chk CHECK (media_url LIKE '/media/images/%')
);

CREATE INDEX IF NOT EXISTS idx_brand_saved_logos_created_at
    ON brand_saved_logos (created_at DESC, id DESC);
