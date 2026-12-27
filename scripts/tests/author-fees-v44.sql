-- Run only against a disposable PostgreSQL database immediately after all migrations.
-- All test activity is rolled back, including settings and orders.
BEGIN;
SET LOCAL lock_timeout = '2s';
DO $$
DECLARE
    author uuid;
    buyer uuid;
    product uuid;
    first_stage uuid;
    second_stage uuid;
    sale uuid;
    amount bigint;
BEGIN
    SELECT id,seller_id INTO STRICT product,author FROM modules WHERE is_demo ORDER BY id LIMIT 1;
    SELECT id INTO STRICT buyer FROM users WHERE id<>author LIMIT 1;
    ASSERT (SELECT direct_traffic_fee_bps=700 FROM author_fee_policy WHERE singleton);
    INSERT INTO commission_schedules(scope_kind,scope_id,fee_bps,effective_period)
        VALUES ('seller',author,500,tstzrange(now(),now()+interval '90 days','[)')) RETURNING id INTO first_stage;
    INSERT INTO commission_schedules(scope_kind,scope_id,fee_bps,effective_period)
        VALUES ('seller',author,1000,tstzrange(now()+interval '90 days',now()+interval '360 days','[)')) RETURNING id INTO second_stage;
    INSERT INTO author_launch_program(slot_number,seller_id,invite_code,stage1_schedule_id,stage2_schedule_id,stage1_ends_at,stage2_ends_at)
        VALUES (1,author,'TEST-COMMISSION',first_stage,second_stage,now()+interval '90 days',now()+interval '360 days');
    ASSERT (SELECT first_published_at IS NULL FROM author_launch_program WHERE seller_id=author);
    UPDATE modules SET is_demo=false WHERE id=product;
    ASSERT (SELECT first_published_at=now() FROM author_launch_program WHERE seller_id=author);
    UPDATE author_fee_policy SET direct_traffic_fee_bps=850;
    ASSERT (SELECT coalesce(p.direct_traffic_fee_bps,d.direct_traffic_fee_bps)=850 FROM author_fee_policy d
            LEFT JOIN author_launch_program p ON p.seller_id=author AND p.status='active');
    UPDATE author_launch_program SET direct_traffic_fee_bps=600 WHERE seller_id=author;
    ASSERT (SELECT coalesce(p.direct_traffic_fee_bps,d.direct_traffic_fee_bps)=600 FROM author_fee_policy d
            LEFT JOIN author_launch_program p ON p.seller_id=author AND p.status='active');
    ASSERT EXISTS (SELECT FROM live_commission_schedules WHERE id=first_stage);
    UPDATE author_launch_program SET status='paused' WHERE seller_id=author;
    ASSERT NOT EXISTS (SELECT FROM live_commission_schedules WHERE id=first_stage);
    UPDATE author_launch_program SET status='active' WHERE seller_id=author;
    UPDATE commission_schedules SET effective_period=tstzrange(now()+interval '180 days',now()+interval '450 days','[)') WHERE id=second_stage;
    UPDATE commission_schedules SET effective_period=tstzrange(now(),now()+interval '180 days','[)') WHERE id=first_stage;
    UPDATE commission_schedules SET effective_period=tstzrange(now(),now()+interval '20 days','[)') WHERE id=first_stage;
    UPDATE commission_schedules SET effective_period=tstzrange(now()+interval '20 days',now()+interval '140 days','[)') WHERE id=second_stage;
    INSERT INTO orders (buyer_id,provider,total_kopecks)
        VALUES (buyer,'cloudpayments',100000) RETURNING id INTO sale;
    INSERT INTO order_items (order_id,module_id,seller_id,unit_price_kopecks,line_total_kopecks,
            platform_fee_kopecks,seller_net_kopecks,applied_fee_bps,commission_reason,referral_payout_capped,partner_cap_bps)
        VALUES (sale,product,author,100000,100000,0,100000,0,'promo_zero_per_module_1_10',true,5000);
    INSERT INTO cloudpayments_orders (order_id,email,is_test,expires_at) VALUES(sale,'test@example.org',false,now()+interval '15 minutes');
    ASSERT EXISTS(SELECT FROM author_quota_items WHERE order_id=sale AND NOT paid);
    UPDATE cloudpayments_orders SET expires_at=now()-interval '1 second' WHERE order_id=sale;
    ASSERT NOT EXISTS(SELECT FROM author_quota_items WHERE order_id=sale);
    UPDATE orders SET status='paid',paid_at=now() WHERE id=sale;
    ASSERT EXISTS(SELECT FROM author_quota_items WHERE order_id=sale AND paid);
    UPDATE cloudpayments_orders SET is_test=true WHERE order_id=sale;
    ASSERT NOT EXISTS(SELECT FROM author_quota_items WHERE order_id=sale);
    UPDATE cloudpayments_orders SET is_test=false WHERE order_id=sale;
    UPDATE orders SET status='refunded' WHERE id=sale;
    ASSERT NOT EXISTS(SELECT FROM author_quota_items WHERE order_id=sale);
    SELECT sum(least(trunc(100000::numeric*1000/10000),trunc(fee::numeric*5000/10000))) INTO amount FROM (VALUES (0),(7000)) t(fee);
    ASSERT amount=3500;
END $$;
ROLLBACK;
