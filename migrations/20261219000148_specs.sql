CREATE TABLE spec_groups (
 id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
 label text NOT NULL CHECK(length(trim(label)) BETWEEN 1 AND 70),
 kind text NOT NULL DEFAULT 'custom' CHECK(kind IN ('custom','cms','php'))
);
CREATE UNIQUE INDEX spec_name ON spec_groups(lower(label));
CREATE UNIQUE INDEX spec_system ON spec_groups(kind) WHERE kind<>'custom';
CREATE TABLE spec_options (
 id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
 group_id bigint NOT NULL REFERENCES spec_groups,
 label text NOT NULL CHECK(length(trim(label)) BETWEEN 1 AND 90),
 code text NOT NULL, UNIQUE(group_id,code)
);
CREATE UNIQUE INDEX option_name ON spec_options(group_id,lower(label));
CREATE TABLE module_specs (
 module_id uuid REFERENCES modules ON DELETE CASCADE,
 option_id bigint REFERENCES spec_options,
 PRIMARY KEY(module_id,option_id)
);
CREATE INDEX spec_option_modules ON module_specs(option_id,module_id);
INSERT INTO spec_groups(label,kind) VALUES ('Сборки и версии','cms'),('Версии PHP','php');
INSERT INTO spec_options(group_id,label,code)
 SELECT g.id,b.label,b.code FROM cms_builds b JOIN spec_groups g ON g.kind='cms' ORDER BY b.sort_order;
INSERT INTO spec_options(group_id,label,code)
 SELECT g.id,v,v FROM (SELECT unnest(compatible_php) v FROM modules UNION SELECT unnest(ARRAY['5.6','7.0','7.1','7.2','7.3','7.4','8.0','8.1','8.2','8.3','8.4','8.5','8.6']) ) x
 JOIN spec_groups g ON g.kind='php' ORDER BY v;
