-- Only for the disposable test cluster, after release gate v62.
\set ON_ERROR_STOP on
BEGIN;
DO $$
DECLARE
    candidate uuid;
    claim uuid := uuidv7();
    saved bigint;
BEGIN
    UPDATE oss_autopilot_settings SET auto_docs=true,copy_prompt='Стиль инструкции' WHERE id=1;
    ASSERT FOUND;
    BEGIN
        UPDATE oss_autopilot_settings SET copy_prompt=repeat('я',2001) WHERE id=1;
        RAISE EXCEPTION 'Missing prompt limit';
    EXCEPTION WHEN check_violation THEN NULL;
    END;
    INSERT INTO oss_autopilot_drafts(upstream_repo_url,upstream_author,upstream_commit_sha,spdx_license,title,summary,description_ru,quality_score,demand_topic,demand_source_tier)
    VALUES ('https://github.com/demo/oss-studio-test','demo',repeat('1',40),'MIT','demo/oss-studio-test','Описание модуля для тестов.','',40,'checkout','webmaster_gsc')
    RETURNING id INTO candidate;
    INSERT INTO oss_cards(draft_id,cover_url,cover_prompt,art_job,art_started,art_prompt)
    VALUES(candidate,'/old.avif','Прежняя обложка',claim,now(),'Новая обложка');
    UPDATE oss_cards SET revision=revision+1,copy='{"body":"**правка**"}'
    WHERE draft_id=candidate AND module_id IS NULL AND revision=0 RETURNING revision INTO saved;
    ASSERT saved=1;
    UPDATE oss_cards SET copy='{}' WHERE draft_id=candidate AND revision=0;
    ASSERT NOT FOUND;
    UPDATE oss_cards SET cover_url='/wrong.avif' WHERE draft_id=candidate AND art_job=uuidv7();
    ASSERT NOT FOUND;
    UPDATE oss_cards SET art_job=NULL,art_failed=true WHERE draft_id=candidate AND art_job=claim;
    ASSERT (SELECT cover_url='/old.avif' AND cover_prompt='Прежняя обложка' AND copy->>'body'='**правка**'
            FROM oss_cards WHERE draft_id=candidate);
END $$;
ROLLBACK;
