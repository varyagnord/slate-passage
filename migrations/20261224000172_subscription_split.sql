-- Same priority and integer rounding as the regular checkout.
CREATE FUNCTION snapshot_subscription_split() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE rate integer;
BEGIN
 SELECT CASE WHEN NOT coalesce(f.is_agent_sale,false) THEN 0
 ELSE coalesce(u.staff_fee_bps,(SELECT fee_bps FROM commission_schedules
   WHERE effective_period @> now() AND ((scope_kind='module' AND scope_id=m.id)
    OR (scope_kind='seller' AND scope_id=s.seller_id) OR (scope_kind='category' AND scope_id=m.category_id)
    OR scope_kind='global') ORDER BY scope_priority,id LIMIT 1),c.default_agent_fee_bps) END
 INTO STRICT rate FROM module_subscriptions s JOIN modules m ON m.id=s.module_id AND m.seller_id=s.seller_id
 JOIN users u ON u.id=s.seller_id LEFT JOIN marketplace_seller_fiscal f ON f.seller_id=u.id
 CROSS JOIN platform_fiscal_config c WHERE s.id=NEW.subscription_id AND c.singleton;
 NEW.platform_fee_kopecks:=trunc(NEW.amount_kopecks::numeric*rate/10000);
 NEW.seller_net_kopecks:=NEW.amount_kopecks-NEW.platform_fee_kopecks;
 RETURN NEW;
END $$;
CREATE TRIGGER subscription_split BEFORE INSERT ON subscription_invoices FOR EACH ROW EXECUTE FUNCTION snapshot_subscription_split();

CREATE FUNCTION skip_disabled_push() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE target uuid;
BEGIN
 IF TG_TABLE_NAME='user_notification_prefs' THEN target:=NEW.user_id; END IF;
 UPDATE web_push_outbox SET state='skipped' WHERE state IN ('pending','failed')
 AND (target IS NULL OR user_id=target) AND NOT push_allowed(user_id,category);
 RETURN NEW;
END $$;
CREATE TRIGGER skip_disabled_push_user AFTER INSERT OR UPDATE ON user_notification_prefs FOR EACH ROW EXECUTE FUNCTION skip_disabled_push();
CREATE TRIGGER skip_disabled_push_admin AFTER UPDATE OF web_push_enabled,disabled_types ON site_push_settings FOR EACH ROW EXECUTE FUNCTION skip_disabled_push();
