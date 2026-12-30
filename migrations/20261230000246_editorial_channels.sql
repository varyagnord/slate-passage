-- No historical backfill. Only a new release can create a delivery or change RSS mode.
SET LOCAL lock_timeout='3s';
ALTER TABLE site_news ADD COLUMN dzen_publish boolean NOT NULL DEFAULT false,
 ADD COLUMN origin_letter uuid REFERENCES editorial_letters(id) ON DELETE SET NULL;
CREATE UNIQUE INDEX site_news_one_letter ON site_news(origin_letter) WHERE origin_letter IS NOT NULL;

-- Follow existing, live blog destinations only. Never reactivate an opt-out or test channel.
INSERT INTO autopublish_route_graph(source_kind,channel_id,priority,delay_minutes)
 SELECT 'news',c.id,r.priority,r.delay_minutes
 FROM autopublish_channels c JOIN autopublish_route_graph r ON r.channel_id=c.id
 WHERE c.enabled AND NOT c.is_test_channel AND c.provider IN ('telegram','max','vk')
 AND r.enabled AND r.auto_publish AND r.source_kind='blog' AND r.category_slug=''
 AND NOT EXISTS (SELECT FROM autopublish_route_graph n WHERE n.channel_id=c.id AND n.source_kind='news')
 ON CONFLICT DO NOTHING;

CREATE TABLE editorial_dispatch (
 id uuid PRIMARY KEY DEFAULT uuidv7(),
 kind text NOT NULL CHECK(kind IN ('blog','news')),
 source_id uuid NOT NULL,
 owner_id uuid REFERENCES users(id) ON DELETE SET NULL,
 channels text[] NOT NULL,
 dzen text NOT NULL CHECK(dzen IN ('off','draft','publish')),
 adapt text NOT NULL CHECK(adapt IN ('pending','working','ready','fallback','off')),
 deadline timestamptz NOT NULL,
 report_due timestamptz,
 report_attempts smallint NOT NULL DEFAULT 0,
 generation bigint NOT NULL DEFAULT 1,
 nonce uuid NOT NULL UNIQUE DEFAULT gen_random_uuid(),
 mid text, target bigint, photo bytea,
 created_at timestamptz NOT NULL DEFAULT now(),
 UNIQUE(kind,source_id)
);
CREATE INDEX dispatch_adapt ON editorial_dispatch(created_at) WHERE adapt IN ('pending','working');
CREATE INDEX dispatch_report ON editorial_dispatch(report_due) WHERE report_due IS NOT NULL;
CREATE INDEX dispatch_owner ON editorial_dispatch(owner_id) WHERE owner_id IS NOT NULL;
-- Lookup by source uses the existing idx_autopublish_outbox_source_cover.
-- Coalesce channel changes, manual reconciliation and retries into a single private report.
CREATE FUNCTION editorial_delivery_changed() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, public AS $$
BEGIN
 IF NEW.source_kind IN ('news','blog') AND NEW.status<>'sending' THEN
   UPDATE public.editorial_dispatch SET report_due=now()+interval '3 seconds',
    report_attempts=0,generation=generation+1,nonce=gen_random_uuid()
    WHERE kind=NEW.source_kind AND source_id=NEW.source_id AND owner_id IS NOT NULL;
 END IF;
 RETURN NULL;
END $$;
CREATE TRIGGER editorial_delivery_changed AFTER UPDATE OF status ON autopublish_outbox
 FOR EACH ROW WHEN (OLD.status IS DISTINCT FROM NEW.status) EXECUTE FUNCTION editorial_delivery_changed();
