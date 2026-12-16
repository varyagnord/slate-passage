CREATE TABLE newsroom (
 singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton),
 revision bigint NOT NULL DEFAULT 1,
 owner_id uuid REFERENCES users(id),
 config jsonb NOT NULL,
 mail_secret bytea,
 search_secret bytea
);
INSERT INTO newsroom(config) VALUES ($cfg$
{"daily":false,"hour":9,"days":30,"mail":false,"host":"mail.master83.ru","senders":"",
"web":false,"yandex":false,"folder":"","query":"OpenCart ocStore новости релизы PHP совместимость интернет-магазинов",
"rules":"github.com/opencart/opencart\nwww.php.net\nphp.net\nwww.opencart.com\nwww.nalog.gov.ru\nwww.cbr.ru",
"feeds":"https://github.com/opencart/opencart/releases.atom\nhttps://www.php.net/releases/feed.php",
"links":"","instructions":"Выбирай новость по полезности для владельцев магазинов OpenCart и разработчиков. Приоритет у изменений совместимости, платежей, безопасности и доставки. Не пересказывай рекламу и расписания конференций. Укажи дату, затронутую версию, что проверить на тестовой копии и когда можно ничего не менять. Не выдавай обновление страницы за релиз."
}$cfg$);
CREATE TABLE newsroom_runs (
 id uuid PRIMARY KEY DEFAULT uuidv7(), owner_id uuid NOT NULL REFERENCES users(id),
 day date NOT NULL DEFAULT (now() AT TIME ZONE 'Europe/Moscow')::date,
 created_at timestamptz NOT NULL DEFAULT now(), revision bigint NOT NULL,
 mode text NOT NULL CHECK(mode IN ('daily','preview','draft')),
 status text NOT NULL DEFAULT 'queued' CHECK(status IN ('queued','running','done','failed')),
 note text NOT NULL DEFAULT '', sources jsonb NOT NULL DEFAULT '[]',
 draft_id uuid REFERENCES ai_blog_drafts(id) ON DELETE SET NULL
);
CREATE UNIQUE INDEX newsroom_one_day ON newsroom_runs(day) WHERE mode='daily';
CREATE UNIQUE INDEX newsroom_one_active ON newsroom_runs((true)) WHERE status IN ('queued','running');
CREATE INDEX newsroom_history ON newsroom_runs(created_at DESC);
CREATE TABLE newsroom_used (url text PRIMARY KEY, run_id uuid NOT NULL REFERENCES newsroom_runs(id));
