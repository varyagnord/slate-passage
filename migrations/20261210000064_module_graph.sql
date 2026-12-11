ALTER TABLE module_relations ADD CONSTRAINT module_relation_distinct CHECK(from_module_id<>to_module_id);
CREATE INDEX module_relation_target ON module_relations(to_module_id,relation_type);
CREATE TABLE module_relation_proposals(
    source uuid REFERENCES modules ON DELETE CASCADE,
    target uuid REFERENCES modules ON DELETE CASCADE,
    kind text CHECK(kind IN ('requires','conflicts_with','recommended_with')),
    note text NOT NULL CHECK(length(note)<=350), CHECK(source<>target), PRIMARY KEY(source,target,kind)
);
CREATE FUNCTION catalog_relations(source uuid, locale text) RETURNS TABLE(slug text,title text,kind text,note text)
LANGUAGE sql STABLE AS $$
WITH RECURSIVE deps(id,depth) AS (
    SELECT source,0
    UNION
    SELECT r.to_module_id,d.depth+1 FROM deps d JOIN module_relations r ON r.from_module_id=d.id AND r.relation_type='requires'
    JOIN modules dest ON dest.id=r.to_module_id AND dest.status='published' AND NOT dest.is_demo WHERE depth<3
), links AS (
    SELECT to_module_id AS id,relation_type,note FROM module_relations WHERE from_module_id=source
    UNION SELECT from_module_id,relation_type,note FROM module_relations WHERE to_module_id=source AND relation_type IN ('conflicts_with','recommended_with')
    UNION ALL SELECT id,'indirect','' FROM deps WHERE depth>1
      AND NOT EXISTS(SELECT FROM module_relations r WHERE r.from_module_id=source AND r.to_module_id=deps.id AND r.relation_type='requires')
)
SELECT DISTINCT m.slug,coalesce(t.title,m.title),l.relation_type,l.note FROM links l JOIN modules m ON m.id=l.id
LEFT JOIN module_translations t ON t.module_id=m.id AND t.lang=locale
WHERE m.id<>source AND m.status='published' AND NOT m.is_demo ORDER BY 3,2,1 LIMIT 30
$$;
