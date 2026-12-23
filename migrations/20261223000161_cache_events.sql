-- PostgreSQL coalesces identical notifications within a transaction.
CREATE FUNCTION miro_cache_changed() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    PERFORM pg_notify('miro_cache_epochs', TG_ARGV[0]);
    RETURN NULL;
END $$;
DO $$
DECLARE rec record;
BEGIN
  FOR rec IN SELECT * FROM (VALUES
      ('modules','catalog'), ('module_relations','catalog'),
      ('module_match_profiles','catalog'), ('module_timed_discounts','catalog'),
      ('forum_topics','forum'), ('forum_posts','forum'),
      ('exchange_fixed_services','exchange'), ('exchange_deals','exchange'),
      ('seller_profiles','exchange')
  ) AS t(tbl,scope) LOOP
    EXECUTE format('CREATE TRIGGER miro_cache_change AFTER INSERT OR UPDATE OR DELETE ON %I FOR EACH ROW EXECUTE FUNCTION miro_cache_changed(%L)',rec.tbl,rec.scope);
  END LOOP;
END $$;
