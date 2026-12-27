-- v48: PostgreSQL 19 specialized indexes (Covering, Partial, Functional, BRIN)
-- and cycle-safe 2-hop Demand-Ecosystem recommendation graph for v44-v47 features.
SET LOCAL lock_timeout = '5s';

-- 1. Seller API v47: Index-Only Scan for GET /api/v1/seller/modules/{id}/releases
CREATE INDEX IF NOT EXISTS idx_module_releases_module_created_cover
    ON module_releases (module_id, created_at DESC)
    INCLUDE (version, release_status, release_kind, security_scan_status, ocmod_check_status, file_size_bytes);

-- 2. Seller API v47: Index-Only Scan for batched WHERE release_id = ANY($1) ORDER BY label, filename
CREATE INDEX IF NOT EXISTS idx_release_files_rel_label_cover
    ON module_release_files (release_id, label, filename)
    INCLUDE (file_size_bytes, sha256_hex);

-- 3. Seller API v47: Fast ownership verification on gallery/cover image mutations
CREATE INDEX IF NOT EXISTS idx_media_images_owner_id_cover
    ON media_images (uploaded_by, id)
    INCLUDE (extension, frame_count)
    WHERE uploaded_by IS NOT NULL;

-- 4. Seller API v47: Ultra-compact BRIN index for append-only idempotency ledger TTL sweeps
CREATE INDEX IF NOT EXISTS idx_seller_api_actions_created_brin
    ON seller_api_actions USING brin (created_at)
    WITH (pages_per_range = 64);

-- 5. RED Lab Universal Profile (v44 / GR-10): Partial covering index accelerating current_lab_evidence view
CREATE INDEX IF NOT EXISTS idx_lab_results_clean_loopback_cover
    ON lab_results (candidate_id, variant, tested_at DESC)
    INCLUDE (cms_version, php_version, theme, evidence_tier, lab_profile)
    WHERE scenario = 'clean'
      AND network_isolation = 'loopback_only'
      AND (details->>'passed') = 'true';

-- 6. Watermark & Forensic Desk (v45): Covering + BRIN indexes for hot forensic attribution & admin counters
CREATE INDEX IF NOT EXISTS idx_watermark_issues_module_created_cover
    ON archive_watermark_issues (module_id, created_at DESC)
    INCLUDE (buyer_id, order_id, version);

CREATE INDEX IF NOT EXISTS idx_watermark_issues_created_brin
    ON archive_watermark_issues USING brin (created_at)
    WITH (pages_per_range = 64);

CREATE INDEX IF NOT EXISTS idx_forensic_checks_module_created_cover
    ON archive_forensic_checks (module_id, created_at DESC)
    INCLUDE (matched_issue_id, confidence_pct, uploaded_filename)
    WHERE module_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_forensic_checks_created_desc
    ON archive_forensic_checks (created_at DESC)
    INCLUDE (module_id, matched_issue_id, confidence_pct);

-- 7. Brand AI Holiday Logo Library (v46): Partial FK index for fast media_images ON DELETE SET NULL
CREATE INDEX IF NOT EXISTS idx_brand_saved_logos_media_id
    ON brand_saved_logos (media_id)
    WHERE media_id IS NOT NULL;

-- 8. Developer Demand Loop (v44 / GR-07): Functional lowercase indexes for 30-day CTE aggregation
CREATE INDEX IF NOT EXISTS idx_demand_watches_lower_topic_active
    ON developer_demand_watches (lower(topic_slug), created_at DESC)
    INCLUDE (user_id, notified_at, oc_version_hint)
    WHERE unsubscribed_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_catalog_miss_lower_topic_seen
    ON catalog_miss_topics (lower(topic), last_seen DESC)
    INCLUDE (user_id, topic);

-- Seek a bounded neighborhood per topic, even when one topic covers half the catalog.
CREATE TABLE IF NOT EXISTS module_demand_edges (
    topic text NOT NULL,
    module_id uuid NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    PRIMARY KEY (topic, module_id)
);
CREATE INDEX IF NOT EXISTS idx_demand_edges_module ON module_demand_edges(module_id);
CREATE OR REPLACE FUNCTION sync_module_demand_edges() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP='UPDATE' AND NEW.demand_topics IS NOT DISTINCT FROM OLD.demand_topics
       AND NEW.status=OLD.status AND NEW.is_demo=OLD.is_demo THEN RETURN NEW; END IF;
    DELETE FROM module_demand_edges WHERE module_id=NEW.id;
    IF NEW.status='published' AND NOT NEW.is_demo THEN
        INSERT INTO module_demand_edges SELECT DISTINCT lower(topic),NEW.id
        FROM unnest(NEW.demand_topics) topic WHERE topic IS NOT NULL;
    END IF;
    RETURN NEW;
