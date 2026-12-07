ALTER TABLE media_images
    ADD COLUMN catalog_preview_checked boolean NOT NULL DEFAULT false,
    ADD COLUMN catalog_preview_480 boolean NOT NULL DEFAULT false,
    ADD COLUMN catalog_preview_832 boolean NOT NULL DEFAULT false;
