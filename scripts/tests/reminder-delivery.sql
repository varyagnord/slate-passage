-- Disposable migrated database only, without delivery workers.
\set ON_ERROR_STOP on
BEGIN;
DO $$
DECLARE m uuid; seller uuid; buyer uuid; plan uuid; sub uuid; inv uuid; k text;
BEGIN
 SELECT id,seller_id INTO STRICT m,seller FROM modules WHERE seller_id IS NOT NULL LIMIT 1;
 SELECT id INTO STRICT buyer FROM users WHERE id<>seller AND role_code='buyer' LIMIT 1;
 INSERT INTO module_subscription_plans(module_id,seller_id,code,title,billing_model,interval_unit,price_kopecks,support_kopecks,support_schedule)
 VALUES(m,seller,uuidv7()::text,'fixture','updates_support','monthly',10001,2000,'period') RETURNING id INTO plan;
 INSERT INTO module_subscriptions(plan_id,module_id,seller_id,buyer_id,payment_provider,price_kopecks,status,auto_renew,current_period_start,current_period_end)
 VALUES(plan,m,seller,buyer,'cloudpayments',10001,'active',false,now()-interval '29 days',now()+interval '1 day') RETURNING id INTO sub;
 UPDATE subscription_policy SET reminders='all',remind_before_days=3;
 k:='upcoming:'||sub||':'||to_char((now()+interval '1 day') AT TIME ZONE 'UTC','YYYY-MM-DD');
 INSERT INTO subscription_notices(subscription_id,kind,dedupe_key,recipient_email,subject,body_text)
 VALUES(sub,'upcoming_renewal',k,'test@example.invalid','test','test');
 IF NOT current_reminder(k,buyer) OR current_reminder(k,seller) THEN RAISE EXCEPTION 'recipient'; END IF;
 UPDATE subscription_policy SET reminders='failures';
 IF current_reminder(k,NULL) THEN RAISE EXCEPTION 'disabled'; END IF;
 UPDATE module_subscriptions SET status='past_due', current_period_end=now(), grace_until=now()+interval '3 days' WHERE id=sub;
 INSERT INTO subscription_invoices(subscription_id,cycle_number,amount_kopecks,period_start,period_end,provider,status,fiscal_source)
 VALUES(sub,1,10001,now(),now()+interval '1 month','cloudpayments','failed','mspos') RETURNING id INTO inv;
 k:='failed:'||inv;
 INSERT INTO subscription_notices(subscription_id,invoice_id,kind,dedupe_key,recipient_email,subject,body_text)
 VALUES(sub,inv,'payment_failed',k,'test@example.invalid','test','test');
 IF NOT current_reminder(k,NULL) THEN RAISE EXCEPTION 'missing failure'; END IF;
 UPDATE subscription_policy SET reminders='off';
 IF current_reminder(k,buyer) THEN RAISE EXCEPTION 'off'; END IF;
 UPDATE subscription_policy SET reminders='all';
 UPDATE module_subscriptions SET status='active',current_period_end=now()+interval '1 month' WHERE id=sub;
 IF current_reminder(k,buyer) THEN RAISE EXCEPTION 'stale payment failure'; END IF;
END $$;
ROLLBACK;
