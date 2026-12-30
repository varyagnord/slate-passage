-- Only one live challenge per letter. Re-reading invalidates earlier buttons.
ALTER TABLE editorial_letters
 ADD COLUMN confirm_id uuid,
 ADD COLUMN confirm_until timestamptz,
 ADD COLUMN confirm_revision bytea;
CREATE UNIQUE INDEX editorial_letters_confirm ON editorial_letters(confirm_id) WHERE confirm_id IS NOT NULL;
