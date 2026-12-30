-- Disposable migrated database only. Never connects to a payment provider.
BEGIN;
DO $$
DECLARE
 owner_id uuid; other uuid; buyer uuid; doc uuid; item uuid; second uuid; sale uuid;
 original timestamptz; agreement uuid; participant uuid;
BEGIN
 SELECT id INTO owner_id FROM users WHERE role_code='seller' LIMIT 1;
 SELECT id INTO buyer FROM users WHERE role_code='buyer' LIMIT 1;
 SELECT id INTO other FROM users WHERE role_code='buyer' AND id<>buyer LIMIT 1;
 INSERT INTO legal_documents(doc_type,version,title,body_md,body_sha256)
 VALUES('seller_agency_offer','2.4','test','test',repeat('0',64)) RETURNING id INTO doc;
 INSERT INTO seller_profiles(user_id,public_brand_name,legal_type,inn,verified_at,selling_state,tax_regime)
 VALUES(owner_id,'Test','ip','000000000042',now(),'active','usn_no_vat'),(other,'Test2','ip','000000000043',now(),'active','usn_no_vat');
 INSERT INTO seller_agreements(user_id,legal_type,doc_version,inn,kind,legal_doc_id,sign_method,profile_snapshot,doc_sha256,agreement_number)
 VALUES(owner_id,'ip','2.4','000000000042','joining_statement',doc,'paper_manual','{}',repeat('0',64),'test-1') RETURNING id INTO agreement;
 ASSERT NOT EXISTS(SELECT FROM author_launch_program);
 SELECT id INTO STRICT item FROM modules WHERE seller_id=owner_id AND is_demo LIMIT 1;
 UPDATE modules SET is_demo=false,status='published',is_free=true,price_kopecks=0 WHERE id=item;
 ASSERT NOT EXISTS(SELECT FROM author_launch_program);
 UPDATE modules SET is_free=false,price_kopecks=345000 WHERE id=item;
 SELECT id INTO STRICT participant FROM first50_active WHERE seller_id=owner_id AND joining_id=agreement
  AND promo_zero_sales_limit=20 AND promo_zero_gmv_cap_kopecks=6000000 AND launch_rate=500
  AND stage1_ends_at=now()+interval '180 days' AND stage2_ends_at=now()+interval '360 days';
 UPDATE first50_modules SET expires=expires-interval '3 days' WHERE module_id=item;
 SELECT expires INTO STRICT original FROM first50_windows WHERE module_id=item;
 UPDATE modules SET status='archived' WHERE id=item;
 UPDATE modules SET status='published' WHERE id=item;
 ASSERT original=(SELECT expires FROM first50_windows WHERE module_id=item);
 INSERT INTO modules(seller_id,category_id,slug,title,short_summary,status,is_demo,is_free,price_kopecks)
 SELECT owner_id,category_id,'qa-second','QA second','Test','published',false,false,1000 FROM modules WHERE id=item RETURNING id INTO second;
 ASSERT (SELECT expires=now()+interval '180 days' FROM first50_windows WHERE module_id=second);
 ASSERT (SELECT count(*)=5 FROM first50_notices);
 UPDATE users SET is_ai_bot=false,is_seller=true,seller_status='approved' WHERE id=other;
 INSERT INTO modules(seller_id,category_id,slug,title,short_summary,status,is_demo,is_free,price_kopecks)
 SELECT other,category_id,'qa-third','QA third','Test','published',false,false,1000 FROM modules WHERE id=item;
 ASSERT (SELECT count(*)=1 FROM first50_seats);
 INSERT INTO seller_agreements(user_id,legal_type,doc_version,inn,kind,legal_doc_id,sign_method,profile_snapshot,doc_sha256,agreement_number)
 VALUES(other,'ip','2.4','000000000043','joining_statement',doc,'paper_manual','{}',repeat('0',64),'test-2');
 ASSERT (SELECT count(*)=2 FROM first50_seats);
 UPDATE users SET seller_status='suspended' WHERE id=other;
 ASSERT NOT EXISTS(SELECT FROM first50_active WHERE seller_id=other);
 INSERT INTO orders (buyer_id,provider,total_kopecks,status,paid_at)
 VALUES (buyer,'cloudpayments',6000000,'paid',now()) RETURNING id INTO sale;
 INSERT INTO order_items(order_id,module_id,seller_id,unit_price_kopecks,line_total_kopecks,
 sale_legal_model,platform_fee_kopecks,seller_net_kopecks,applied_fee_bps,commission_reason,referral_payout_capped,partner_cap_bps)
 VALUES(sale,item,owner_id,6000000,6000000,'agent',0,6000000,0,'promo_zero_per_module_1_20',true,5000);
 ASSERT (SELECT count(*)=1 FROM author_quota_items WHERE seller_id=owner_id AND paid);
 ASSERT (SELECT saved=900000 FROM first50_totals);
 UPDATE orders SET status='refunded' WHERE id=sale;
 ASSERT NOT EXISTS(SELECT FROM author_quota_items);
 ASSERT NOT EXISTS(SELECT FROM first50_totals);
 UPDATE author_launch_program SET status='paused' WHERE seller_id=owner_id;
 ASSERT NOT EXISTS(SELECT FROM first50_active);
 UPDATE author_launch_program SET status='active',started_at=now()-interval '190 days',
 stage1_ends_at=now()-interval '10 days' WHERE seller_id=owner_id;
 ASSERT (SELECT launch_rate=1000 FROM first50_active WHERE seller_id=owner_id);
 UPDATE author_launch_program SET stage2_ends_at=now() WHERE seller_id=owner_id;
 ASSERT (SELECT launch_rate IS NULL FROM first50_active WHERE seller_id=owner_id);
END $$;
ROLLBACK;
