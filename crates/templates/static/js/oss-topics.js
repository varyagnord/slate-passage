(() => {
  const dialog = document.querySelector("#oss-topics");
  if (!dialog) return;
  const q = (s) => dialog.querySelector(s),
    body = q("[data-editor]"),
    status = q("[role=status]"),
    endpoint = "/admin/oss-curator/topics";
  let state,
    config,
    dirty = false,
    busy = false;
  const modes = {
    strict: "Строго",
    normal: "Стандартно",
    soft: "Мягко",
    priority: "В приоритете",
    off: "Выключено",
  };
  const labels = {
    "": "Все причины",
    previous: "Прежние правила",
    manual: "Вручную",
    deny: "По тематике",
    quality: "По качеству",
    wait: "Ожидают ИИ",
  };
  function node(tag, text = "", cls = "") {
    const n = document.createElement(tag);
    n.className = cls;
    n.textContent = text;
    return n;
  }
  function button(text, run, cls = "admin-link") {
    const b = node("button", text, cls);
    b.type = "button";
    b.onclick = () => task(run);
    return b;
  }
  async function task(run) {
    if (busy) return;
    busy = true;
    status.textContent = "Подождите…";
    const focused = document.activeElement;
    body.inert = true;
    try {
      const msg = await run();
      status.textContent = msg || "";
    } catch (e) {
      status.textContent = e.message || "Не удалось выполнить действие.";
    } finally {
      body.inert = false;
      busy = false;
      if (focused?.isConnected && focused !== document.body)
        focused.focus({ preventScroll: true });
    }
  }
  async function request(action, value, page) {
    const res = await fetch(
      endpoint,
      action
        ? {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({
              action,
              value,
              page,
              version: state.version,
              config: ["save", "preview"].includes(action) ? config : undefined,
            }),
          }
        : {},
    );
    if (
      !res.ok ||
      !res.headers.get("content-type")?.includes("application/json")
    )
      throw Error(
        res.status === 409
          ? "Правила изменились. Откройте настройки заново."
          : action === "expand"
            ? "ИИ недоступен. Добавьте слова вручную."
            : "Не удалось выполнить действие. Проверьте поля и повторите после завершения поиска.",
      );
    return res.json();
  }
  function field(title, obj, key, kind = "input", choices) {
    const label = node("label", title),
      el = node(kind, "", "field-input");
    if (choices)
      for (const [v, t] of Object.entries(choices)) el.add(new Option(t, v));
    if (kind === "textarea") el.rows = 3;
    el.value = obj[key];
    el.oninput = () => {
      obj[key] = typeof obj[key] === "number" ? Number(el.value) : el.value;
      dirty = true;
    };
    label.append(el);
    return label;
  }
  function group(title) {
    const d = node("details");
    d.append(node("summary", title));
    return d;
  }
  function add(name = "", terms = "", mode = "normal") {
    const rule = { name, mode, terms, hints: "" };
    config.rules.unshift(rule);
    dirty = true;
    render(rule);
  }
  function edit(r) {
    const owner =
      r.mode === "owner" || (r.name.startsWith("@") && r.mode === "off");
    const d = group(r.name || "Новая тема"),
      line = node("div", "", "ot-line");
    const count = new Map(state.counts).get(r.name);
    if (count) d.firstChild.append(node("small", " · исключено " + count));
    const selector = field(
      "Режим",
      r,
      "mode",
      "select",
      owner ? { owner: "Исключить автора", off: "Выключено" } : modes,
    );
    const name = field("Название", r, "name");
    const terms = field(
      owner ? "Логин GitHub" : "Точные слова и фразы через запятую",
      r,
      "terms",
      owner ? "input" : "textarea",
    );
    const hints = field("Спорные слова для ИИ", r, "hints", "textarea");
    line.append(name, selector);
    d.append(line, terms);
    if (!owner)
      d.append(
        node(
          "small",
          "Звёздочка в конце учитывает окончания слов. Для приоритета укажите первым поисковый запрос без знаков препинания.",
        ),
      );
    if (!owner)
      d.append(
        hints,
        button("Предложить слова с ИИ", async () => {
          if (!r.name.trim())
            return "Сначала напишите, что ищете или исключаете.";
          const data = await request("expand", r.name);
          if (
            !["terms", "name", "hints"].every(
              (k) => typeof data[k] === "string",
            )
          )
            throw Error("ИИ вернул неполное правило.");
          const box = node("div", "", "ot-sample");
          box.append(
            node("strong", data.name),
            node("p", data.terms),
            node("p", "Уточнить с ИИ · " + data.hints),
            button("Использовать предложение", () => {
              for (const [key, label] of [
                ["terms", terms],
                ["hints", hints],
                ["name", name],
              ]) {
                r[key] = data[key];
                label.lastChild.value = r[key];
              }
              d.firstChild.firstChild.textContent = r.name;
              dirty = true;
              box.remove();
            }),
          );
          d.querySelector(".ot-sample")?.remove();
          d.append(box);
        }),
      );
    d.append(
      button("Удалить правило", () => {
        config.rules.splice(config.rules.indexOf(r), 1);
        dirty = true;
        render();
        return "Правило удалится после сохранения.";
      }),
    );
    const badge = node(
      "span",
      owner && r.mode === "owner" ? "Исключён" : modes[r.mode],
    );
    d.firstChild.append(badge);
    selector.lastChild.addEventListener(
      "change",
      () =>
        (badge.textContent = selector.lastChild.selectedOptions[0].textContent),
    );
    name.lastChild.addEventListener("input", () => {
      d.firstChild.firstChild.textContent = r.name || "Новая тема";
    });
    return d;
  }
  function link(url) {
    const a = node("a", url.replace(/^https:\/\/github.com\//, "") + " ↗");
    if (/^https:\/\/(github|gitlab)\.com\//i.test(url)) {
      a.href = url;
      a.rel = "noopener noreferrer";
      a.target = "_blank";
    }
    return a;
  }
  function render(open) {
    body.parentNode.scrollTop = 0;
    body.replaceChildren();
    const top = node("div", "", "ot-tools");
    top.append(
      button("＋ Добавить тему", () => add(), "btn"),
      button("История решений", () => history()),
    );
    body.append(
      top,
      node(
        "p",
        "Строго — даже дополнительная функция. Стандартно — существенная. Мягко — только основная. Приоритетные темы ищем первыми.",
        "ot-help",
      ),
    );
    if (config.ai)
      body.append(
        button("Найти общую тему отказов с ИИ", async () => {
          const hint = await request("recommend");
          if (typeof hint.name !== "string" || typeof hint.terms !== "string")
            return "Не нашлось повторяющейся узкой темы.";
          top.after(
            button(
              hint.name + " · " + hint.count + " отказов — подготовить правило",
              () => add(hint.name, hint.terms),
            ),
          );
        }),
      );
    for (const [k, n, category] of state.hints) {
      if (config.rules.some((r) => r.name === k && r.mode !== "off")) continue;
      const title = category === "Каталог" || k.startsWith("@") ? k : category;
      body.append(
        button(
          "Отклонено " + n + " · " + title + " — предложить правило",
          () => {
            const existing = config.rules.find((r) => r.name === k);
            if (existing) {
              existing.mode = "normal";
              dirty = true;
              render(existing);
            } else if (k.startsWith("@")) add(k, k.slice(1), "owner");
            else add(title, k);
          },
        ),
      );
    }
    for (const r of config.rules) {
      const d = edit(r);
      body.append(d);
      if (r === open) {
        d.open = true;
        d.scrollIntoView({ block: "nearest" });
        setTimeout(() => d.querySelector("input").focus(), 0);
      }
    }
    const prefs = group("Исключения из правил и работа ИИ");
    const allowed = field(
      "Всегда разрешать по теме · владелец/проект, по одному в строке",
      { repos: config.allow.join("\n") },
      "repos",
      "textarea",
    );
    allowed.lastChild.addEventListener(
      "input",
      (e) =>
        (config.allow = e.target.value
          .split("\n")
          .map((x) => x.trim())
          .filter(Boolean)),
    );
    const check = node("input"),
      label = node("label", "Уточнять спорные случаи с ИИ");
    check.type = "checkbox";
    check.checked = config.ai;
    check.onchange = () => {
      config.ai = check.checked;
      dirty = true;
    };
    label.prepend(check);
    prefs.append(
      allowed,
      node("p", "Ручные отказы, проверка лицензии и испытания сохраняются."),
      label,
      node(
        "p",
        "При отключении ИИ останутся только точные совпадения. Мягкие и спорные случаи требуют ИИ.",
      ),
    );
    for (const [key, text] of [
      ["retry", "Повтор через 5–1440 минут, с шагом планировщика 15 минут"],
      ["batch", "Проектов за один повтор · 1–8"],
      ["threshold", "Предлагать правило после отказов · 2–100"],
    ]) {
      const f = field(text, config, key);
      f.lastChild.type = "number";
      prefs.append(f);
    }
    body.append(prefs);
  }
  async function history(filter = "", page = 0) {
    const { rows } = await request("history", filter, page);
    const tabs = node("div", "", "ot-tools");
    tabs.append(button("← К правилам", () => render()));
    const f = field("Показать", { filter }, "filter", "select", labels);
    f.lastChild.oninput = () => task(() => history(f.lastChild.value));
    tabs.append(f);
    body.replaceChildren(tabs);
    if (!rows.length) body.append(node("p", "Нет решений по этому фильтру."));
    for (const [url, kind, rule, why, license, topic, summary] of rows.slice(
      0,
      25,
    )) {
      const row = node("section");
      row.append(
        link(url),
        node(
          "small",
          [labels[kind], rule, license].filter(Boolean).join(" · "),
        ),
        node("p", summary),
        node("strong", why),
      );
      if (["deny", "wait"].includes(kind))
        row.append(
          button("Проверить заново", async () => {
            await request("retry", url);
            return "Добавлено на повторную проверку при подборе.";
          }),
          button("Всегда разрешать", () => {
            config.allow = [
              ...new Set([
                ...config.allow,
                url.replace(/^https:\/\/github.com\//, ""),
              ]),
            ];
            dirty = true;
            return "Сохраните темы для применения исключения.";
          }),
          button("Изменить правило", () =>
            render(config.rules.find((r) => r.name === rule)),
          ),
        );
      body.append(row);
    }
    if (page) body.append(button("← Назад", () => history(filter, page - 1)));
    if (rows.length > 25)
      body.append(button("Далее →", () => history(filter, page + 1)));
    body.parentNode.scrollTop = 0;
  }
  q("[data-preview]").onclick = () =>
    task(async () => {
      const { rows, total } = await request("preview");
      body.replaceChildren(
        button("← К правилам", () => render()),
        node(
          "p",
          "Предварительно по текстам и меткам, без вызова ИИ. Совпадений " +
            rows.length +
            " из " +
            total +
            ".",
        ),
      );
      for (const [url, kind, rule, why] of rows) {
        const row = node("section");
        row.append(link(url), node("p", [labels[kind], rule, why].join(" · ")));
        body.append(row);
      }
      body.parentNode.scrollTop = 0;
    });
  q("[data-save]").onclick = () =>
    task(async () => {
      if (!config) return;
      if (!dirty) return "Изменений нет";
      const data = await request("save");
      state.version = data.version;
      dirty = false;
      try {
        const fresh = await request();
        if (fresh.version === data.version) state = fresh;
      } catch {
        state.counts = [];
      }
      render();
      return "Темы сохранены";
    });
  function close() {
    if (!busy && (!dirty || confirm("Закрыть без сохранения изменений?")))
      dialog.close();
  }
  q("[data-close]").onclick = close;
  dialog.oncancel = (e) => {
    e.preventDefault();
    close();
  };
  document.addEventListener("click", (e) => {
    const b = e.target.closest("[data-topics],[data-topic-history]");
    if (!b) return;
    dialog.showModal();
    dirty = false;
    config = null;
    body.replaceChildren();
    task(async () => {
      state = await request();
      config = state.config;
      if (b.hasAttribute("data-topic-history")) await history();
      else render();
    });
  });
})();
