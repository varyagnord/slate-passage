CREATE TABLE archive_matching_config(singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton),enabled boolean NOT NULL DEFAULT true,generation bigint NOT NULL DEFAULT 1);
INSERT INTO archive_matching_config DEFAULT VALUES;
CREATE TABLE archive_fact_revisions(module_id uuid PRIMARY KEY REFERENCES modules ON DELETE CASCADE,revision uuid NOT NULL DEFAULT uuidv7());
INSERT INTO archive_fact_revisions(module_id) SELECT id FROM modules;
CREATE TABLE archive_comparisons(
 source_id uuid REFERENCES modules ON DELETE CASCADE,target_id uuid REFERENCES modules ON DELETE CASCADE,
 src_revision uuid NOT NULL,dst_revision uuid NOT NULL,position int NOT NULL,
 verified boolean NOT NULL,old_quote text NOT NULL,new_quote text NOT NULL,
 PRIMARY KEY(source_id,target_id),CHECK(source_id<>target_id)
);
CREATE UNIQUE INDEX archive_refresh_queued ON background_jobs(job_type) WHERE job_type='archive_comparisons' AND status='queued';
CREATE FUNCTION queue_archive_refresh() RETURNS void LANGUAGE sql AS $$
 INSERT INTO background_jobs(job_type,payload) SELECT 'archive_comparisons','{}'::jsonb
 WHERE (SELECT enabled FROM archive_matching_config) AND EXISTS(SELECT 1 FROM modules WHERE status='archived' AND public_archive AND NOT is_demo)
 ON CONFLICT DO NOTHING
$$;
CREATE FUNCTION archive_facts_changed() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE affected uuid;
BEGIN
 IF TG_TABLE_NAME='modules' THEN affected:=NEW.id;
 ELSIF TG_OP='DELETE' THEN affected:=OLD.module_id; ELSE affected:=NEW.module_id; END IF;
 IF EXISTS(SELECT 1 FROM modules WHERE id=affected) THEN
 INSERT INTO archive_fact_revisions(module_id) VALUES(affected) ON CONFLICT(module_id) DO UPDATE SET revision=excluded.revision;
 END IF;
 UPDATE archive_matching_config SET generation=generation+1;
 PERFORM queue_archive_refresh();
 RETURN NULL;
END $$;
CREATE TRIGGER refresh_archive_module AFTER INSERT OR UPDATE OF title,short_summary,description_html,status,is_demo,public_archive,compatible_builds,compatible_php,category_id,slug ON modules FOR EACH ROW EXECUTE FUNCTION archive_facts_changed();
CREATE TRIGGER refresh_archive_profile AFTER INSERT OR UPDATE OR DELETE ON module_match_profiles FOR EACH ROW EXECUTE FUNCTION archive_facts_changed();
CREATE TRIGGER refresh_archive_docs AFTER INSERT OR UPDATE OF title,content_html,is_published,slug OR DELETE ON module_docs_pages FOR EACH ROW EXECUTE FUNCTION archive_facts_changed();
SELECT queue_archive_refresh();
