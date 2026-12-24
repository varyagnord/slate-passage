-- Multi-S3 Storage, Read Routing, Mirroring & Backup Management (v28)

CREATE TABLE IF NOT EXISTS storage_targets (
    id                      UUID PRIMARY KEY DEFAULT uuidv7(),
    slug                    TEXT NOT NULL UNIQUE
                            CHECK (slug ~ '^[a-z0-9][a-z0-9-]{1,47}$'),
    title                   TEXT NOT NULL
                            CHECK (char_length(title) BETWEEN 1 AND 80),
    provider                TEXT NOT NULL
                            CHECK (provider IN (
                                'yandex', 'selectel', 'vk_cloud', 'cloud_ru',
                                'timeweb', 'beget', 'firstvds', 'aws',
                                'cloudflare_r2', 'minio', 'custom'
                            )),
    endpoint_url            TEXT NOT NULL
                            CHECK (endpoint_url ~ '^https?://'),
    region                  TEXT NOT NULL DEFAULT 'ru-central1'
                            CHECK (char_length(region) BETWEEN 1 AND 64),
    bucket                  TEXT NOT NULL
                            CHECK (char_length(bucket) BETWEEN 1 AND 128),
    key_prefix              TEXT NOT NULL DEFAULT ''
                            CHECK (char_length(key_prefix) <= 120),
    path_style              BOOLEAN NOT NULL DEFAULT TRUE,
    access_key_id           TEXT NOT NULL
                            CHECK (char_length(access_key_id) BETWEEN 1 AND 256),
    secret_key_cipher       BYTEA NOT NULL
                            CHECK (octet_length(secret_key_cipher) >= 28),
    public_base_url         TEXT NOT NULL DEFAULT '',
    enabled                 BOOLEAN NOT NULL DEFAULT TRUE,
    role_write              BOOLEAN NOT NULL DEFAULT TRUE,
    role_backup             BOOLEAN NOT NULL DEFAULT FALSE,
    use_for_releases        BOOLEAN NOT NULL DEFAULT TRUE,
    use_for_media           BOOLEAN NOT NULL DEFAULT TRUE,
    priority                INT NOT NULL DEFAULT 100
                            CHECK (priority BETWEEN 1 AND 9999),
    last_test_ok            BOOLEAN NULL,
    last_test_at            TIMESTAMPTZ NULL,
    last_test_latency_ms    INT NULL,
    last_test_error         TEXT NOT NULL DEFAULT '',
    created_at              TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at              TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by              UUID NULL REFERENCES users(id) ON DELETE SET NULL
);

CREATE INDEX IF NOT EXISTS storage_targets_active_idx
    ON storage_targets (enabled, priority ASC, created_at ASC);

CREATE TABLE IF NOT EXISTS storage_policy (
    id                          SMALLINT PRIMARY KEY DEFAULT 1 CHECK (id = 1),
    revision                    BIGINT NOT NULL DEFAULT 1,
    enabled                     BOOLEAN NOT NULL DEFAULT FALSE,
    write_mode                  TEXT NOT NULL DEFAULT 'local_only'
                                CHECK (write_mode IN (
                                    'local_only',
                                    'local_plus_primary_s3',
                                    'local_plus_all_write_s3',
                                    'primary_s3_only'
                                )),
    serve_mode                  TEXT NOT NULL DEFAULT 'local_only'
                                CHECK (serve_mode IN (
                                    'local_only',
                                    'local_first_then_s3',
                                    's3_proxy',
                                    's3_redirect'
                                )),
    primary_target_id           UUID NULL REFERENCES storage_targets(id) ON DELETE SET NULL,
    backup_mode                 TEXT NOT NULL DEFAULT 'off'
                                CHECK (backup_mode IN ('off', 'all_backup_targets')),
    backup_releases             BOOLEAN NOT NULL DEFAULT TRUE,
    backup_media                BOOLEAN NOT NULL DEFAULT TRUE,
    backup_db_manifest          BOOLEAN NOT NULL DEFAULT TRUE,
    backup_retention_days       INT NOT NULL DEFAULT 30
                                CHECK (backup_retention_days BETWEEN 1 AND 3650),
    backup_interval_hours       INT NOT NULL DEFAULT 24
                                CHECK (backup_interval_hours BETWEEN 1 AND 720),
    last_auto_backup_at         TIMESTAMPTZ NULL,
    local_cache_evict_after_sync BOOLEAN NOT NULL DEFAULT FALSE,
    updated_at                  TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by                  UUID NULL REFERENCES users(id) ON DELETE SET NULL
);

