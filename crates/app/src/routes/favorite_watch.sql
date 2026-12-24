WITH due AS (
 SELECT f.user_id,f.module_id,f.watches,f.watch_id,f.seen,m.title,m.slug,favorite_snapshot(m) AS snapshot,c.min_drop,c.grouped,greatest(c.cadence,f.cadence) period,coalesce(u.preferred_lang,'ru') lang
 FROM customer_favorites f JOIN modules m ON m.id=f.module_id
 JOIN users u ON u.id=f.user_id AND NOT u.is_anonymized CROSS JOIN favorite_settings c
 LEFT JOIN user_notification_prefs p ON p.user_id=f.user_id
 WHERE c.enabled AND c.alerts AND f.watches<>'{}' AND f.check_at<=now()
 AND coalesce(p.notify_module_updates,true)
 ORDER BY check_at LIMIT 100 FOR UPDATE OF f SKIP LOCKED
), claimed AS (
 UPDATE customer_favorites f SET check_at=date_bin(make_interval(mins=>d.period),now(),timestamptz '2000-01-01')+make_interval(mins=>d.period)
 FROM due d WHERE f.user_id=d.user_id AND f.module_id=d.module_id
 RETURNING d.*
)
SELECT user_id,module_id,title,slug,snapshot,seen,watches,watch_id,
 CASE WHEN snapshot->>'available'='true' THEN concat_ws(' · ',
 CASE WHEN 'available'=ANY(watches) AND seen->>'available'='false' THEN 'Снова в продаже' END,
 CASE WHEN 'price'=ANY(watches) AND (snapshot->>'price')::numeric*100 <= (seen->>'price')::numeric*(100-min_drop)
 AND (seen->>'price')::numeric>0 THEN 'Цена снизилась' END,
 CASE WHEN 'version'=ANY(watches) AND snapshot->>'version'<>seen->>'version' THEN 'Версия '||(snapshot->>'version') END,
 CASE WHEN EXISTS(SELECT FROM unnest(watches) w WHERE
 (w LIKE 'oc:%' AND snapshot->'builds' ? substr(w,4) AND NOT seen->'builds' ? substr(w,4))
 OR (w LIKE 'php:%' AND snapshot->'php' ? substr(w,5) AND NOT seen->'php' ? substr(w,5))) THEN 'Появилась нужная совместимость' END)
 ELSE '' END AS reason,grouped,lang FROM claimed WHERE snapshot<>seen;
