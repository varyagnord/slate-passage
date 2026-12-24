ALTER TABLE subscription_policy ADD COLUMN reminders text NOT NULL DEFAULT 'all' CHECK(reminders IN ('all','failures','before','off'));
ALTER TABLE subscription_policy_history ADD COLUMN reminders text NOT NULL DEFAULT 'all', ADD COLUMN retry_days smallint[];
ALTER TABLE site_push_settings ADD COLUMN disabled_types text[] NOT NULL DEFAULT '{}';
CREATE FUNCTION push_role(who uuid) RETURNS text LANGUAGE sql STABLE AS $$
 SELECT CASE WHEN id='019af100-0000-7000-8000-000000000001' THEN 'owner'
             WHEN is_seller THEN 'seller' ELSE 'buyer' END FROM users WHERE id=who
$$;
CREATE FUNCTION push_allowed(who uuid,cat text) RETURNS boolean LANGUAGE sql STABLE AS $$
 SELECT s.web_push_enabled AND NOT (push_role(who)||'_'||cat = ANY(s.disabled_types))
 AND coalesce(CASE cat WHEN 'orders_billing' THEN p.notify_orders_billing WHEN 'messages' THEN p.notify_messages
 WHEN 'module_updates' THEN p.notify_module_updates WHEN 'sales' THEN p.notify_sales
 WHEN 'announcements' THEN p.notify_announcements ELSE cat='system' END,true)
 FROM site_push_settings s LEFT JOIN user_notification_prefs p ON p.user_id=who WHERE s.id=1
$$;
CREATE FUNCTION filter_push_jobs() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NOT coalesce(push_allowed(NEW.user_id,NEW.category),false) THEN
    IF TG_OP='INSERT' THEN RETURN NULL; END IF;
    NEW.state:='skipped';
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER push_insert_filter BEFORE INSERT ON web_push_outbox FOR EACH ROW EXECUTE FUNCTION filter_push_jobs();