END $$;
CREATE OR REPLACE TRIGGER module_demand_edge_refresh
AFTER INSERT OR UPDATE OF demand_topics,status,is_demo ON modules
FOR EACH ROW EXECUTE FUNCTION sync_module_demand_edges();
INSERT INTO module_demand_edges
SELECT DISTINCT lower(topic), m.id FROM modules m CROSS JOIN LATERAL unnest(m.demand_topics) topic
WHERE m.status='published' AND NOT m.is_demo AND topic IS NOT NULL ON CONFLICT DO NOTHING;

-- 9. PG19 Cycle-safe 2-hop recursive graph: discover ecosystem-related modules across
--    shared demand topics (GIN array overlap &&) and shared module bundles, weighted by
--    hop depth, overlap count, and active buyer demand watchers.
CREATE OR REPLACE FUNCTION demand_ecosystem_graph_for_module(
    p_module_id UUID,
    p_limit INT DEFAULT 6
)
RETURNS TABLE (
    module_id UUID,
    slug TEXT,
    title TEXT,
    price_kopecks BIGINT,
    hop_depth INT,
    shared_topics_count INT,
    active_watchers BIGINT
)
LANGUAGE sql
STABLE
AS $$
    WITH RECURSIVE graph(node_module_id, depth, visited, overlap_score) AS (
        SELECT p_module_id, 0, ARRAY[p_module_id], 0
        UNION ALL
        SELECT edge.target_id,
               g.depth + 1,
               g.visited || edge.target_id,
               edge.weight
        FROM graph g
        JOIN LATERAL (
            SELECT target_id, max(weight) AS weight FROM (
            SELECT x.module_id AS target_id, count(*)::int AS weight
            FROM module_demand_edges src
            CROSS JOIN LATERAL (
                SELECT e.module_id FROM module_demand_edges e
                WHERE e.topic=src.topic AND e.module_id<>src.module_id
                ORDER BY e.module_id DESC LIMIT 12
            ) x
            WHERE src.module_id=g.node_module_id
            GROUP BY x.module_id
            UNION ALL
            -- Edge type B: co-bundled modules (backed by idx_bundle_items_module_rev)
            SELECT bi2.module_id AS target_id,
                   2 AS weight
            FROM module_bundle_items bi1
            JOIN module_bundles b ON b.id=bi1.bundle_id AND b.enabled
            JOIN module_bundle_items bi2
              ON bi2.bundle_id = bi1.bundle_id
             AND bi2.module_id <> bi1.module_id
            JOIN modules visible ON visible.id=bi2.module_id AND visible.status='published' AND NOT visible.is_demo
            WHERE bi1.module_id = g.node_module_id
            ) adjacent
            WHERE NOT target_id = ANY(g.visited)
            GROUP BY target_id
            ORDER BY weight DESC, target_id LIMIT 12
        ) edge ON true
        WHERE g.depth < 2
          AND NOT (edge.target_id = ANY(g.visited))
    ),
    ranked_nodes AS (
        SELECT g.node_module_id,
               min(g.depth) AS min_depth,
               max(g.overlap_score) AS max_overlap
        FROM graph g
        WHERE g.node_module_id <> p_module_id
        GROUP BY g.node_module_id
    )
    SELECT m.id,
           m.slug,
           m.title,
           m.price_kopecks,
           rn.min_depth,
           rn.max_overlap,
           coalesce((
               SELECT count(DISTINCT w.user_id)::bigint
               FROM developer_demand_watches w
               WHERE w.unsubscribed_at IS NULL AND w.notified_at IS NULL
                 AND lower(w.topic_slug) = ANY(
                     SELECT lower(t) FROM unnest(m.demand_topics) t
                 )
           ), 0)::bigint AS active_watchers
    FROM ranked_nodes rn
    JOIN modules m ON m.id = rn.node_module_id
    WHERE m.status = 'published'
      AND NOT m.is_demo
    ORDER BY rn.min_depth ASC, rn.max_overlap DESC, active_watchers DESC, m.id ASC
    LIMIT greatest(1, least(coalesce(p_limit, 6), 24));
$$;
