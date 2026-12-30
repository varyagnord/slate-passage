ALTER TABLE editorial_letters
 ADD COLUMN max_due timestamptz,
 ADD COLUMN max_attempts smallint NOT NULL DEFAULT 0,
 ADD COLUMN max_mid text,
 ADD COLUMN max_target bigint,
 ADD COLUMN max_error boolean NOT NULL DEFAULT false;
CREATE INDEX editorial_max_due ON editorial_letters(max_due) WHERE max_due IS NOT NULL;
