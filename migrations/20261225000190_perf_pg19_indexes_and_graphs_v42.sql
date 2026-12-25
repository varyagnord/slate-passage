-- Patch v42: Performance, Specialized PG19 Indexes & Cycle-Safe Bundle Graph
-- Covers v39-v41 hot paths: ops health probe, release email SKIP LOCKED outbox,
-- pg_trgm admin search, GIN php_compat array filter, BRIN append-only audit log,
-- reverse bundle membership lookup, and 2-hop recursive bundle recommendation graph.
SET LOCAL lock_timeout = '5s';

-- 1. Partial covering outbox index for ops::dispatch_pending_release_emails
--    Turns 120s SKIP LOCKED worker polls into O(pending) Index-Only Scans.
CREATE INDEX IF NOT EXISTS idx_release_alerts_email_outbox
    ON module_release_buyer_alerts (created_at ASC)
    INCLUDE (release_id, module_id, buyer_id, version)
    WHERE channel_email AND email_sent_at IS NULL;

-- 2. Partial time-range indexes for ops::collect_health_snapshot
CREATE INDEX IF NOT EXISTS idx_nl_deliveries_failed_7d
    ON newsletter_deliveries (created_at DESC)
    WHERE status = 'failed';

CREATE INDEX IF NOT EXISTS idx_npd_agent_fee_stuck
    ON npd_agent_fee_receipts (created_at ASC)
    WHERE state IN ('queued','sending','review','manual');

CREATE INDEX IF NOT EXISTS idx_b2b_invoices_issued_created
    ON b2b_invoices (created_at DESC)
    WHERE status = 'issued';

-- 3. Reverse bundle membership covering index (module -> bundles graph lookup)
CREATE INDEX IF NOT EXISTS idx_bundle_items_module_rev
    ON module_bundle_items (module_id, sort_order ASC)
    INCLUDE (bundle_id);

-- 4. GIN array index for fast PHP compatibility filtering (`php_compat @> ARRAY['8.2']`)
CREATE INDEX IF NOT EXISTS idx_module_releases_php_compat_gin
    ON module_releases USING gin (php_compat)
    WHERE release_status = 'approved';

-- 5. Ultra-compact BRIN index for append-only immutable staff audit log time ranges
CREATE INDEX IF NOT EXISTS idx_staff_audit_created_brin
    ON staff_audit_events USING brin (created_at)
    WITH (pages_per_range = 64);

-- 6. PG19 pg_trgm GIN indexes for instant admin HTMX 4 search (<20ms)
CREATE INDEX IF NOT EXISTS idx_b2b_invoices_search_trgm
    ON b2b_invoices USING gin ((invoice_number || ' ' || company_name || ' ' || inn) gin_trgm_ops);

CREATE INDEX IF NOT EXISTS idx_order_tickets_search_trgm
    ON order_support_tickets USING gin ((ticket_number || ' ' || subject) gin_trgm_ops);

-- 7. Escalated-first admin ticket queue index
CREATE INDEX IF NOT EXISTS idx_order_tickets_admin_queue
    ON order_support_tickets ((status = 'escalated') DESC, sla_due_at ASC, last_message_at DESC);

-- 8. PG19 Cycle-safe 2-hop recursive graph: discover related bundles & savings for a module
CREATE OR REPLACE FUNCTION bundle_graph_for_module(p_module_id UUID, p_limit INT DEFAULT 6)
RETURNS TABLE (
    bundle_id UUID,
    slug TEXT,
    title TEXT,
    discount_percent SMALLINT,
    hop_depth INT,
    raw_total_kopecks BIGINT,
    final_total_kopecks BIGINT
)
LANGUAGE sql
STABLE
AS $$
    WITH RECURSIVE graph(node_module_id, depth, visited) AS (
        SELECT p_module_id, 0, ARRAY[p_module_id]
        UNION ALL
        SELECT bi2.module_id, g.depth + 1, g.visited || bi2.module_id
        FROM graph g
        JOIN module_bundle_items bi1 ON bi1.module_id = g.node_module_id
        JOIN module_bundle_items bi2 ON bi2.bundle_id = bi1.bundle_id
        WHERE g.depth < 2
          AND bi2.module_id <> g.node_module_id
          AND NOT (bi2.module_id = ANY(g.visited))
    ),
    candidate_bundles AS (
        SELECT DISTINCT ON (b.id)
               b.id,
               b.slug,
               b.title,
               b.discount_percent,
               g.depth
        FROM graph g
        JOIN module_bundle_items bi ON bi.module_id = g.node_module_id
        JOIN module_bundles b ON b.id = bi.bundle_id AND b.enabled
        ORDER BY b.id, g.depth ASC
    ),
    priced AS (
        SELECT cb.id,
               cb.slug,
               cb.title,
               cb.discount_percent,
               cb.depth,
               coalesce(sum(m.price_kopecks), 0)::bigint AS raw_sum
        FROM candidate_bundles cb
        JOIN module_bundle_items bi ON bi.bundle_id = cb.id
        JOIN modules m ON m.id = bi.module_id AND m.status = 'published' AND NOT m.is_demo
        GROUP BY cb.id, cb.slug, cb.title, cb.discount_percent, cb.depth
        HAVING count(*) >= 2
    )
    SELECT p.id,
           p.slug,
           p.title,
           p.discount_percent,
           p.depth,
           p.raw_sum,
           (p.raw_sum - ((p.raw_sum * p.discount_percent::bigint) / 100))::bigint
    FROM priced p
    ORDER BY p.depth ASC, p.discount_percent DESC, p.raw_sum ASC
    LIMIT greatest(1, least(coalesce(p_limit, 6), 24));
$$;
