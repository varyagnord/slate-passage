MERGE INTO favorite_pairs AS dst
USING (
WITH recent AS MATERIALIZED (
 SELECT user_id,module_id FROM (SELECT user_id,module_id,
 row_number() OVER(PARTITION BY user_id ORDER BY saved_at DESC,module_id) AS n
 FROM customer_favorites) r WHERE n<=20
), pairs AS (
 SELECT a.module_id AS lhs,b.module_id AS rhs,count(*)::int AS support
 FROM recent a JOIN recent b USING(user_id)
 WHERE a.module_id<b.module_id GROUP BY 1,2 HAVING count(*)>=5
), directed AS (
 SELECT lhs,rhs,support FROM pairs UNION ALL SELECT rhs,lhs,support FROM pairs
)
SELECT lhs,rhs,support FROM (
 SELECT *,row_number() OVER(PARTITION BY lhs ORDER BY support DESC,rhs) AS rank FROM directed
) p WHERE rank<=3
) AS src ON dst.lhs = src.lhs AND dst.rhs = src.rhs
WHEN MATCHED AND dst.support <> src.support THEN UPDATE SET support = src.support
WHEN NOT MATCHED BY TARGET THEN INSERT (lhs,rhs,support) VALUES (src.lhs,src.rhs,src.support)
WHEN NOT MATCHED BY SOURCE THEN DELETE;
