ALTER TABLE card_sales ADD COLUMN ip boolean NOT NULL DEFAULT false, ADD COLUMN ooo boolean NOT NULL DEFAULT false;
ALTER TABLE card_sales_history ADD COLUMN ip boolean NOT NULL DEFAULT false, ADD COLUMN ooo boolean NOT NULL DEFAULT false;
UPDATE card_sales SET ip=authors, ooo=authors;
UPDATE card_sales_history SET ip=authors, ooo=authors;
ALTER TABLE mspos_control ADD COLUMN agent_sdk boolean NOT NULL DEFAULT false;
