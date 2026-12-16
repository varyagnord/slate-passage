-- Private excerpts never enter the publishable article or translation job.
CREATE TABLE blog_evidence (
 id uuid PRIMARY KEY DEFAULT uuidv7(),
 owner_id uuid NOT NULL REFERENCES users(id),
 draft_id uuid REFERENCES ai_blog_drafts(id) ON DELETE CASCADE,
 post_id uuid REFERENCES blog_posts(id) ON DELETE CASCADE,
 passage text NOT NULL CHECK (length(trim(passage))>0),
 title text NOT NULL,
 url text NOT NULL CHECK (url LIKE 'https://%'),
 published text NOT NULL,
 quote text NOT NULL,
 created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX blog_evidence_draft ON blog_evidence(draft_id,id) WHERE draft_id IS NOT NULL;
CREATE INDEX blog_evidence_post ON blog_evidence(post_id,id) WHERE post_id IS NOT NULL;
CREATE INDEX blog_evidence_pending ON blog_evidence(created_at) WHERE draft_id IS NULL AND post_id IS NULL;

-- Only previously generated, unpublished newsroom articles with the exact legacy footer.
WITH legacy AS (
 SELECT d.id,d.author_id,split_part(d.content->>'content',E'\n\n## Источники\n',1) body,
        d.content->>'content' fulltext,r.sources
 FROM ai_blog_drafts d JOIN newsroom_runs r ON r.draft_id=d.id
 WHERE d.status='ready' AND strpos(d.content->>'content',E'\n\n## Источники\n')>0
), proofs AS (
 INSERT INTO blog_evidence(owner_id,draft_id,passage,title,url,published,quote)
 SELECT author_id,id,regexp_replace(p,E' ?\\[[1-3]\\]','','g'),src->>'title',src->>'url',src->>'date',src->>'quote'
 FROM legacy CROSS JOIN LATERAL regexp_split_to_table(body,E'\n\n+') p
 CROSS JOIN LATERAL jsonb_array_elements(sources) src
 WHERE src->>'selected'='true' AND src->>'quote' IS NOT NULL
 AND EXISTS (SELECT FROM generate_series(1,3) n
    WHERE strpos(p,'['||n||']')>0 AND EXISTS (
       SELECT FROM regexp_split_to_table(split_part(fulltext,E'\n\n## Источники\n',2),E'\n') ln
       WHERE ln LIKE n||'. %' AND strpos(ln, '('||(src->>'url')||')')>0))
 RETURNING draft_id
)
UPDATE ai_blog_drafts d SET content=jsonb_set(d.content,'{content}',to_jsonb(regexp_replace(l.body,E' ?\\[[1-3]\\]','','g')))
 FROM legacy l WHERE d.id=l.id AND EXISTS(SELECT FROM proofs WHERE draft_id=d.id);
