CREATE TABLE media_images (
    id UUID PRIMARY KEY,
    uploaded_by UUID REFERENCES users(id),
    width INTEGER NOT NULL,
    height INTEGER NOT NULL,
    frame_count INTEGER NOT NULL,
    size_bytes BIGINT NOT NULL,
    min_quality DOUBLE PRECISION NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
