SET LOCAL lock_timeout='5s';
CREATE TABLE oss_topic_policy (
 singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton),
 version bigint NOT NULL DEFAULT 1,
 config jsonb NOT NULL
);
INSERT INTO oss_topic_policy(config) VALUES ($rules$
{"ai":true,"retry":30,"threshold":3,"batch":4,"allow":[],"rules":[
{"name":"Криптовалюты и криптоплатежи","mode":"strict","terms":"криптовалют*, криптоплат*, криптобирж*, криптокошел*, криптооплат*, крипта, крипто платеж*, крипто валют*, крипто кошел*, крипто бирж*, крипто оплат*, биткоин*, bitcoin*, litecoin*, dogecoin*, kriptovalyut*, btc, usdt, usdc, usdtpay*, bitcoinpay*, криптоэквайринг*, ethereum, eth, monero, stablecoin*, стейблкоин*, cryptocurrency, cryptocurrencies, criptomoned*, criptomoed*, kryptowährung*, crypto payment*, crypto gateway*, crypto processor*, crypto commerc*, crypto merchant*, btc payment*, accept crypto, crypto coin*, usdttrc20, crypto checkout, crypto wallet*, crypto currency, crypto exchange, crypto pay, bitpay, coingate, coinbase commerce, nowpayments, binance pay, btcpay*, tron trc20, erc20, trc20, 加密货币, 比特币","hints":"crypto, крипто*, web3, blockchain, блокчейн*, mining, binance, coinbase, solana, tether, token payments, cryptopay*, cryptocurrenc*, opentokenpay, криптопей*, altcoin*, satoshi, decentralised, defi, nft, paymos"},
{"name":"Азартные игры и ставки","mode":"off","terms":"казино, casino, gambling, sportsbook, букмекер*","hints":"betting"},
{"name":"Финансовые пирамиды","mode":"off","terms":"ponzi, финансовая пирамида, hyip","hints":"mlm"},
{"name":"Табачная продукция","mode":"off","terms":"tobacco, vape, сигарет*, табак","hints":"nicotine"},
{"name":"Для взрослых","mode":"off","terms":"adult store, sex shop, sexshop","hints":"18+"},
{"name":"Оружие","mode":"off","terms":"огнестрельное оружие, firearms","hints":"weapon*"},
{"name":"Зарубежные платёжные системы","mode":"off","terms":"stripe, paypal, square payments","hints":"payment*, оплат*"},
{"name":"Доставка за пределами России","mode":"off","terms":"usps, royal mail","hints":"shipping, доставк*"},
{"name":"Закрытые сервисы","mode":"off","terms":"google checkout, discontinued service","hints":"discontinued"},
{"name":"Устаревшие API","mode":"off","terms":"deprecated api, устаревший api","hints":"legacy api"}]}
$rules$);
CREATE TABLE oss_topic_checks(
 url text PRIMARY KEY, version bigint NOT NULL, fingerprint text NOT NULL,
 verdict text NOT NULL CHECK(verdict IN ('pass','deny','wait')),
 rule text NOT NULL, reason text NOT NULL, evidence text NOT NULL,
 topic text NOT NULL, checked_at timestamptz NOT NULL DEFAULT now(),
 retry_at timestamptz, revisit boolean NOT NULL DEFAULT false
);
CREATE INDEX oss_topic_queue ON oss_topic_checks(retry_at) WHERE verdict='wait';
CREATE INDEX oss_topic_history ON oss_topic_checks(checked_at DESC,url) WHERE verdict<>'pass';
CREATE INDEX oss_topic_counts ON oss_topic_checks(version,rule) WHERE verdict='deny';
ALTER TABLE oss_topic_checks ADD COLUMN sha text NOT NULL DEFAULT '', ADD COLUMN docs text NOT NULL DEFAULT '';
CREATE INDEX oss_topic_revisit ON oss_topic_checks(topic,checked_at) WHERE revisit;
CREATE INDEX oss_topic_preview ON oss_review_notes(checked_at DESC,url);
