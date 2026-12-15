# Протокол · 15 декабря 2026

Android Emulator x86_64 с аппаратной виртуализацией. Реальный процесс Android, два независимых SQLite-хранилища и имитация сервера через SharedPreferences. Фискальный накопитель и сеть имитированы. Сбой процесса не эквивалентен обрыву питания.

- Экран 320 × 640. Сценарий из 22 документов при повторе создал 0 новых. Проверены два поставщика, собственная услуга, 12 этапов из 10 001 копейки, две частичные предоплаты с доплатой, полный возврат, возврат частями и остаток после зачёта.
- suite. 22 документа и 40 уникальных продаж при 400 конкурентных доставках. 62 подтверждения. Дополнительно искусственно внесены две одинаковые записи в архив. Поэтому в итоге 64 записи, одна спорная операция и остановка. Новый пустой журнал с этим архивом также не провёл задание.
- stress. 8 потоков, 4 000 доставок, 400 ключей, по 10 доставок для каждого. Проверено количество подтверждений на стороне имитатора сайта.
- recover. Уничтожение процесса Android в каждой из пяти точек, проверка исходного состояния после старта, повторная доставка и три прохода восстановления. ARMED оставляет операцию на сверке. RECEIVED проверяет два вызова приёмника для одного результата.
- Лабораторный запуск не проверяет задержки, протокол или защиту реального сайта, реквизиты ОФД, срок службы ФН и надёжность конкретного оборудования.

## Android 7

~~~
INSTRUMENTATION_RESULT: report=PASS suite RESERVED Stats(queued=0, uncertain=1, proven=62, waiting=0) archive=64
INSTRUMENTATION_RESULT: report=PASS stress RESERVED Stats(queued=0, uncertain=0, proven=400, waiting=0) archive=400
INSTRUMENTATION_RESULT: report=PASS recover RESERVED Stats(queued=0, uncertain=0, proven=1, waiting=0) archive=1
INSTRUMENTATION_RESULT: report=PASS recover ARMED Stats(queued=0, uncertain=1, proven=0, waiting=0) archive=0
INSTRUMENTATION_RESULT: report=PASS recover ISSUED Stats(queued=0, uncertain=0, proven=1, waiting=0) archive=1
INSTRUMENTATION_RESULT: report=PASS recover STORED Stats(queued=0, uncertain=0, proven=1, waiting=0) archive=1
INSTRUMENTATION_RESULT: report=PASS recover RECEIVED Stats(queued=0, uncertain=0, proven=1, waiting=0) archive=1
~~~

## Android 12

~~~
INSTRUMENTATION_RESULT: report=PASS suite RESERVED Stats(queued=0, uncertain=1, proven=62, waiting=0) archive=64
INSTRUMENTATION_RESULT: report=PASS stress RESERVED Stats(queued=0, uncertain=0, proven=400, waiting=0) archive=400
INSTRUMENTATION_RESULT: report=PASS recover RESERVED Stats(queued=0, uncertain=0, proven=1, waiting=0) archive=1
INSTRUMENTATION_RESULT: report=PASS recover ARMED Stats(queued=0, uncertain=1, proven=0, waiting=0) archive=0
INSTRUMENTATION_RESULT: report=PASS recover ISSUED Stats(queued=0, uncertain=0, proven=1, waiting=0) archive=1
INSTRUMENTATION_RESULT: report=PASS recover STORED Stats(queued=0, uncertain=0, proven=1, waiting=0) archive=1
INSTRUMENTATION_RESULT: report=PASS recover RECEIVED Stats(queued=0, uncertain=0, proven=1, waiting=0) archive=1
~~~

