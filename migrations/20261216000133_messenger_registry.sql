ALTER TABLE author_notify_channels ADD COLUMN verified_at timestamptz;
CREATE UNIQUE INDEX author_max_person ON author_notification_prefs(max_chat_id) WHERE max_chat_id IS NOT NULL;
CREATE UNIQUE INDEX author_tg_person ON author_notification_prefs(telegram_chat_id) WHERE telegram_chat_id IS NOT NULL;
CREATE TABLE cp_mail_processed(epoch bigint NOT NULL,uid bigint NOT NULL,expire_at timestamptz NOT NULL DEFAULT now()+interval '7 days',PRIMARY KEY(epoch,uid));
CREATE INDEX cp_mail_expiration ON cp_mail_processed(expire_at);

CREATE TABLE cp_owned_projects(
 site text PRIMARY KEY CHECK(site=lower(btrim(site)) AND length(site) BETWEEN 2 AND 120 AND site<>'miropencart.ru'),
 actor uuid NOT NULL REFERENCES users(id),created_at timestamptz NOT NULL DEFAULT now(),
 since date NOT NULL DEFAULT (now() AT TIME ZONE 'Europe/Moscow')::date
);
CREATE FUNCTION cp_owned_on(project text,day date) RETURNS boolean LANGUAGE sql STABLE STRICT AS $$
 SELECT cp_own_site(project) OR EXISTS(SELECT FROM cp_owned_projects p WHERE p.site=lower(project) AND p.since<=day)
$$;
CREATE OR REPLACE VIEW cp_summary AS
 SELECT b.batch,b.settled,b.posting,count(*) AS lines,sum(l.gross)::bigint gross,sum(l.acquiring)::bigint acquiring,
 sum(l.net)::bigint net,CASE WHEN bool_and(l.income IS NOT NULL) THEN sum(l.income)::bigint END income,
 CASE WHEN bool_and(l.principal IS NOT NULL) THEN sum(l.principal)::bigint END principal,
 bool_or(r.batch IS NOT NULL) reviewed
 FROM cp_batches b JOIN (
    SELECT batch,gross,acquiring,net,income,principal FROM cp_lines
    UNION ALL SELECT batch,gross,fee,net,CASE WHEN cp_owned_on(x.site,y.settled) OR gross=0 THEN gross END,
      CASE WHEN cp_owned_on(x.site,y.settled) OR gross=0 THEN 0::bigint END FROM cp_other_sites x JOIN cp_batches y USING(batch)
 ) l USING(batch) LEFT JOIN cp_tax_reviews r USING(batch) GROUP BY b.batch;

CREATE OR REPLACE VIEW cp_advice_lines AS
 SELECT c.operation,c.payday,c.gateway,'miropencart.ru'::text site,c.sale,c.gross,c.fee,c.net,e.income
 FROM cp_credit_evidence c JOIN cp_expected e ON e.operation=c.operation AND e.sale=c.sale AND c.gross=e.gross
 WHERE c.net IS NOT NULL AND c.checked_at>now()-interval '12 hours'
 AND NOT EXISTS(SELECT FROM cp_lines l WHERE l.operation=c.operation)
 UNION ALL
 SELECT x.operation,x.payday,x.gateway,x.site,NULL::uuid,x.gross,x.fee,x.net,
 CASE WHEN cp_owned_on(x.site,x.payday) OR gross=0 THEN gross END
 FROM cp_site_evidence x WHERE NOT EXISTS(SELECT FROM cp_other_sites r WHERE r.operation=x.operation)
 AND NOT EXISTS(SELECT FROM cp_expected e WHERE e.operation=x.operation);
