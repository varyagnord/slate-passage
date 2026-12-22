CREATE TABLE editorial_releases (
 url text PRIMARY KEY, product text NOT NULL CHECK(product IN ('php','opencart','ocstore')),
 version text NOT NULL CHECK(version ~ '^[0-9]+([.][0-9]+){2,3}$'),
 published date NOT NULL, observed_at timestamptz NOT NULL DEFAULT now(),
 UNIQUE(product,version)
);
CREATE INDEX editorial_release_day ON editorial_releases(published DESC);
