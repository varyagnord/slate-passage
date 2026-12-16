# СберБизнес. Отдельное разрешение на выписки

Для сервиса «Компаниям» по [правилам Сбера](https://developers.sber.ru/docs/ru/sber-api/start/oauth) запросить обязательный идентификатор протокола `openid` и одну банковскую операцию `GET_STATEMENT_ACCOUNT`. Она нужна для [итогов дня](https://developers.sber.ru/docs/ru/sber-api/specifications/statement/summary) и [движений](https://developers.sber.ru/docs/ru/sber-api/specifications/statement/transactions). Любые дополнительные права в ответе блокируют публикацию токена. Банк может предоставить доступ к выпискам по нескольким счетам компании. Рабочий процесс должен обращаться исключительно к разрешённому расчётному счёту ООО.

Вход покупателей, отдельный сервис «СберБизнес ID», ЭП, платёжные поручения и депозиты этот механизм не затрагивает. Выпуск широкой пары из кабинета не требуется.

## Подготовка

Выполнять на SPB после согласования параметров приложения «Компаниям». Проверить промышленный client_id, отдельный client_secret, разрешение на выписки и поддержку [PKCE S256](https://developers.sber.ru/docs/ru/sber-api/specifications/oauth/oauth-authorize-get) у банка. Настроить в банке точный redirect URI `https://miropencart.ru/bank/sber/statement-callback`. Это отдельный одноразовый переход для оператора. Зарезервировать точный путь на входном прокси, отключить логирование полных URL и параметров этого пути во всех слоях, включая мониторинг. Не допускать перехода к внешним обработчикам или аналитике. Для nginx в соответствующем HTTPS server допустим такой локальный ответ после проверки существующей конфигурации.

```nginx
location = /bank/sber/statement-callback {
    access_log off;
    add_header Cache-Control "no-store" always;
    add_header Referrer-Policy "no-referrer" always;
    default_type text/plain;
    return 200 "Return to the trusted terminal to finish authorization.";
}
```

Скопировать проверенные файлы сборки на сервер и установить от root. Python 3.9+ и OpenSSL. Очистить историю сессий с одноразовыми ссылками. Не передавать ссылки или секреты в чат.

```sh
install -d -m 0700 /var/lib/miro-sber-statements
install -m 0700 scripts/sber_statements.py /usr/local/sbin/miro-sber-statements
install -m 0644 scripts/sber-statements.service scripts/sber-statements.timer /etc/systemd/system/
systemctl daemon-reload
```

Защищённо передать файлы `client.id` и `client.secret` в /var/lib/miro-sber-statements с правами root 0600. Не монтировать эту директорию в Podman. Убедиться в наличии проверенного сертификата клиента вместе с закрытым ключом в sber-business.pem и доверенного корня для fintech.sberbank.ru в sber-ca.pem каталога /etc/miropencart/services с правами root:10001 0440. Файлы должны быть обычными, без ссылок. Проверить права на каталог и SELinux. В контейнер монтировать каталог сервисов только для чтения. Параметры контейнера после успешной авторизации:

```ini
[Container]
Environment=PAYOUT_SBER_CA_PEM_FILE=/run/miro-services/sber-ca.pem
Environment=PAYOUT_SBER_IDENTITY_PEM_FILE=/run/miro-services/sber-business.pem
Environment=PAYOUT_SBER_STATEMENT_TOKEN_FILE=/run/miro-services/sber-read.token
Environment=PAYOUT_SBER_STATEMENT_ACCOUNTS=044030653:НОМЕР_СЧЁТА_ООО
```

## Выдача и продление

1. На приватном терминале root без записи экрана запустить `/usr/local/sbin/miro-sber-statements begin`. Открыть полученную ссылку в отдельном доверенном окне, проверить компанию и права, самостоятельно подтвердить доступ в банке.
2. Запустить `/usr/local/sbin/miro-sber-statements finish`. В скрытое поле ввести полный адрес возврата из браузера. Закрыть отдельное окно и удалить временный буфер обмена. При ошибке обмена начать заново. Сессия живёт до 10 минут, код банка может истечь раньше.
3. Запустить `systemctl enable --now sber-statements.timer`. Проверить первый запуск, затем успешную ротацию через 45–50 минут. Подключить указанные выше параметры при штатном выпуске. Проверить состояние `done` в payout_statement_sync и банковскую запись в payout_bank_statements за закрытый день. Сверить обороты с кабинетом. Не включать выплаты по результатам одной технической проверки.
4. [API токенов](https://developers.sber.ru/docs/ru/sber-api/specifications/oauth/oauth-token-post) выдаёт часовой доступ. Таймер каждые пять минут проверяет запас в 15 минут. Сначала сохраняется новая пара в приватной директории, затем публикуется только access token. Оба файла заменяются атомарно. В случае сбоя между заменами таймер восстанавливает публикацию. Расширение прав, ошибки TLS и отказ банка не перезаписывают выданный приложению токен. Потеря связи после обмена допускает повтор с прежним refresh token в пределах резервного срока банка. Настроить оповещение при ошибках unit, отсутствии свежей выписки и истечении ключей.
5. [Срок client_secret](https://developers.sber.ru/docs/ru/sber-api/start/connect) составляет 40 дней. Заблаговременно ротировать отдельно через банк. При установке сохранить время фактической выдачи файла. Скрипт предупреждает после 30 дней по mtime и проверяет остаток срока TLS-сертификата. Автоматического перевыпуска client_secret или сертификата нет. При отзыве остановить timer и service, отозвать разрешение в банке, удалить локальную пару и файл публикации, исключить счёт из параметров импорта.

Обмен идёт напрямую по mTLS без автоматического следования перенаправлениям. Проверяется nonce из ID token, идентификационные поля не используются. Криптографическая проверка подписи ГОСТ ID token не реализована. Этот CLI нельзя использовать для входа пользователей. Ввод callback в терминале нужен только при выдаче и повторной авторизации.

## Локальная проверка

`python3 -B scripts/sber_statements_test.py` и `systemd-analyze verify scripts/sber-statements.service scripts/sber-statements.timer`. Тесты используют синтетические данные и подмену HTTP. Активация требует реального согласия оператора в банке.

## Сверка возмещений CloudPayments

На SPB отдельный адрес возврата обслуживает Caddy. Подключить deploy/caddy/sber-statement.caddy внутри блока сайта до reverse_proxy. Проверить ответ 200, no-store, отсутствие журналирования адреса с кодом. В настройках «Компаниям» указывается только https://miropencart.ru/bank/sber/statement-callback. После согласия включить sber-statements.timer, проверить результат обновления и фактическую выписку в /admin/treasury. Таймер продлевает OAuth, секрет приложения меняет владелец до истечения срока.

Для закрепления счёта указать CLOUDPAYMENTS_SBER_ACCOUNT_DIGEST в конфигурации контейнера. Использовать SHA-256 строки bank-account-v1/БИК/номер_счёта без перевода строки в нижнем hex. Счёт обязан присутствовать в PAYOUT_SBER_STATEMENT_ACCOUNTS. При расхождении закреплённого счёта со списком импорт закрыт. На установках без обеих переменных сохранён прежний выбор. Исторические реестры читаются по исходной выписке. Счёт счетов на оплату в Эльбе и источник выплат не изменяются. Контроль cp_release для разных источников средств оставлен в силе. Сверка реестра требует импорта CSV и проверки плательщика.
