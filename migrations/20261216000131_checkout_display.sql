-- No setting means hosted checkout in this tab. The chosen presentation is frozen per order.
CREATE TABLE cp_checkout_display (
 revision bigint PRIMARY KEY CHECK (revision>0),
 embedded boolean NOT NULL,
 actor uuid NOT NULL REFERENCES users(id),
 changed_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
ALTER TABLE cloudpayments_orders ADD COLUMN embedded boolean NOT NULL DEFAULT false;
ALTER TABLE cloudpayments_orders ADD CONSTRAINT cp_embedded_fiscal CHECK (NOT embedded OR fiscal_source='mspos');

-- Evidence from the merchant API, not a balance or permission to pay.
CREATE TABLE cp_credit_evidence(
 operation text PRIMARY KEY, sale uuid NOT NULL REFERENCES orders,
 gross bigint NOT NULL, fee bigint, net bigint, payday date, gateway text,
 checked_at timestamptz, retry_at timestamptz NOT NULL DEFAULT now(),
 CHECK (net IS NULL OR net=gross-fee)
);
CREATE INDEX cp_credit_due ON cp_credit_evidence(retry_at,operation);
CREATE INDEX cp_credit_groups ON cp_credit_evidence(payday,gateway) WHERE net IS NOT NULL;
CREATE TABLE cp_other_sites(
 operation text PRIMARY KEY CHECK(operation ~ '^[1-9][0-9]{0,29}$'),
 batch text NOT NULL REFERENCES cp_batches, site text NOT NULL,
 gross bigint NOT NULL, fee bigint NOT NULL, net bigint NOT NULL CHECK(net=gross-fee)
);
CREATE INDEX cp_other_sites_batch ON cp_other_sites(batch);

-- No buyer details, card data or mail addresses. This inbox never posts money.
CREATE TABLE cp_site_evidence(
 operation text PRIMARY KEY CHECK(operation ~ '^[1-9][0-9]{0,19}$'),
 payday date NOT NULL, gateway text NOT NULL, site text NOT NULL,
 gross bigint NOT NULL, fee bigint NOT NULL, net bigint NOT NULL CHECK(net=gross-fee),
 created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX cp_site_calendar ON cp_site_evidence(payday,gateway);
CREATE FUNCTION cp_own_site(site text) RETURNS boolean LANGUAGE sql IMMUTABLE STRICT AS $$
 SELECT lower(site) IN ('opencarter','easytokens.ru','usb мост','проект easychat24.ru')
$$;
CREATE OR REPLACE VIEW cp_summary AS
 SELECT b.batch,b.settled,b.posting,count(*) AS lines,sum(l.gross)::bigint gross,sum(l.acquiring)::bigint acquiring,
 sum(l.net)::bigint net,CASE WHEN bool_and(l.income IS NOT NULL) THEN sum(l.income)::bigint END income,
 CASE WHEN bool_and(l.principal IS NOT NULL) THEN sum(l.principal)::bigint END principal,
 bool_or(r.batch IS NOT NULL) reviewed
 FROM cp_batches b JOIN (
    SELECT batch,gross,acquiring,net,income,principal FROM cp_lines
    UNION ALL SELECT batch,gross,fee,net,CASE WHEN cp_own_site(site) OR gross=0 THEN gross END,
      CASE WHEN cp_own_site(site) OR gross=0 THEN 0::bigint END FROM cp_other_sites
 ) l USING(batch) LEFT JOIN cp_tax_reviews r USING(batch) GROUP BY b.batch;

CREATE VIEW cp_advice_lines AS
 SELECT c.operation,c.payday,c.gateway,'miropencart.ru'::text site,c.sale,c.gross,c.fee,c.net,e.income
 FROM cp_credit_evidence c JOIN cp_expected e ON e.operation=c.operation AND e.sale=c.sale AND c.gross=e.gross
 WHERE c.net IS NOT NULL AND c.checked_at>now()-interval '12 hours'
 AND NOT EXISTS(SELECT FROM cp_lines l WHERE l.operation=c.operation)
 UNION ALL
 SELECT x.operation,x.payday,x.gateway,x.site,NULL::uuid,x.gross,x.fee,x.net,
 CASE WHEN cp_own_site(site) OR gross=0 THEN gross END
 FROM cp_site_evidence x WHERE NOT EXISTS(SELECT FROM cp_other_sites r WHERE r.operation=x.operation)
 AND NOT EXISTS(SELECT FROM cp_expected e WHERE e.operation=x.operation);
