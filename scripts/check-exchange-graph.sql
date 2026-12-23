-- Only for disposable seeded databases. Run with psql -v ON_ERROR_STOP=1.
BEGIN;
DO $$
DECLARE
    a uuid := (SELECT id FROM modules WHERE slug='tbank-acquiring');
    b uuid := (SELECT id FROM modules WHERE slug='shelf-manager');
    c uuid := (SELECT id FROM modules WHERE slug='strizh');
    d uuid := (SELECT id FROM modules WHERE slug='strizh-lite');
    e uuid := (SELECT id FROM modules WHERE slug='easychat-opencart');
    ids uuid[];
BEGIN
    UPDATE modules SET status='published',is_demo=false WHERE id IN (a,b,c,d);
    UPDATE modules SET title='GraphFixtureQi' WHERE id=a;
    DELETE FROM module_relations WHERE from_module_id IN (a,b,c,d) OR to_module_id IN (a,b,c,d);
    INSERT INTO module_relations(from_module_id,to_module_id,relation_type)
    VALUES (b,a,'recommended_with'),(b,c,'requires'),(c,a,'requires'),
           (a,d,'requires'),(d,a,'conflicts_with'),(a,e,'requires');
    SELECT array_agg(entity_id ORDER BY relevance DESC) INTO ids
    FROM exchange_task_synergy_graph('','','GraphFixtureQi');
    IF ids IS DISTINCT FROM ARRAY[a,b,c] THEN RAISE EXCEPTION 'Unexpected graph %',ids; END IF;
    UPDATE modules SET is_demo=true WHERE id=b;
    SELECT array_agg(entity_id) INTO ids FROM exchange_task_synergy_graph('','','GraphFixtureQi');
    IF ids IS DISTINCT FROM ARRAY[a] THEN RAISE EXCEPTION 'Hidden node leaked %',ids; END IF;
    IF EXISTS (SELECT FROM exchange_task_synergy_graph('','','')) THEN RAISE EXCEPTION 'Empty search'; END IF;
    PERFORM * FROM exchange_top_executors_graph('',6);
END $$;
ROLLBACK;