INSERT INTO storage_policy (id) VALUES (1) ON CONFLICT (id) DO NOTHING;

CREATE TABLE IF NOT EXISTS storage_object_replicas (
    object_kind     TEXT NOT NULL CHECK (object_kind IN ('release', 'media')),
    object_id       UUID NOT NULL,
    storage_key     TEXT NOT NULL,
    target_id       UUID NOT NULL REFERENCES storage_targets(id) ON DELETE CASCADE,
    role            TEXT NOT NULL CHECK (role IN ('primary', 'mirror', 'backup')),
    object_key      TEXT NOT NULL,
    size_bytes      BIGINT NOT NULL DEFAULT 0,
    sha256_hex      TEXT NOT NULL DEFAULT '',
    state           TEXT NOT NULL DEFAULT 'pending'
                    CHECK (state IN ('pending', 'synced', 'failed', 'deleted')),
    attempts        INT NOT NULL DEFAULT 0,
    next_retry_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_error      TEXT NOT NULL DEFAULT '',
    synced_at       TIMESTAMPTZ NULL,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (object_kind, object_id, storage_key, target_id, role)
);

CREATE INDEX IF NOT EXISTS storage_object_replicas_pending_idx
    ON storage_object_replicas (next_retry_at ASC, created_at ASC)
    WHERE state IN ('pending', 'failed');

CREATE INDEX IF NOT EXISTS storage_object_replicas_target_idx
    ON storage_object_replicas (target_id, role, state);

CREATE INDEX IF NOT EXISTS storage_object_replicas_lookup_idx
    ON storage_object_replicas (object_kind, storage_key, state);

CREATE TABLE IF NOT EXISTS storage_backup_runs (
    id                  UUID PRIMARY KEY DEFAULT uuidv7(),
    trigger_kind        TEXT NOT NULL CHECK (trigger_kind IN ('manual', 'scheduled')),
    started_by          UUID NULL REFERENCES users(id) ON DELETE SET NULL,
    status              TEXT NOT NULL DEFAULT 'running'
                        CHECK (status IN ('running', 'completed', 'partial', 'failed')),
    targets_count       INT NOT NULL DEFAULT 0,
    total_objects       INT NOT NULL DEFAULT 0,
    uploaded_objects    INT NOT NULL DEFAULT 0,
    skipped_objects     INT NOT NULL DEFAULT 0,
    failed_objects      INT NOT NULL DEFAULT 0,
    bytes_transferred   BIGINT NOT NULL DEFAULT 0,
    manifest_key        TEXT NOT NULL DEFAULT '',
    summary             TEXT NOT NULL DEFAULT '',
    started_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    finished_at         TIMESTAMPTZ NULL
);

CREATE INDEX IF NOT EXISTS storage_backup_runs_recent_idx
    ON storage_backup_runs (started_at DESC);

CREATE TABLE IF NOT EXISTS storage_audit_log (
    id          UUID PRIMARY KEY DEFAULT uuidv7(),
    actor_id    UUID NULL REFERENCES users(id) ON DELETE SET NULL,
    action      TEXT NOT NULL,
    target_id   UUID NULL REFERENCES storage_targets(id) ON DELETE SET NULL,
    details     JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS storage_audit_log_recent_idx
    ON storage_audit_log (created_at DESC);
