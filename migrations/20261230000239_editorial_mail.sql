CREATE TABLE editorial_mailbox (
 singleton boolean primary key default true check(singleton),
 owner_id uuid references users(id), revision bigint not null default 1,
 poll_version bigint not null default 1, attempts int not null default 0, attempt_day date,
 settings jsonb not null default '{}', secret bytea,
 validity bigint not null default 0, last_uid bigint not null default 0,
 checked_at timestamptz, report text not null default 'Проверка ещё не запускалась',
 next_poll timestamptz not null default now(), probe boolean not null default false
);
INSERT INTO editorial_mailbox(owner_id) SELECT owner_id FROM newsroom;
CREATE TABLE editorial_letters (
 id uuid primary key default uuidv7(), owner_id uuid not null references users(id),
 fingerprint text unique not null, created_at timestamptz not null default now(),
 status text not null check(status in ('waiting','queued','running','failed','done','source')),
 links text[] not null default array[]::text[],
 encrypted bytea, note text not null default '', lease uuid, started_at timestamptz,
 draft_id uuid references ai_blog_drafts(id) on delete set null
);
CREATE INDEX editorial_letters_queue ON editorial_letters(id) WHERE status='queued';
CREATE INDEX editorial_letters_owner ON editorial_letters(owner_id,id DESC);
