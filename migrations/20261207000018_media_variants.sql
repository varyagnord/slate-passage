ALTER TABLE media_images
    ADD COLUMN extension TEXT NOT NULL DEFAULT 'avif'
        CHECK (extension IN ('avif', 'jpg', 'png', 'gif', 'webp')),
    ADD COLUMN source_sha256 BYTEA CHECK (octet_length(source_sha256) = 32),
    ADD COLUMN source_photo BOOLEAN NOT NULL DEFAULT false,
    ADD COLUMN original_kept BOOLEAN NOT NULL DEFAULT false;

CREATE UNIQUE INDEX media_images_source ON media_images
    (uploaded_by, source_sha256, source_photo) NULLS NOT DISTINCT
    WHERE source_sha256 IS NOT NULL;
