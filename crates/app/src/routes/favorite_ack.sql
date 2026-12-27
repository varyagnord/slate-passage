-- Only acknowledge the exact watch that was delivered. A concurrent edit wins.
UPDATE customer_favorites f
SET seen = a.snapshot, watch_id = gen_random_uuid()
FROM jsonb_to_recordset($1::jsonb) AS a(
    user_id uuid, module_id uuid, snapshot jsonb, previous jsonb, watches text[], watch_id uuid
)
WHERE f.user_id = a.user_id AND f.module_id = a.module_id
  AND f.watch_id = a.watch_id AND f.seen = a.previous AND f.watches = a.watches;
