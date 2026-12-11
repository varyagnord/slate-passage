CREATE TABLE acquiring_trials (
 id uuid PRIMARY KEY DEFAULT uuidv7(), provider text NOT NULL CHECK(provider IN ('tochka','tbank')),
 method text NOT NULL CHECK(method IN ('card','sbp')), owner_id uuid NOT NULL REFERENCES users,
 checked_at timestamptz NOT NULL DEFAULT now(), result text NOT NULL
);
