CREATE TABLE exchange_brief_pages (
 task_id uuid NOT NULL REFERENCES exchange_tasks(id) ON DELETE CASCADE,
 position smallint NOT NULL CHECK (position BETWEEN 1 AND 8),
 image bytea NOT NULL CHECK (octet_length(image) BETWEEN 24 AND 2097152),
 PRIMARY KEY (task_id, position)
);
CREATE INDEX exchange_deals_brief_access ON exchange_deals(task_id, executor_id) WHERE task_id IS NOT NULL;
