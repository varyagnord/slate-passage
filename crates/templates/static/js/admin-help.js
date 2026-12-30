// The short hint and its expanded explanation share one anchored panel.
(() => {
  if (!document.querySelector('nav[aria-label="Управление площадкой"]')) return;

  const hints = {
    'blog.art-scene':['Опишите один предмет или действие, которое покажет смысл статьи.', 'Для обложки без надписей избегайте экранов, вывесок и документов.'],
    'blog.cover':['Укажите адрес обложки из медиатеки или загрузите её выше.', 'Для ленты Дзена используйте AVIF шириной от 700 пикселей.'],
    'blog.module_slugs':['Свяжите статью с модулями, которые она помогает настроить.', 'Чтобы выбрать несколько модулей, удерживайте Ctrl или ⌘.'],
    'blog.dzen':['После публикации статья сможет попасть в ленту Дзена.', 'Настройки ленты доступны в разделе «Автопубликация». Попадание в RSS ещё не означает публикацию в Дзене.'],
    'blog.slug':['Часть ссылки после /blog/. Используйте строчные латинские буквы, цифры и дефисы.', 'Например, opencart-cache. Выберите короткий адрес до публикации.'],
    'newsroom.hour':['Редакция начнёт подбор материалов в этот час по московскому времени.', 'Если сегодня сбор ещё не запускался, выбор прошедшего часа может запустить его сразу.'],
    'newsroom.days':['Сколько последних дней учитывать при поиске материалов.', 'Уменьшите период, если в подборке много старых новостей.'],
    'newsroom.rules':['Укажите разрешённые домены или пути без https://.', 'Ссылки на ленты и страницы должны вести на разрешённые домены.'],
    'ai-growth.auto_apply':['Разрешает применять подходящие предложения без ручной проверки.', 'Оставьте выключенным, чтобы сначала посмотреть изменения в очереди.'],
    'ai-growth.min_confidence':['Порог для автоматического применения предложений.', 'При ручной проверке вы сами решаете, какие предложения принять.'],
    'autopublish.min_interval_minutes':['Минимальная пауза между отправками в один канал.', 'Если поступит несколько публикаций, они будут ждать своей очереди.'],
    'promotion.client_id':['ID приложения из настроек OAuth у провайдера.', 'Проверьте, что ID и секрет относятся к одному приложению.'],
    'promotion.write':['Разрешает изменения в подключённом сервисе.', 'Для получения отчётов достаточно чтения. Для отправки карт сайта нужен доступ на запись.'],
    'promotion.client_secret':['При повторном подключении с тем же ID поле можно оставить пустым.', 'При смене клиента используйте секрет нового приложения.'],
    'security/administrators.mode':['Выберите способ подтверждения входа нового администратора.', 'При входе с ключом сотруднику потребуется привязать его после приглашения.'],
    'security/administrators.email':['При отправке приглашения по почте ссылка придёт на этот адрес.'],

    'security.mode': ['Определяет, потребуется ли личный ключ после входа.', 'При обязательном ключе пароль и привязанный соцвход ведут к проверке ключа. При смене режима действующие сеансы завершаются.'],
    'settings.mode': ['Кто одобряет нового автора.', 'При ручном режиме заявки попадают на рассмотрение. При автоматическом одобрении подходящая заявка открывает кабинет автора сразу.'],
    'security.email':['Адрес для уведомлений.', 'После подтверждения на этот адрес будут приходить уведомления административного кабинета.'],
    'brand.preset':['Готовая палитра витрины.', 'Выберите пресет, оцените его в предпросмотре и сохраните. Цвета можно уточнить отдельно.'],
    'brand.tint':['Применить палитру к векторному знаку.', 'Настройка связывает цвета планетки с выбранной темой.'],
    'brand.logo':['Знак рядом с названием площадки.', 'После сохранения выбранное изображение появится в шапке.'],
    'brand.docs_logo':['Отдельный знак для документации.', 'В шапке портала появится планетка с книгой.'],
    seller:['Автор, для которого оформляется документ.', 'Проверьте выбранного автора до сохранения реквизитов.'],
    legal_type:['Организационная форма автора.', 'Выберите форму, соответствующую реквизитам стороны договора.'],
    legal_name:['Имя или наименование стороны договора.', 'Вводите реквизиты так, как они должны выглядеть в документе.'],
    inn:['ИНН стороны договора.', 'По этому реквизиту идентифицируют автора при оформлении документов.'],
    source_lang:['Язык исходного текста.', 'Редактор использует его как исходный язык материала при переводе.'],
    title:['Название материала.', 'Читатель увидит этот заголовок после публикации.'],
    excerpt:['Короткий анонс материала.', 'Подведите читателя к теме в одном-двух предложениях.'],
    content:['Основной текст публикации.', 'Markdown позволяет оформить подзаголовки, списки и ссылки. Перед публикацией проверьте результат в предпросмотре.'],
    'health.period':['Период журнала.', 'Ограничивает выборку событий указанным интервалом.'],
    'security.password':['Подтверждение личности для изменения доступа.', 'Введите текущий пароль администратора. Подтверждение действует десять минут.'],
    percent: ['Комиссия площадки с новых продаж этого автора.', 'Пустое поле возвращает обычный тариф. Ставка 0 полностью убирает комиссию. Например, при 7,5% с продажи на 1 000 ₽ площадке причитается 75 ₽. Персональная ставка включает надбавку за сублицензию. Уже созданные заказы сохраняют свой расчёт.'],
    login: ['Имя для входа в административный кабинет.', 'У нового сотрудника должен быть отдельный свободный логин. После приглашения сотрудник сам задаст пароль.'],
    email: ['Адрес для доставки приглашения или восстановления.', 'При отправке письмом ссылка придёт на этот адрес. При личной передаче приглашения можно получить ссылку для копирования.'],
    'chat.enabled': ['Показывает чат сообщества на витрине.', 'После отключения блок чата скрывается. Для удаления переписки есть отдельная команда очистки.'],
    message_limit: ['Сколько сообщений открывать за один раз.', '30 сообщений быстрее загружаются. При выборе 50 сразу видно больше переписки. Предыдущие сообщения подгружаются при прокрутке вверх.'],
    confirm: ['Подтверждение очистки переписки.', 'Введите запрошенное подтверждение только для удаления истории чата.'],
    'health.enabled': ['Письма о сбоях и восстановлении.', 'Уведомления получают адресаты из списка. Отключение рассылки сохраняет журнал ошибок.'],
    addresses: ['Получатели уведомлений о состоянии сайта.', 'Укажите по одному почтовому адресу на строку.'],
    checkout_enabled: ['Разрешает демонстрационное оформление.', 'Покупатель сможет создать тестовый заказ. Этот переключатель управляет только демонстрационным сценарием.'],
    receipt_enabled: ['Управляет показом данных чека в тестовом оформлении.', 'Проверьте фискальные параметры терминала в настройках оплаты перед запуском реальных продаж.'],
    default_agent_fee_pct: ['Базовая комиссия для агентских продаж.', 'Применяется при отсутствии более конкретного тарифа. Для сотрудника владелец может установить персональную ставку.'],
    sublicense_extra_fee_pct: ['Надбавка к обычному тарифу сублицензии.', 'Участвует в расчёте новых заказов по сублицензии. Персональная ставка сотрудника уже является итоговой.'],
    kkt_taxation_system: ['Система налогообложения для формирования чека.', 'Выберите систему, с которой зарегистрирована касса. Значение используется при формировании новых фискальных данных.'],
    vat: ['Ставка НДС для строки расчёта.', '«Без НДС» и нулевая ставка передаются как разные значения. Выберите значение для соответствующего продавца и предмета расчёта.'],
    bank: ['Счёт для выставляемых документов.', 'Новые счета Эльбы используют выбранные реквизиты.'],
    bill_template: ['Шаблон счёта в Эльбе.', 'Можно выбрать шаблон организации или использовать шаблон по умолчанию.'],
    act_template: ['Шаблон закрывающего документа.', 'Используется для новых документов при включённом формировании закрывающих.'],
    vat_b2b_strategy: ['Порядок обработки B2B-продаж с НДС.', 'Влияет на доступность сценария и оформление новых заказов для организаций.'],
    bills: ['Режим формирования счетов.', 'Выключено — обработка остановлена. По подтверждению — требуется решение администратора. Автоматически — обработка запускается для подходящих заказов.'],
    bank_closing: ['Закрывающие документы после оплаты по счёту.', 'Выберите ручное подтверждение для проверки перед отправкой или автоматический режим для подходящих оплат.'],
    card_closing: ['Закрывающие документы для оплаты картой.', 'Режим определяет, требуется ли подтверждение администратора перед формированием документов.'],
    amount: ['Сумма возврата покупателю.', 'Частичный возврат уменьшает доступный остаток. Начисление автору корректируется по условиям исходной покупки.'],
    confirmed: ['Подтверждение финансовой операции.', 'Проверьте заказ и сумму до отправки. Повторный клик не требуется.'],
    model: ['Модель для текстовых ответов выбранного сервиса.', 'Название должно соответствовать модели, доступной вашему подключению.'],
    embedding_model: ['Модель для поиска по смыслу.', 'Используется при построении векторного представления материалов.'],
    audio_model: ['Модель распознавания файла (HTTP).', 'Используется при отправке записанного аудиофайла или как резервный вариант, если потоковый канал недоступен.'],
    audio_realtime_model: ['Модель потокового распознавания (EasyTokens Realtime).', 'Например, gpt-live-transcribe. Работает через WebSocket (24 кГц PCM16) и показывает расшифровку во время речи.'],
    daily_requests: ['Дневной лимит количества запросов.', '0 снимает ограничение по количеству. Бюджет токенов продолжает действовать отдельно.'],
    daily_tokens: ['Общий дневной бюджет токенов.', 'Если на новый ответ не хватает бюджета, генерация откладывается до следующего периода или изменения лимита.'],
    output_tokens: ['Верхняя граница длины ответа.', 'При значении 0 длину определяет провайдер с учётом возможностей модели. Дневной бюджет задаётся отдельно.'],
    docs_voice_mode: ['Что произойдёт после распознавания речи.', '«Сразу ответить» отправляет вопрос помощнику. «Вставить текст» оставляет расшифровку в поле, где её можно исправить.'],
    docs_voice: ['Запись голосового вопроса в документации.', 'При включении появляется микрофон. Текстовый ввод остаётся доступен.'],
    docs_voice_streaming: ['Потоковая расшифровка во время диктовки через EasyTokens Realtime WebSocket.', 'Текст появляется по мере произнесения, а после остановки сразу уходит в ответ или в поле ввода. При недоступности WebSocket автоматически используется обычная загрузка файла.'],
    docs: ['Ответы на вопросы в документации модуля.', 'Помощник использует доступные материалы выбранного модуля.'],
    advisor: ['Помощник по выбору модулей.', 'Покупатель сможет сформулировать задачу и получить подборку из каталога.'],
    drafts: ['Подготовка черновиков с ИИ.', 'Редактор проверяет материал и отдельно решает, публиковать ли его.'],
    writing: ['Помощь при редактировании текста.', 'Редактор может запросить подсказку или переформулировку и принять результат.'],
    translation: ['Перевод публикаций и документации.', 'Включает обработку материалов для других языковых версий.'],
    vector: ['Подбор по смыслу запроса.', 'Использует векторные представления материалов для поиска похожего содержания.'],
    api_key: ['Ключ подключения к внешнему сервису.', 'Вводите секрет только при подключении или замене ключа.'],
    forget_key: ['Удаление сохранённого ключа.', 'Запросы к сервису потребуют нового ключа.'],
    domains: ['Домены для входа по ссылке из письма.', 'Ограничение применяется к клиентскому входу по почте.'],
    client_id: ['Идентификатор приложения у провайдера.', 'Для привязанного аккаунта учитываются провайдер, приложение и постоянный ID пользователя.'],
    secret: ['Секрет приложения провайдера.', 'Используется сервером при обмене кода авторизации.'],
    auto_register: ['Регистрация покупателей через провайдера.', 'Для администраторов доступна только личная привязка из действующего кабинета.'],
    request_email: ['Запрашивать адрес у провайдера.', 'Доступность адреса зависит от предоставленных разрешений.'],
    trust_native_email: ['Доверять собственному адресу провайдера.', 'Учитывается при сопоставлении клиентских аккаунтов. Административная привязка всегда выполняется отдельно.'],
    request_phone: ['Запрашивать номер телефона.', 'Провайдер может попросить пользователя разрешить передачу номера.'],
    request_inn: ['Запрашивать ИНН при входе через Сбер.', 'Требуется соответствующий уровень разрешений приложения.'],
    sber_scope_tier: ['Набор разрешений Сбер ID.', 'Выбор должен соответствовать согласованному уровню интеграции.'],
    certificate: ['Клиентский сертификат Сбер ID.', 'Используется сервером для защищённого соединения при обмене кода.'],
    passphrase: ['Пароль контейнера сертификата.', 'Нужен для чтения загружаемого контейнера.'],
    'auth.enabled':['Доступность способа входа.', 'При отключении провайдер перестаёт принимать новые входы через сайт. Пароль администратора остаётся доступен.'],
    slug: ['Адрес страницы или раздела.', 'Этот фрагмент входит в ссылки. При его изменении проверьте ранее размещённые ссылки.'],
    published: ['Доступность раздела посетителям.', 'Сохранённый опубликованный раздел можно показывать в навигации.'],
    show_in_menu: ['Видимость в навигации.', 'После сохранения опубликованный раздел появится среди пунктов каталога.'],
    logo_size: ['Размер знака в шапке.', 'Настройка меняет отображаемый размер логотипа.'],
    radius: ['Скругление элементов интерфейса.', 'Выбранный размер применяется к элементам, использующим токены темы.'],
    seasonal: ['Сезонное оформление.', 'Для сезонных вариантов задайте даты начала и окончания.'],
    sort_order: ['Порядок отображения.', 'Меньшие значения выводятся раньше.'],
    position: ['Позиция в списке.', 'Меняет очередность разделов после сохранения.'],
    'card-video':['Видео среди кадров карточки.', 'Автоматический режим запускает поддерживаемое видео без звука. При ручном запуске посетитель нажимает кнопку воспроизведения. В выключенном режиме видео исключается из превью.'],
    'card-previews':['Дополнительные кадры каталога.', 'На устройствах с указателем посетитель может посмотреть скриншоты модуля при наведении.'],
    'menu-item':['Видимость и название ссылки.', 'У посетителя появится ссылка, если включены и пункт меню, и соответствующая страница.'],
    'page-item':['Доступность страницы или её блока.', 'Измените видимость и сохраните настройки витрины. Обязательные блоки помечены в форме.'],
  };
  const sections = {
    '/admin':'Сводка работы площадки и заявки, ожидающие решения.',
    '/admin/health':'Журнал ответов с ошибкой. Откройте событие, чтобы увидеть время, страницу и доступные технические сведения.',
    '/admin/media':'Загрузка и обработка изображений для публикаций.',
    '/admin/ai':'Выбор ИИ для перевода и блога, подключения, голосовые вопросы и общий бюджет.',
    '/admin/presentation':'Видимость страниц, порядок меню и поведение превью в каталоге.',
    '/admin/brand':'Предпросмотр палитры, логотипа и сезонного оформления.',
    '/admin/forum':'Разделы форума и управление обсуждениями.',
    '/admin/chat':'Размещение чата, размер истории и очистка сообщений.',
    '/admin/messages':'Переписка посетителей с администрацией.',
    '/admin/payments':'Доступность оплаты и состояние фискализации заказов.',
    '/admin/elba':'Подключение организации, счета и закрывающие документы.',
    '/admin/blog':'Черновики, редактирование и публикация статей.',
    '/admin/modules':'Карточки модулей текущего администратора.',
    '/admin/alternatives':'Подбор замен для снятых с продажи модулей.',
    '/admin/categories':'Разделы каталога и их видимость в меню.',
    '/admin/news':'Черновики и публикация новостей площадки.',
    '/admin/authors/applications':'Проверка заявок пользователей, желающих публиковать модули.',
    '/admin/esignature/settings':'Реквизиты авторов и работа с подписанными документами.',
    '/admin/auth':'Подключение провайдеров входа для сайта.',
    '/admin/security':'Личная привязка соцсетей и ключей. Владелец также управляет сотрудниками и их персональными комиссиями.',
  };
  const actions = {
    'Очистить весь чат':['Удаляет историю чата сообщества.', 'Для временного скрытия чата используйте переключатель видимости. Очистка удаляет сами сообщения.'],
    'Привязать':['Подключает личный способ входа.', 'После выбора аккаунта у провайдера подтвердите его привязку. Следующий вход через этот аккаунт откроет ваш административный кабинет.'],
    'Отвязать':['Отключает этот способ входа.', 'Остальные сеансы этой учётной записи завершатся. Для повторного подключения подтвердите свою личность.'],
    'Получить ссылку':['Создаёт одноразовую ссылку для сотрудника.', 'Передайте её сотруднику лично. По ссылке он сможет задать свой пароль.'],
    'Отозвать ссылку и код':['Отменяет выданный доступ для первичной настройки.', 'Сотруднику потребуется новая ссылка или новый код.'],
    'Отправить возврат':['Передаёт запрос на возврат.', 'Проверьте заказ и сумму. Результат операции поступит от платёжного провайдера.'],
    'Применить к сайту':['Сохраняет выбранное оформление.', 'После сохранения посетители увидят новую тему. Для проверки внешнего вида используйте предпросмотр.'],
    'Снять с публикации':['Убирает материал из публичного раздела.', 'Текст останется доступен редактору. Его можно изменить и опубликовать снова.'],
    'Отправить тестовое письмо сохранённым получателям':['Проверяет рассылку уведомлений.', 'Письмо отправляется адресатам из сохранённых настроек мониторинга.'],
  };
  const host = document.querySelector('main') || document.body;
  const panel = document.createElement('div');
  panel.className = 'staff-help-panel';
  panel.id = 'staff-help-panel';
  panel.setAttribute('popover','manual');
  document.body.append(panel);
  const title = document.createElement('strong'), body = document.createElement('p'), detail = document.createElement('p');
  panel.append(title,body,detail);
  let current, pinned = false, timer;
  const entries = new WeakMap();
  function position() {
    if (!current) return;
    if (!current.isConnected || !current.getClientRects().length) { close(); return; }
    const a=current.getBoundingClientRect(), box=panel.getBoundingClientRect();
    panel.style.left=Math.max(8,Math.min(a.left+(a.width-box.width)/2,document.documentElement.clientWidth-box.width-8))+'px';
    // Prefer the space above a caption so the field stays readable.
    const above=a.top>=box.height+14 || a.top>innerHeight-a.bottom && a.bottom+box.height+14>innerHeight;
    const top=above ? a.top-box.height-6 : a.bottom+6;
    panel.style.top=Math.max(8,Math.min(innerHeight-box.height-8,top))+'px';
  }
  function close() {
    clearTimeout(timer);
    if (!current) return;
    current.setAttribute('aria-expanded','false');
    current.removeAttribute('aria-describedby');
    panel.hidePopover();
    current=null; pinned=false;
  }
  function open(button,full=false) {
    clearTimeout(timer);
    if (pinned && !full) return;
    close();
    const [label,short,long,control]=entries.get(button);
    current=button; pinned=full;
    title.textContent=label; body.textContent=short;
    panel.scrollTop=0;
    detail.textContent=long;
    if (full && control.tagName==='SELECT' && !control.multiple) {
      const selected=control.selectedOptions[0];
      if (selected) detail.append(' Сейчас выбрано: '+selected.textContent.trim()+'.');
    }
    detail.hidden=!full || !detail.textContent;
    button.setAttribute('aria-expanded','true');button.setAttribute('aria-describedby',panel.id);
    panel.setAttribute('role','tooltip');
    panel.showPopover();position();
  }
  function decorate() {
    if (current && !current.isConnected) close();
    const path=location.pathname.replace(/^\/admin\/?/,'').replace(/\/$/,'');
    const page=path.split('/')[0];
    const palette=host.querySelector('.preset-choice')?.closest('fieldset')?.querySelector('legend');
    if (palette && !palette.dataset.hasHelp) {
      addHelp(palette,palette,palette.textContent.trim(),...hints['brand.preset'],'staff-help-label');
    }
    for (const control of host.querySelectorAll('form input:not([type=hidden]),form select,form textarea')) {
      if (control.hidden || control.id === 'post-title' || control.closest('.preset-choice,[hidden],.sr-only')) continue;
      if (control.dataset.hasHelp || control.closest('dialog,[role=search]') || control.type==='submit') continue;
      const label=control.labels?.[0];
      if (label?.matches('[hidden],.sr-only') || (!label && !control.hasAttribute('aria-label'))) continue;
      const copy=label?.cloneNode(true) || document.createElement('span');
      for(const field of copy.querySelectorAll('input,select,textarea,button,svg'))field.remove();
      const name=(control.getAttribute('aria-label')||copy.textContent).trim();
      if (!name) continue;
      const key=control.name || (control.hasAttribute('data-card-video')?'card-video':control.hasAttribute('data-card-previews')?'card-previews':control.closest('[data-items=menu]')?'menu-item':control.closest('[data-items]')?'page-item':control.id);
      const inline=control.getAttribute('aria-describedby')?.split(/\s+/).map(id=>document.getElementById(id)?.textContent?.trim()).filter(Boolean).join(' ');
      const entry=hints[path+'.'+key] || hints[page+'.'+key] || (Object.hasOwn(hints,key) ? hints[key] : null);
      const short=entry?.[0] || inline || control.title || '';
      const long=entry?.[1];
      if (!short && !long) continue;
      addHelp(label || control,control,name,short || long,long === short ? '' : (long || ''),'staff-help-field');
    }
    for (const link of host.querySelectorAll('nav[aria-label="Управление площадкой"] a[href]')) {
      const description=sections[link.getAttribute('href')];
      if (description && !link.dataset.hasHelp) addHelp(link,link,link.textContent.trim(),'Открыть раздел «'+link.textContent.trim()+'».',description,'staff-help-inline');
    }
    for (const action of host.querySelectorAll('form button:not([type=button])')) {
      const name=action.textContent.trim(), copy=actions[name];
      if (copy && !action.dataset.hasHelp) addHelp(action,action,name,...copy,'staff-help-inline');
    }
  }
  let generatedId = 0;
  function addHelp(anchor,control,name,short,long,layout) {
    const button=document.createElement('button');
    button.type='button';button.className='staff-help-trigger';
    const icon=document.createElementNS('http://www.w3.org/2000/svg','svg');
    icon.setAttribute('viewBox','0 0 20 20');
    icon.setAttribute('aria-hidden','true');
    const path=document.createElementNS(icon.namespaceURI,'path');
    path.setAttribute('d','M18 10a8 8 0 1 1-16 0 8 8 0 1 1 16 0 M7.7 7.6a2.35 2.15 0 1 1 3.6 1.83Q10 10.1 10 11.35 M10 14h.01');
    icon.append(path);button.append(icon);
    button.setAttribute('aria-label','Справка: '+name);
    button.setAttribute('aria-expanded','false');button.setAttribute('aria-controls',panel.id);
    entries.set(button,[name,short,long,control]);
    const wrapper = document.createElement('span');
    const stacked = layout === 'staff-help-field' && anchor.tagName === 'LABEL'
      && anchor.contains(control) && anchor.lastElementChild === control
      && control.parentElement === anchor && !['checkbox', 'radio'].includes(control.type);
    if (anchor.tagName==='LEGEND') {
      anchor.append(button);
    } else if (anchor.hasAttribute('data-id')) {
      // The presentation editor serializes direct child rows when saving.
      anchor.after(button);
    } else if (stacked) {
      const field = document.createElement('div');
      field.className = 'staff-help-stacked';
      wrapper.className = 'staff-help-label';
      anchor.before(field);
      field.append(wrapper);
      wrapper.append(anchor, button);
      if (!control.id) {
        while (document.getElementById('staff-help-input-' + (++generatedId))) {}
        control.id='staff-help-input-' + generatedId;
      }
      anchor.htmlFor = control.id;
      field.append(control);
    } else {
      wrapper.className = layout === 'staff-help-field' && anchor.tagName === 'LABEL' && (!anchor.contains(control) || ['radio','checkbox'].includes(control.type))
        ? 'staff-help-label' : layout;
      anchor.before(wrapper);
      wrapper.append(anchor, button);
    }
    control.dataset.hasHelp='1';
      button.addEventListener('pointerenter',e=>{if(e.pointerType==='mouse')open(button);});
      button.addEventListener('focus',()=>{if(button.matches(':focus-visible'))open(button);});
      button.addEventListener('click',()=>pinned && current===button?close():open(button,true));
      const later=()=>{if(current===button && !pinned)timer=setTimeout(close,180);};
      button.addEventListener('pointerleave',later);button.addEventListener('blur',later);
  }
  if (typeof panel.showPopover!=='function') { panel.remove();return; }
  if (document.readyState !== 'complete') {
    document.addEventListener('DOMContentLoaded',decorate,{once:true});
  } else decorate();
  document.addEventListener('htmx:after:settle',decorate);
  document.addEventListener('focusin',e=>{if(current && !panel.contains(e.target) && current!==e.target)close();});
  panel.addEventListener('pointerenter',()=>clearTimeout(timer));
  panel.addEventListener('pointerleave',()=>{if(!pinned)close();});
  document.addEventListener('pointerdown',e=>{if(current && !panel.contains(e.target) && !e.target.closest('.staff-help-trigger'))close();});
  document.addEventListener('keydown',e=>{if(e.key==='Escape')close();});
  let frame;
  function follow(e) {
    if (!current || frame || e.target===panel) return;
    frame=requestAnimationFrame(()=>{
      frame=0;
      if (!current) return;
      const rect=current.getBoundingClientRect();
      if (rect.bottom<=0 || rect.top>=innerHeight || rect.right<=0 || rect.left>=innerWidth) close();
      else position();
    });
  }
  window.addEventListener('resize',follow);
  document.addEventListener('scroll',follow,true);
})();
