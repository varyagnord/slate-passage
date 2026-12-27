-- Only remove redundant secondary indexes. A drifted installation keeps both.
SET LOCAL lock_timeout = '2s';
DO $$
DECLARE
    pair record;
BEGIN
    FOR pair IN SELECT * FROM (VALUES
        ('idx_release_candidates_seller_recent','release_candidates_owner'),
        ('idx_author_applications_pending_partial','author_applications_pending'),
        ('idx_commission_active_lookup','commission_no_time_overlap'),
        ('idx_module_docs_pages_first_chapter_cover','idx_module_docs_pages_published_sort'),
        ('idx_module_volume_discounts_mod_qty','module_volume_discounts_module_id_min_qty_key'),
        ('promotion_events_pending_due','promotion_events_due'),
        ('idx_seller_tax_schedules_lookup','seller_tax_no_overlap'),
        ('idx_web_push_outbox_sending','push_expired_leases')
    ) v(extra,kept) LOOP
        IF EXISTS (
            SELECT FROM pg_index x JOIN pg_index k ON k.indrelid=x.indrelid
            JOIN pg_class a ON a.oid=x.indexrelid JOIN pg_class b ON b.oid=k.indexrelid
            WHERE x.indexrelid=to_regclass('public.'||pair.extra)
              AND k.indexrelid=to_regclass('public.'||pair.kept)
              AND k.indisready AND k.indisvalid AND k.indislive
              AND NOT (x.indisprimary OR x.indisunique OR x.indisexclusion OR x.indisreplident OR x.indisclustered)
              AND a.relam=b.relam AND x.indnkeyatts=k.indnkeyatts AND x.indkey=k.indkey
              AND x.indclass=k.indclass AND x.indcollation=k.indcollation AND x.indoption=k.indoption
              AND x.indpred::text IS NOT DISTINCT FROM k.indpred::text
              AND x.indexprs IS NULL AND k.indexprs IS NULL
        ) THEN
            EXECUTE format('DROP INDEX public.%I', pair.extra);
        END IF;
    END LOOP;
END $$;
