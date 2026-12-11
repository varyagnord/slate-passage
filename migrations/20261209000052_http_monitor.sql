INSERT INTO permissions VALUES ('monitor.read','Просмотр журнала ошибок'),('monitor.configure','Управление оповещениями о сбоях');
INSERT INTO role_permissions VALUES ('superadmin','monitor.read'),('superadmin','monitor.configure');

-- UTC Unix seconds. Only finite operation names and application-defined reasons
-- enter aggregation keys; public page examples live in short-lived details.
CREATE TABLE monitor_minutes (
    minute bigint NOT NULL, site text NOT NULL, operation text NOT NULL, source text NOT NULL,
    status int NOT NULL, cause text NOT NULL, total bigint NOT NULL,
    first_at bigint NOT NULL,last_at bigint NOT NULL,
    PRIMARY KEY(minute,site,operation,source,status,cause)
);
CREATE TABLE monitor_events (
    id uuid PRIMARY KEY, at bigint NOT NULL, site text NOT NULL, operation text NOT NULL,
    source text NOT NULL,status int NOT NULL,cause text NOT NULL, elapsed_ms bigint NOT NULL,
    page text NOT NULL, referring_page text NOT NULL, release text NOT NULL
);
CREATE INDEX monitor_events_at ON monitor_events(at DESC);
CREATE INDEX monitor_support_code ON monitor_events(left(replace(id::text,'-',''),12));
CREATE TABLE monitor_ingested(id uuid PRIMARY KEY, at bigint NOT NULL);
CREATE INDEX monitor_ingested_at ON monitor_ingested(at);
CREATE TABLE monitor_runtime(singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton),heartbeat bigint NOT NULL,lost bigint NOT NULL, incidents jsonb NOT NULL);
