-- Existing WebP rows from pre-release builds can be read for subsequent conversion.
ALTER TABLE profile_photos ADD COLUMN avif32 bytea, ADD COLUMN avif64 bytea, ADD COLUMN avif96 bytea,
 ADD CONSTRAINT photo_variants CHECK (
 (avif32 IS NULL AND avif64 IS NULL AND avif96 IS NULL) OR
 (avif32 IS NOT NULL AND avif64 IS NOT NULL AND avif96 IS NOT NULL AND
 octet_length(avif32) BETWEEN 1 AND 32768 AND octet_length(avif64) BETWEEN 1 AND 65536 AND
 octet_length(avif96) BETWEEN 1 AND 131072 AND substring(content from 5 for 8)=decode('6674797061766966','hex')));
