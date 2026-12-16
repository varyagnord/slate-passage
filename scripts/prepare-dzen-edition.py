"""Generate SQL for the approved edition. No database or network access."""
from pathlib import Path
from html import escape
import json

root = Path(__file__).resolve().parents[1]
posts = []
for topic, art in [('delivery-missing','parcel'), ('search-by-code','find'), ('product-photo-crop','gallery'),
                   ('payment-status','pay'), ('old-links','link'), ('supplier-prices','prices')]:
    slug='opencart-'+topic
    text=(root / 'content/editorial/2026-12' / (slug+'.md')).read_text().strip()
    title, summary, body=text.split('\n\n',2)
    if not (title.startswith('# ') and len(title)<=162 and len(summary)<=350 and 1000<len(body)<20000):
        raise ValueError(slug)
    blocks=[]
    for part in body.split('\n\n'):
        heading=part.startswith('## ')
        tag='h2' if heading else 'p'
        blocks.append(f'<{tag}>'+escape(part[3:] if heading else part)+f'</{tag}>')
    cover='/static/editorial/'+art+'.avif'
    if not (root/'crates/templates'/cover[1:]).is_file():
        raise ValueError(cover)
    posts.append(dict(slug=slug,title=title[2:],summary=summary,body=body,html='\n'.join(blocks),cover=cover))

print("""BEGIN;
SET LOCAL lock_timeout='3s';
CREATE TEMP TABLE edition ON COMMIT DROP AS SELECT * FROM jsonb_to_recordset('"""
      +json.dumps(posts,ensure_ascii=False).replace("'","''")+
      """'::jsonb) AS t(slug text,title text,summary text,body text,html text,cover text);
DO $$
DECLARE n integer;
BEGIN
  IF EXISTS(SELECT FROM site_news WHERE publish_dzen_rss AND published_at<=now())
    OR EXISTS(SELECT FROM blog_posts WHERE dzen_draft)
    OR EXISTS(SELECT FROM blog_posts JOIN edition USING(slug)) THEN
     RAISE EXCEPTION 'Existing feed or slug, review changes';
  END IF;
  UPDATE blog_posts SET dzen_draft=true WHERE is_published AND published_at<=now() AND source_lang='ru'
    AND slug IN ('opencart-order-notifications','opencart-4-php83-checklist','opencart-cache-checklist','check-opencart-module-before-install')
    AND cover_url LIKE '/static/editorial/%.avif';
  GET DIAGNOSTICS n=ROW_COUNT;
  IF n<>4 THEN RAISE EXCEPTION 'Need four reviewed posts'; END IF;
  WITH added AS (
   INSERT INTO blog_posts(author_id,slug,source_lang,cover_url,dzen_draft,published_at)
   SELECT '019af100-0000-7000-8000-000000000001',slug,'ru',cover,true,clock_timestamp() FROM edition
   RETURNING id,slug)
  INSERT INTO blog_post_translations(post_id,lang,title,excerpt,content_source,content_html)
   SELECT id,'ru',title,summary,body,html FROM added JOIN edition USING(slug);
  GET DIAGNOSTICS n=ROW_COUNT;
  IF n<>6 THEN RAISE EXCEPTION 'Expected six posts'; END IF;
END $$;
INSERT INTO background_jobs(job_type,payload) VALUES('editorial_index','{}') ON CONFLICT DO NOTHING;
COMMIT;""")
