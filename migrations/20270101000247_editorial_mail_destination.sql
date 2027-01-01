-- The original MAX and automatic paths used News. Never silently reroute a
-- previously accepted letter, including those waiting for their artwork.
SET LOCAL lock_timeout = '3s';
ALTER TABLE editorial_letters
    ADD COLUMN destination text NOT NULL DEFAULT 'news' CHECK (destination IN ('blog','news')),
    ADD COLUMN released_post uuid REFERENCES blog_posts(id) ON DELETE SET NULL,
    ADD CONSTRAINT editorial_single_destination CHECK (
        (destination = 'news' AND released_post IS NULL)
        OR (destination = 'blog' AND released_news IS NULL
            AND (released_post IS NULL OR copy_revision IS NULL)));
-- Earlier manual blog publication only recorded the draft in press_published.
UPDATE editorial_letters l SET destination='blog',released_post=p.post_id
FROM press_published p JOIN blog_posts b ON b.id=p.post_id
WHERE l.draft_id=p.draft_id AND l.owner_id=b.author_id AND l.released_news IS NULL
  AND l.copy_revision IS NULL AND NOT EXISTS (SELECT FROM site_news n WHERE n.origin_letter=l.id);
CREATE UNIQUE INDEX editorial_post_link ON editorial_letters(released_post) WHERE released_post IS NOT NULL;
CREATE UNIQUE INDEX editorial_letter_draft ON editorial_letters(draft_id) WHERE draft_id IS NOT NULL;
