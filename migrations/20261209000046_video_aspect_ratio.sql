ALTER TABLE module_video_metadata ADD COLUMN aspect_ratio double precision CHECK(aspect_ratio BETWEEN 0.1 AND 10);
UPDATE module_video_metadata SET refresh_at=now() WHERE embed_url IS NOT NULL;
