SELECT coalesce(p.promo_zero_scope,'disabled'),coalesce(p.promo_zero_sales_limit,0),
       coalesce(p.promo_zero_gmv_cap_kopecks,0),
       coalesce(p.direct_traffic_fee_bps,d.direct_traffic_fee_bps),
       coalesce(CASE WHEN p.joining_id IS NOT NULL THEN w.expires
                     ELSE (CASE WHEN p.starts_on_first_publish THEN p.first_published_at ELSE p.started_at END)
                          + make_interval(days=>p.promo_zero_days) END > now(),false),
       coalesce(p.referral_cap_bps,5000)::smallint,p.launch_rate
FROM author_fee_policy d
LEFT JOIN first50_active p ON p.seller_id=$1
LEFT JOIN first50_modules w ON w.participant=p.id AND w.module_id=$2
WHERE d.singleton
