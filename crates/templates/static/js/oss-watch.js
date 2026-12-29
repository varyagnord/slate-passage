(() => {
  const root = document.querySelector("[data-oss-curator-root]");
  if (!root || root.dataset.watchInit) return;
  root.dataset.watchInit = "1";
  const nav = root.querySelector(".ow-nav"),
    panel = root.querySelector(".ow"),
    status = panel.firstElementChild,
    body = panel.lastElementChild;
  const endpoint = "/admin/oss-curator/watch";
  const modes = {
    manual: "Только вручную",
    watch: "Следить за версиями",
    prepare: "Подготовить пакет",
    review: "Проверить и предложить",
    auto: "Автовыпуск с ограничениями",
    off: "Отключить",
  };
  const contacts = {
    draft: "Черновик",
    queued: "В очереди",
    sending: "Отправляем",
    uncertain: "Проверьте доставку",
    sent: "Отправлено",
  };
  let page = 0,
    view = "pick",
    dirty = false,
    busy = false,
    seq = 0,
    selected = "",
    query = "";
  function el(tag, text, cls) {
    const n = document.createElement(tag);
    if (text != null) n.textContent = text;
    if (cls) n.className = cls;
    return n;
  }
  function link(label, url) {
    const a = el("a", label + " ↗");
    a.href = url;
    a.target = "_blank";
    a.rel = "noopener noreferrer";
    return a;
  }
  function button(label, fn, primary = false) {
    const b = el("button", label, primary ? "primary-button" : "ow-btn");
    b.type = "button";
    b.onclick = fn;
    return b;
  }
  function group(parent, label, desc) {
    const box = el("section");
    box.append(el("h3", label));
    if (desc) box.append(el("p", desc));
    const grid = el("div", null, "ow-grid");
    box.append(grid);
    parent.append(box);
    return grid;
  }
  function field(box, data, key, label, options, full = false) {
    const l = el("label", null, full ? "ow-full" : "");
    const v = data[key],
      input = el(
        options ? "select" : typeof v === "string" ? "textarea" : "input",
      );
    const title = el("span", label);
    if (options)
      for (const [val, name] of Object.entries(options))
        input.add(new Option(name, val));
    if (typeof v === "boolean") {
      input.type = "checkbox";
      input.checked = v;
      l.classList.add("ow-switch");
      l.append(input, title);
    } else {
      if (typeof v === "number") {
        input.type = "number";
        input.min = { trust: 3, warmup: 0 }[key] ?? 1;
        input.max =
          {
            warmup: 100,
            interval: 168,
            trust: 100,
            daily: 20,
            limit: 32,
            expanded: 250,
          }[key] || 2160;
      }
      if (input.tagName === "TEXTAREA") input.rows = key === "message" ? 5 : 3;
      input.value = v;
      input.required = !["message", "blocked"].includes(key);
      l.append(title, input);
    }
    input.oninput = () => {
      dirty = true;
      data[key] =
        typeof v === "boolean"
          ? input.checked
          : typeof v === "number"
            ? input.valueAsNumber
            : input.value;
    };
    box.append(l);
    return input;
  }
  function valid() {
    for (const input of body.querySelectorAll("input,textarea,select"))
      if (!input.reportValidity()) return false;
    return true;
  }
  function settings(d) {
    const s = { ...d.settings };
    const o = { ...d.outreach },
      flags = { resume: false };
    let g = group(
      body,
      "Как работать с новыми версиями",
      "Для каждого модуля можно выбрать свой режим. Общая пауза останавливает все новые задания.",
    );
    field(g, s, "mode", "По умолчанию", modes);
    field(g, s, "trust", "Успешных выпусков до автовыпуска");
    field(g, s, "paused", "Приостановить проверки и отправку");
    field(g, s, "notify", "Сообщать подписчикам о выпуске");
    body.append(
      el(
        "p",
        "Автовыпуск доступен только для доверенных проектов с согласием автора. После одобрения на стенде допускаются лишь исправления переводов JSON в малых версиях. Исключены платежи и авторизация.",
      ),
    );
    g = group(
      body,
      "Частота проверок",
      "Укажите интервалы в часах от частых к редким. Если автор подключил уведомления, проверяем сразу после сигнала.",
    );
    for (const [k, l] of Object.entries({
      active: "Активность за неделю",
      hours: "За три месяца",
      quiet: "За два года",
      dormant: "Более двух лет назад",
      control: "Контроль после подключения уведомлений",
    }))
      field(g, s, k, l);
    g = group(
      body,
      "Работа с авторами",
      "Пауза и общий лимит действуют для обоих способов отправки. Шаблон для подключённых авторов поддерживает {module}, {version} и {url}.",
    );
    field(g, s, "contact", "Общий режим", {
      off: "Не связываться",
      draft: "Только черновик",
      review: "После моего подтверждения",
      auto: "По правилам ниже",
    });
    const setup = el("details", null, "ow-full");
    setup.append(
      el("summary", "Подключение GitHub и GitLab"),
      el(
        "p",
        "Чтение публичных проектов работает без ключа. Для повышенных лимитов задайте на сервере OSS_GITHUB_READ_TOKEN или OSS_GITLAB_READ_TOKEN.",
      ),
      el(
        "p",
        "Пишем от служебного аккаунта. Подключать приложение в проекте автора не требуется. Ключ хранится только на сервере.",
      ),
      el(
        "p",
        "Для мгновенных проверок задайте OSS_WATCH_SIGNING_KEY длиной от 32 байт. Адрес и ключ каждого проекта появятся в разделе «Подключение и история».",
      ),
    );
    g.append(setup);
    field(g, s, "daily", "Максимум за 24 часа");
    field(g, s, "message", "Для авторов, разрешивших контакт", null, true);
    g = group(
      body,
      "Первый контакт в GitHub",
      d.services.machine
        ? "Отправитель @" + d.services.machine
        : "Служебный аккаунт не подключён. Можно готовить отчёты без отправки.",
    );
    field(g, o, "mode", "При сбое на RED", {
      off: "Не готовить отчёты",
      review: "Сначала показать мне",
      auto: "После повторного сбоя",
    });
    field(g, o, "warmup", "Сколько первых отчётов согласовать");
    g.append(
      el(
        "p",
        "Автоотправка требует общего режима «По правилам ниже». Один отчёт на проект. При наличии правил участия автоматическая отправка останавливается.",
        "ow-full",
      ),
    );
    field(g, o, "language", "Язык отчёта", {
      auto: "По описанию проекта",
      en: "Английский",
      ru: "Русский",
    });
    field(g, o, "ai", "Предлагать вступление с ИИ");
    field(g, o, "prompt", "Задание для черновика", null, true);
    g.append(
      el(
        "p",
        "Перед отправкой без согласования используем проверенный шаблон. Версии и этап проверки всегда берём из отчёта RED.",
        "ow-full",
      ),
    );
    const names = field(
      g,
      o,
      "blocked",
      "Не писать этим владельцам GitHub",
      null,
      true,
    );
    names.placeholder = "Логины без @ через пробел или с новой строки";
    field(g, o, "track", "Следить за ответами");
    field(g, o, "interval", "Интервал проверки, ч");
    field(g, o, "telegram", "Telegram");
    field(g, o, "push", "Уведомления в браузере");
    if (!d.telegram_ready)
      g.append(
        link("Подключить Telegram для модерации", "/seller/notifications"),
      );
    if (!d.push_ready)
      g.append(
        link("Включить уведомления браузера", "/admin/announcements#pwa-push"),
      );
    field(g, o, "stop", "При жалобе остановить все отправки", null, true);
    if (d.halted)
      field(
        g,
        flags,
        "resume",
        "Возобновить отправку после разбора жалобы",
        null,
        true,
      );

    g = group(
      body,
      "Проверка архива",
      "Большие файлы потребуют ручного разбора. ИИ получает только название, пути изменённых файлов и список новых зависимостей.",
    );
    field(g, s, "limit", "Архив, МБ");
    field(g, s, "expanded", "После распаковки, МБ");
    field(g, s, "ai", "Готовить обзор изменений с ИИ", null, true);
    field(g, s, "prompt", "Задание для обзора", null, true);
    body.append(
      button(
        "Сохранить настройки",
        () => {
          if (!valid()) return;
          if (
            s.active > s.hours ||
            s.hours > s.quiet ||
            s.quiet > s.dormant ||
            s.limit > s.expanded
          )
            return notice("Проверьте порядок интервалов и размеры архива.");
          if (s.message.trim().length < 20)
            return notice("Напишите обращение длиной от 20 символов.");
          post(
            {
              action: "settings",
              revision: d.revision,
              settings: s,
              outreach: o,
              resume: flags.resume,
            },
            "Настройки сохранены",
          );
        },
        true,
      ),
    );
  }
  function notice(msg) {
    status.textContent = msg;
    status.scrollIntoView({ block: "nearest" });
  }
  async function post(data, msg, apply) {
    if (busy) return;
    busy = true;
    body.inert = true;
    status.textContent = "Сохраняем…";
    try {
      const res = await fetch(endpoint, {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Accept: "application/json",
        },
        body: JSON.stringify(data),
        signal: AbortSignal.timeout(120000),
      });
      if (!res.ok || res.redirected)
        throw Error(
          res.status === 409
            ? "Данные изменились. Обновите список и проверьте версию."
            : res.status === 428
              ? "Подтвердите вход в разделе «Безопасность»."
              : "Не удалось выполнить действие. Проверьте права, параметры и статус модуля.",
        );
      const result = await res.json();
      if (apply) {
        status.textContent = msg;
        apply(result);
        return;
      }
      if (result.key) {
        status.textContent = "";
        try {
          await navigator.clipboard.writeText(result.key);
          notice(
            "Ключ скопирован. Передайте его владельцу по защищённому каналу.",
          );
        } catch {
          notice(
            "Нет доступа к буферу обмена. Разрешите копирование в браузере.",
          );
        }
      } else {
        dirty = false;
        await load(msg);
      }
    } catch (e) {
      notice(
        e.name === "Error"
          ? e.message
          : "Связь прервалась. Проверьте результат перед повтором.",
      );
    } finally {
      busy = false;
      body.inert = false;
    }
  }
  function details(parent, d, r) {
    const box = el("div", null, "ow-detail");
    const opts = {
      mode: r.mode,
      message: r.message,
      consent: r.consent,
      refused: r.refused,
      trusted: r.trusted,
    };
    function act(action, change) {
      if (action !== "save" && action !== "send" && action !== "key" && dirty)
        return notice("Сначала сохраните изменения модуля.");
      if (!valid()) return;
      if (
        action === "send" &&
        (!opts.consent || opts.refused || !opts.message.trim())
      )
        return notice("Нужно согласие автора и текст обращения.");
      if (
        action === "send" &&
        !confirm(
          "Опубликовать обращение в репозитории? Оно будет доступно всем.",
        )
      )
        return;
      if (
        action === "publish" &&
        !confirm("Выпустить проверенную версию для всех пользователей?")
      )
        return;
      if (
        action === "skip" &&
        !confirm("Пропустить эту версию и отменить её проверку?")
      )
        return;
      if (
        action === "approve" &&
        !confirm(
          "Подтвердить результаты стенда? В автоматическом режиме это может разрешить выпуск.",
        )
      )
        return;
      if (
        (view === "updates" && !r.custom) ||
        (action === "save" && opts.message === r.template)
      )
        opts.message = "";
      post(
        { action, id: r.id, revision: r.revision, change, ...opts },
        {
          approve: "Испытания одобрены",
          retry: "Повторная проверка в очереди",
          publish: "Версия опубликована",
          skip: "Версия пропущена",
          send: "Обращение в очереди",
          save: "Изменения сохранены",
        }[action] || "Проверка в очереди",
      );
    }
    const meta = el("div", null, "ow-actions");
    meta.append(
      link("Карточка", "/module/" + encodeURIComponent(r.slug) + "#oss-report"),
    );
    if (/^https:\/\/(github|gitlab)\.com\//.test(r.repo)) {
      meta.append(link("Исходники", r.repo));
      if (r.issue)
        meta.append(
          link(
            "Обращение №" + r.issue,
            r.repo +
              (r.provider === "github" ? "/issues/" : "/-/issues/") +
              r.issue,
          ),
        );
    }
    box.append(meta);
    if (r.blocked) {
      box.append(
        el(
          "p",
          "Проверки приостановлены. Проверьте заявку автора, источник и статус продавца.",
        ),
      );
      parent.append(box);
      return;
    }
    if (view === "authors") {
      const g = group(
        box,
        r.author || "Владелец проекта",
        r.refused
          ? "Автор отказался от контакта"
          : r.issue
            ? "Ответов: " +
              r.replies +
              (r.issue_state === "closed" ? " · Закрыто" : "")
            : r.issues
              ? "Обращения доступны в репозитории."
              : "Обращения недоступны или источник ещё не проверен.",
      );
      if (r.rules?.length)
        g.append(
          el(
            "p",
            "Перед отправкой прочитайте правила: " + r.rules.join(", "),
            "ow-full",
          ),
        );
      const base = { id: r.id, revision: r.revision };
      if (r.sent_report || r.first) {
        const report = el("section", null, "ow-full");
        report.append(
          el(
            "h3",
            r.sent_report ? "Отчёт RED · журнал" : "Первый контакт · отчёт RED",
          ),
        );
        const preview = el("div", r.sent_report || r.first.body, "ow-report");
        report.append(preview);
        if (
          !r.sent_report &&
          r.contact === "draft" &&
          !r.refused &&
          !d.halted &&
          d.services.machine &&
          d.services.github &&
          !d.settings.paused &&
          ["auto", "review"].includes(d.settings.contact) &&
          d.outreach.mode !== "off"
        ) {
          report.append(
            button(
              "Подтвердить публикацию отчёта",
              () => {
                if (dirty) return notice("Сначала сохраните изменения.");
                if (
                  confirm(
                    "Опубликовать этот отчёт от @" +
                      d.services.machine +
                      " в " +
                      r.repo +
                      "?",
                  )
                )
                  post({ ...base, action: "first" }, "Отчёт в очереди");
              },
              true,
            ),
          );
        }
        g.append(report);
      } else if (r.provider === "github" && !r.issue && !r.refused) {
        g.append(
          el(
            "p",
            "Нет подтверждённого сбоя для первого обращения. Проверьте правила проекта перед обсуждением.",
            "ow-full",
          ),
        );
        if (r.discussions)
          g.append(link("Обсуждения проекта", r.repo + "/discussions"));
      }
      if (r.issue && r.provider === "github")
        g.append(
          link("Открыть переписку №" + r.issue, r.repo + "/issues/" + r.issue),
        );
      if (r.contact === "uncertain") {
        const num = field(
          g,
          { issue: 1 },
          "issue",
          "Номер обращения в репозитории",
        );
        num.removeAttribute("max");
        num.value = "";
        num.min = 1;
        num.required = false;
        num.oninput = null;
        g.append(
          button("Проверить отправку", () => {
            if (num.value && num.reportValidity())
              post(
                { ...base, action: "resolve", issue: num.valueAsNumber },
                "Обращение найдено",
              );
          }),
          button("Вернуть в черновики", () => {
            if (
              confirm(
                "Проверили репозиторий и убедились, что обращения нет? Разрешение на отправку будет снято.",
              )
            )
              act("reset");
          }),
        );
      }
      if (r.issue && r.replies && !r.refused) {
        const prepare = button(
          "Подготовить инструкцию по ответам автора",
          () => {
            if (dirty) return notice("Сначала сохраните изменения.");
            post(
              { ...base, action: "feedback" },
              "Проверьте текст перед сохранением.",
              (res) => {
                prepare.remove();
                const guide = field(
                  g,
                  { message: res.text },
                  "message",
                  "Черновик инструкции · Markdown",
                  null,
                  true,
                );
                guide.rows = 9;
                dirty = true;
                g.append(
                  button("Сохранить в документации без публикации", () =>
                    post(
                      { ...base, action: "docs", message: guide.value },
                      "Черновик сохранён в документации модуля",
                    ),
                  ),
                );
              },
            );
          },
        );
        g.append(prepare);
      }
      if (
        d.settings.contact !== "off" &&
        !r.issue &&
        r.contact !== "uncertain"
      ) {
        const letter = field(
          g,
          opts,
          "message",
          "Сообщение при согласии автора",
          null,
          true,
        );
        const lang = field(g, { lang: "en" }, "lang", "Язык обращения", {
          ru: "Русский",
          en: "Английский",
          de: "Немецкий",
          es: "Испанский",
          fr: "Французский",
          uk: "Украинский",
          kk: "Казахский",
          be: "Белорусский",
          uz: "Узбекский",
          az: "Азербайджанский",
          hy: "Армянский",
          ka: "Грузинский",
          ro: "Румынский (Молдова)",
          sr: "Сербский",
        });
        lang.oninput = null;
        g.append(
          button("Перевести черновик", () =>
            post(
              {
                ...base,
                action: "translate",
                locale: lang.value,
                message: letter.value,
              },
              "Проверьте перевод перед сохранением.",
              (res) => {
                letter.value = opts.message = res.text;
                dirty = true;
                letter.focus();
              },
            ),
          ),
          button("Вернуть шаблон", () => {
            letter.value = r.template;
            opts.message = r.template;
            dirty = true;
            letter.focus();
          }),
        );
      }
      const yes = field(g, opts, "consent", "Автор разрешил обращение");
      const no = field(g, opts, "refused", "Больше не связываться");
      no.onchange = () => {
        if (no.checked) yes.checked = opts.consent = false;
      };
      yes.onchange = () => {
        if (yes.checked) no.checked = opts.refused = false;
      };
      const actions = el("div", null, "ow-actions");
      actions.append(button("Сохранить", () => act("save"), true));
      if (
        d.services[r.provider] &&
        ["review", "auto"].includes(d.settings.contact) &&
        r.contact === "draft" &&
        r.issues &&
        !d.settings.paused
      )
        actions.append(button("Отправить автору", () => act("send")));
      box.append(actions);
    } else {
      box.append(
        el(
          "p",
          "Последняя проверка · " +
            (r.checked || "ещё не было") +
            "   /   Следующая · " +
            (d.settings.paused ||
            ["off", "manual"].includes(
              r.mode === "inherit" ? d.settings.mode : r.mode,
            )
              ? "без расписания"
              : r.next) +
            " МСК",
        ),
      );
      const actions = el("div", null, "ow-actions");
      if (
        !r.pending &&
        !d.settings.paused &&
        (r.mode === "inherit" ? d.settings.mode : r.mode) !== "off"
      )
        actions.append(
          button("Проверить сейчас", () => act("check"), true),
          button("Подготовить на стенде", () => act("prepare")),
        );
      actions.append(link("Лаборатория", "/seller/lab"));
      if (["pause", "off"].includes(r.policy))
        box.append(
          el(
            "p",
            "Испытания отключены в правилах лаборатории. Выпуск недоступен.",
            "ow-note",
          ),
        );
      box.append(actions);
      for (const u of r.updates || []) {
        const report = u.report || {};
        const g = group(
          box,
          "Версия " +
            u.version +
            " · " +
            (u.ready
              ? "Готова к выпуску"
              : {
                  published: "Выпущена",
                  skipped: "Пропущена",
                  review: "Нужен разбор",
                  lab:
                    {
                      queued: "В очереди",
                      running: "На стенде",
                      review: "Проверьте снимки",
                      failed: "Проверка не пройдена",
                      approved: "Сверяем условия выпуска",
                    }[u.phase] || "На проверке",
                }[u.state] || "Найдена"),
          "Изменено файлов: " +
            (report.changed || 0) +
            " · Снимков: " +
            u.screens,
        );
        if (report.summary) g.append(el("p", report.summary, "ow-full"));
        if (report.dependencies?.length)
          g.append(
            el(
              "p",
              "Зависимости: " + report.dependencies.join(", "),
              "ow-full",
            ),
          );
        if (report.added?.length)
          g.append(
            el("p", "Новые зависимости: " + report.added.join(", "), "ow-full"),
          );
        for (const [cms, php, scenario, passed] of u.tests || [])
          g.append(
            el(
              "span",
              "OpenCart " +
                cms +
                " · PHP " +
                php +
                " · " +
                (scenario === "upgrade" ? "Обновление" : "Установка") +
                " · " +
                (passed === "true" ? "Пройдено" : "Проверить"),
            ),
          );
        const log = el("details", null, "ow-full");
        log.append(
          el("summary", "Состав версии"),
          el("code", u.sha),
          el("pre", (report.paths || []).join("\n")),
        );
        g.append(log);
        if (u.shots?.length) {
          const shots = el("div", null, "ow-actions ow-full");
          u.shots.forEach((name, i) =>
            shots.append(
              link(
                "Снимок " + (i + 1),
                "/seller/lab/" +
                  u.candidate +
                  "/screen/" +
                  encodeURIComponent(name),
              ),
            ),
          );
          g.append(shots);
        }
        if (
          u.state === "lab" &&
          u.phase === "review" &&
          u.lab &&
          u.screens &&
          !d.settings.paused
        )
          g.append(
            button("Одобрить проверку", () => act("approve", u.id), true),
          );
        if (u.state === "lab" && u.phase === "failed" && !d.settings.paused)
          g.append(button("Повторить испытание", () => act("retry", u.id)));
        if (u.state === "lab" && u.phase === "approved" && !u.ready)
          g.append(
            el(
              "p",
              "Выпуск приостановлен. Обновите сведения об источнике и сверьте правила лаборатории.",
              "ow-full",
            ),
          );
        if (u.ready)
          g.append(
            button(
              "Опубликовать " + u.version,
              () => act("publish", u.id),
              true,
            ),
          );
        if (["review", "lab", "found"].includes(u.state))
          g.append(button("Пропустить версию", () => act("skip", u.id)));
      }
      const g = group(
        box,
        "Правила модуля",
        "Успешных выпусков: " + r.accepted + " · Подписчиков: " + r.watchers,
      );
      field(g, opts, "mode", "Проверки", {
        inherit: "Общие настройки",
        ...modes,
      });
      field(g, opts, "trusted", "Доверенный проект");
      if (!r.consent)
        g.append(
          el(
            "p",
            "Для автовыпуска потребуется согласие автора. Отметьте его в разделе «Авторы».",
            "ow-full",
          ),
        );
      box.append(button("Сохранить правила", () => act("save")));
      const more = el("details");
      more.append(
        el("summary", "Подключение и история"),
        link(
          "Значок совместимости",
          "/module/" + encodeURIComponent(r.slug) + "/compatibility.avif",
        ),
      );
      more.append(
        button("Скопировать значок для README", async () => {
          const url = location.origin + "/module/" + encodeURIComponent(r.slug);
          try {
            await navigator.clipboard.writeText(
              "[![OpenCart " +
                r.version +
                "](" +
                url +
                "/compatibility.avif)](" +
                url +
                "#oss-report)",
            );
            notice("Ссылка на значок скопирована");
          } catch {
            notice("Разрешите копирование в браузере.");
          }
        }),
      );
      if (d.services.hook) {
        more.append(
          el("p", "Адрес для уведомлений о выпуске"),
          el("code", location.origin + "/webhooks/oss/" + r.id),
          button("Скопировать ключ", () => act("key")),
        );
      } else
        more.append(
          el(
            "p",
            "Мгновенные уведомления не подключены. Доступна проверка по расписанию.",
          ),
        );
      for (const event of r.events || []) more.append(el("p", event));
      box.append(more);
    }
    parent.append(box);
  }
  function draw(d) {
    body.replaceChildren();
    const top = el("div", null, "ow-top");
    top.append(
      el(
        "h2",
        {
          updates: "Версии модулей",
          authors: "Связь с авторами",
          settings: "Правила обновлений",
        }[view],
      ),
      button("Обновить", () => {
        if (leave()) load();
      }),
    );
    body.append(top);
    if (view === "updates")
      body.append(
        el(
          "p",
          d.lab_seen
            ? "Последняя связь со стендом · " + d.lab_seen + " МСК"
            : "Стенд пока не выходил на связь. Публикация без испытаний недоступна.",
        ),
      );
    if (d.settings.paused)
      body.append(el("p", "Включена общая пауза", "ow-note"));
    if (view === "settings") {
      settings(d);
      return;
    }
    if (view === "authors") {
      const stats = d.stats;
      body.append(
        el(
          "p",
          "Отправлено " +
            stats.sent +
            " · За сутки " +
            stats.today +
            " из " +
            d.settings.daily +
            " · Ответили " +
            stats.answered +
            " · Закрыто " +
            stats.closed +
            " · Первых отчётов " +
            stats.first,
        ),
      );
      if (d.halted)
        body.append(
          el(
            "strong",
            "Отправка остановлена после жалобы. Проверьте историю и настройки.",
          ),
        );
    }
    if (view === "authors")
      body.append(
        el(
          "p",
          (d.services.app ? "GitHub App · " : "") +
            "Отправка · GitHub " +
            (d.services.github ? "подключён" : "отключён") +
            " · GitLab " +
            (d.services.gitlab ? "подключён" : "отключён") +
            ". Первый контакт · " +
            (d.services.machine
              ? "@" + d.services.machine
              : "только черновики"),
        ),
      );
    if (page || d.rows.length === 40) {
      const pages = el("div", null, "ow-actions");
      function turn(step) {
        if (leave()) {
          page += step;
          query = "";
          selected = "";
          load();
        }
      }
      if (page) pages.append(button("← Назад", () => turn(-1)));
      pages.append(el("span", "Страница " + (page + 1)));
      if (d.rows.length === 40) pages.append(button("Дальше →", () => turn(1)));
      body.append(pages);
      if (!d.rows.length) {
        body.append(el("p", "Это конец списка."));
        return;
      }
    }
    if (!d.rows.length) {
      const empty = el("section", null, "ow-empty");
      empty.append(
        el(
          "h3",
          view === "authors"
            ? "Здесь появятся авторы опубликованных модулей"
            : "Здесь пока нет опубликованных модулей",
        ),
        el(
          "p",
          view === "authors"
            ? "После публикации вы сможете проверить обращение и согласие автора."
            : "Выберите модуль и завершите проверку на стенде. После публикации мы подключим наблюдение за версиями.",
        ),
        button("Перейти к подбору", () => go("pick"), true),
      );
      body.append(empty);
      return;
    }
    const search = el("input");
    search.type = "search";
    search.placeholder = "Поиск на странице";
    search.setAttribute("aria-label", search.placeholder);
    search.value = query;
    const items = el("div");
    function list() {
      items.replaceChildren();
      for (const r of d.rows.filter((r) =>
        [r.title, r.author, r.repo]
          .join(" ")
          .toLowerCase()
          .includes(query.toLowerCase()),
      )) {
        const row = el("article");
        const b = button("", () => {
          if (leave()) {
            selected = selected === r.id ? "" : r.id;
            list();
            items
              .querySelector("[aria-expanded=true]")
              ?.focus({ preventScroll: true });
          }
        });
        b.className = "ow-row";
        b.setAttribute("aria-expanded", selected === r.id);
        const title = el("div");
        title.append(
          el("strong", r.title),
          el(
            "p",
            view === "authors"
              ? r.author
              : "Версия " +
                  r.version +
                  " · " +
                  (r.mode === "inherit"
                    ? modes[d.settings.mode]
                    : modes[r.mode]),
          ),
        );
        b.append(
          title,
          el(
            "span",
            r.blocked
              ? "Приостановлено"
              : view === "authors"
                ? r.refused
                  ? "Не связываться"
                  : contacts[r.contact]
                : r.pending
                  ? "В очереди"
                  : r.result,
          ),
          el("b", selected === r.id ? "−" : "+"),
        );
        row.append(b);
        items.append(row);
        if (selected === r.id) details(row, d, r);
      }
      if (!items.childElementCount) items.append(el("p", "Совпадений нет"));
    }
    search.oninput = () => {
      if (!leave()) {
        search.value = query;
        return;
      }
      query = search.value;
      list();
    };
    if (d.rows.length > 3) body.append(search);
    body.append(items);
    list();
  }
  async function load(msg = "") {
    const id = ++seq;
    status.textContent = "Проверяем данные…";
    try {
      const res = await fetch(endpoint + "?page=" + page, {
        cache: "no-store",
        signal: AbortSignal.timeout(12000),
      });
      if (!res.ok || res.redirected) throw Error();
      const d = await res.json();
      if (seq !== id || dirty) return;
      draw(d);
      status.textContent = msg;
    } catch {
      if (seq === id) {
        status.textContent =
          "Не удалось загрузить данные. Проверьте доступ владельца. ";
        status.append(button("Повторить", () => load()));
      }
    }
  }
  function leave() {
    if (busy || (dirty && !confirm("Выйти без сохранения изменений?")))
      return false;
    dirty = false;
    return true;
  }
  function go(next) {
    if (!leave()) return;
    seq++;
    page = 0;
    view = next;
    selected = "";
    query = "";
    root.classList.toggle("ow-open", view !== "pick");
    panel.hidden = view === "pick";
    nav
      .querySelectorAll("button")
      .forEach((b) => b.setAttribute("aria-pressed", b.dataset.view === view));
    body.replaceChildren();
    if (!panel.hidden) load();
  }
  nav.hidden = false;
  nav
    .querySelectorAll("button")
    .forEach((b) => (b.onclick = () => go(b.dataset.view)));
  document.addEventListener("miro:oss-curator-sse", () => {
    if (!root.isConnected || panel.hidden || busy || view === "settings")
      return;
    if (dirty || selected)
      status.textContent =
        "Есть новые данные. Обновите список после сохранения.";
    else load();
  });
})();
