function el(tag, text, cls) {
  const n = document.createElement(tag);
  if (cls) n.className = cls;
  if (text != null) n.textContent = text;
  return n;
}
const row = (...nodes) => {
  const n = el("div", "", "fav-row");
  n.append(...nodes);
  return n;
};
const link = (text, href) => {
  const n = el("a", text, "admin-link");
  n.href = href;
  return n;
};
const rub = (k) =>
  k
    ? (k / 100).toLocaleString(document.documentElement.lang || "ru") + " ₽"
    : "Бесплатно";
const version = (v) =>
  v.replace(
    /^(ocstore|oc)(\d)(\d)$/i,
    (_, brand, a, b) => (brand === "oc" ? "OC " : "ocStore ") + a + "." + b,
  );
const modulePath = (k) => "/module/" + encodeURIComponent(k);
function button(label, fn, cls = "fav-btn") {
  const b = el("button", label, cls);
  b.type = "button";
  b.onclick = async () => {
    b.disabled = true;
    try {
      await fn(b);
    } catch (e) {
      const p = el("p", e.message);
      p.setAttribute("role", "alert");
      b.after(p);
      setTimeout(() => p.remove(), 5000);
    } finally {
      b.disabled = false;
    }
  };
  return b;
}
function field(name, type = "text", value = "") {
  const n = el("input");
  n.type = type;
  n.placeholder = name;
  n.setAttribute("aria-label", name);
  n.value = value;
  return n;
}
function select(name, options) {
  const n = el("select");
  n.setAttribute("aria-label", name);
  for (const [v, t] of options) n.add(new Option(t, v));
  return n;
}
function toggle(label, on) {
  const n = el("label"),
    c = field(label, "checkbox");
  c.checked = on;
  n.append(c, " " + label);
  return [n, c];
}
function dialog(title) {
  const d = el("dialog", "", "fav-dialog");
  const close = button("×", () => d.close());
  close.setAttribute("aria-label", "Закрыть");
  d.setAttribute("aria-label", title);
  d.append(row(el("h2", title), close));
  d.onclose = () => d.remove();
  document.body.append(d);
  d.showModal();
  return d;
}
export function share(ctx, title, url) {
  const d = dialog("Поделиться"),
    u = encodeURIComponent(url),
    t = encodeURIComponent(title);
  const copy = (label, text) =>
    button(label, async (b) => {
      await navigator.clipboard.writeText(text);
      b.textContent = "Скопировано ✓";
      setTimeout(() => (b.textContent = label), 1800);
    });
  const pathname = new URL(url).pathname;
  if (pathname.startsWith("/module/")) {
    const fromItem = [...document.querySelectorAll(".fav-item")].find(
      (card) => card.querySelector("a")?.pathname === pathname,
    );
    const src =
      fromItem?.querySelector("img")?.src ||
      (pathname === location.pathname
        ? document.querySelector('meta[property="og:image"]')?.content
        : null);
    if (src && new URL(src, location.origin).origin === location.origin) {
      const img = el("img");
      img.src = src;
      img.alt = "";
      img.width = 120;
      img.height = 80;
      const cost =
        fromItem?.querySelector("div:last-child > strong") ||
        document.querySelector("strong.tabular-nums");
      d.append(row(img, el("strong", cost?.textContent || "")));
    }
  }
  const input = field("Ссылка", "text", url);
  input.readOnly = true;
  input.onfocus = () => input.select();
  const more = el("details");
  more.append(
    el("summary", "Другие форматы"),
    row(
      copy("Название и ссылка", title + " " + url),
      copy("Markdown", "[" + title.replace(/[\[\]]/g, "") + "](" + url + ")"),
      copy(
        "BBCode",
        "[url=" + url + "]" + title.replace(/[\[\]]/g, "") + "[/url]",
      ),
    ),
  );
  d.append(
    el("strong", title),
    row(input, copy("Копировать", url)),
    row(
      link("Telegram", "https://t.me/share/url?url=" + u + "&text=" + t),
      link("ВКонтакте", "https://vk.com/share.php?url=" + u),
      link("Email", "mailto:?subject=" + t + "&body=" + u),
      button("QR-код", async () => {
        if (!d.querySelector("canvas"))
          d.append((await import(ctx.qr)).generate(url));
      }),
    ),
    more,
  );
  for (const a of d.querySelectorAll("a")) {
    a.target = "_blank";
    a.rel = "noopener noreferrer";
  }
}
function frequency(value, floor = 10) {
  const menu = select(
    "Период напоминаний",
    [
      [10, "По мере появления"],
      [1440, "Каждый день"],
      [10080, "Раз в неделю"],
    ].filter(([minutes]) => minutes >= floor),
  );
  menu.value = String(Math.max(value, floor));
  return menu;
}
function stats(host, history) {
  if (!history.length) return;
  const section = el("details");
  section.append(el("summary", "История за 30 дней"));
  for (const [, title, days, campaigns] of history) {
    section.append(el("strong", title));
    for (const [headers, rows] of [
      [
        ["", "Добавления", "Удаления"],
        days.map(([date, a, b]) => [
          new Date(date + "T12:00:00").toLocaleDateString(
            document.documentElement.lang || "ru",
          ),
          a,
          b,
        ]),
      ],
      [
        ["Кампания", "Переходы", "Оплаченные заказы", "Выручка до возвратов"],
        campaigns.map(([name, v, n, k]) => [name, v, n, k ? rub(k) : "0 ₽"]),
      ],
    ]) {
      if (!rows.length) continue;
      const table = el("table", "", "fav-stats");
      for (const cells of [headers, ...rows]) {
        const tr = table.insertRow();
        for (const text of cells)
          tr.append(el(cells === headers ? "th" : "td", text));
      }
      section.append(table);
    }
  }
  host.append(section);
}
function announcement(ctx, id, slug, title, summary, builds, price, cover) {
  const d = dialog("Создать анонс"),
    name = field("Название кампании"),
    format = select("Вариант", [
      [0, "Коротко"],
      [1, "Подробно"],
    ]),
    text = el("textarea");
  name.maxLength = 64;
  name.required = true;
  text.rows = 8;
  text.setAttribute("aria-label", "Текст анонса");
  const original = location.origin + modulePath(slug);
  let url = original;
  const render = () => {
    text.value = [
      title + " · " + rub(price),
      ...(format.value === "1"
        ? [summary, builds.map(version).join(", ")]
        : []),
      url,
    ]
      .filter(Boolean)
      .join("\n\n");
  };
  format.onchange = render;
  render();
  name.oninput = () => {
    text.value = text.value.replace(url, original);
    url = original;
  };
  d.append(
    format,
    text,
    row(
      name,
      button("Рекламная ссылка", async () => {
        if (!name.reportValidity()) return;
        const campaign = await ctx.api("campaign", { id, text: name.value });
        const next =
          original +
          "?utm_source=miro_author&utm_medium=share&utm_campaign=" +
          campaign;
        text.value = text.value.includes(url)
          ? text.value.replace(url, next)
          : text.value + "\n" + next;
        url = next;
      }),
    ),
    button("Скопировать текст", async () => {
      await navigator.clipboard.writeText(text.value);
      ctx.toast("Скопировано ✓");
    }),
  );
  if (cover) {
    const a = link("Скачать обложку", cover);
    a.download = slug + ".avif";
    d.append(a);
  }
}
export async function admin(ctx, box) {
  if (box.dataset.ready) return;
  box.dataset.ready = "1";
  const { settings, rows, history } = await ctx.api("admin");
  const fields = {};
  const body = el("div", "", "fav-options");
  for (const [k, v] of Object.entries({
    enabled: "Избранное",
    sharing: "Поделиться",
    collections: "Подборки",
    alerts: "Уведомления об изменениях",
    grouped: "Объединять события",
  })) {
    const [l, c] = toggle(v, settings[k]);
    fields[k] = c;
    body.append(l);
  }
  const pct = field("Минимальное снижение, %", "number", settings.min_drop);
  const period = frequency(settings.cadence);
  body.append(row("Период напоминаний", period));
  pct.min = 1;
  pct.max = 100;
  body.append(
    row(
      "Снижение цены от, %",
      pct,
      button("Сохранить", async () => {
        if (!pct.reportValidity()) return;
        await ctx.api("admin", {
          settings: {
            ...Object.fromEntries(
              Object.entries(fields).map(([k, c]) => [k, c.checked]),
            ),
            min_drop: Number(pct.value),
            cadence: Number(period.value),
          },
        });
        ctx.toast("Настройки сохранены");
      }),
    ),
  );
  body.append(
    el("h3", "Сейчас в избранном · из них получили лицензию после сохранения"),
  );
  for (const [title, count, paid] of rows)
    body.append(
      row(
        title,
        el(
          "strong",
          count + " · " + paid + " (" + Math.round((100 * paid) / count) + "%)",
        ),
      ),
    );
  stats(body, history);
  box.append(body);
}
let selected = "",
  sequence = 0;
export async function render(ctx) {
  const seq = ++sequence,
    root = document.getElementById("fav-body"),
    cart = document.querySelector("[data-cart-page]");
  if (ctx.state.disabled) {
    if (root) root.textContent = "Избранное отключено";
    return;
  }
  if (document.querySelector("[data-fav-seller]") && ctx.state.signed) {
    const { rows, history } = await ctx.api("seller");
    const byId = new Map(history.map((item) => [item[0], item]));
    for (const [
      id,
      slug,
      title,
      count,
      paid,
      summary,
      builds,
      price,
      cover,
    ] of rows) {
      const n = document.querySelector('[data-fav-seller="' + id + '"]');
      if (!n) continue;
      n.replaceChildren(
        row(
          "В избранном · " +
            count +
            "   Получили лицензию после сохранения · " +
            paid,
        ),
      );
      if (ctx.state.settings.sharing)
        n.firstChild.append(
          button("Создать анонс", () =>
            announcement(
              ctx,
              id,
              slug,
              title,
              summary,
              builds || [],
              price,
              cover,
            ),
          ),
          button("↗ Поделиться", () =>
            share(ctx, title, location.origin + modulePath(slug)),
          ),
        );
      if (byId.has(id)) stats(n, [byId.get(id)]);
    }
  }
  if (!root && !cart) return;
  const key =
    root && location.hash.startsWith("#s=") ? location.hash.slice(3) : null;
  if (key && !/^[a-f0-9-]{36}$/.test(key))
    throw Error("Проверьте ссылку на подборку");
  const { items, groups, title, settings, bookmarks } = await ctx.api("list", {
    key,
    slugs: ctx.state.signed ? [] : [...ctx.keys],
  });
  if (seq !== sequence) return;
  if (!items) throw Error("Избранное недоступно");
  if (!root) {
    cart.querySelector(".fav-cart")?.remove();
    const list = items
      .filter(
        (x) =>
          x.price &&
          !document.querySelector('[data-remove="' + CSS.escape(x.slug) + '"]'),
      )
      .slice(0, 3);
    if (list.length) {
      const box = el("section", "", "fav-cart");
      box.append(link("Из избранного →", "/favorites"));
      for (const x of list)
        box.append(
          row(
            link(x.title, modulePath(x.slug)),
            rub(x.price),
            button("В корзину", () => buy([x.slug])),
          ),
        );
      cart.append(box);
    }
    return;
  }
  const signed = ctx.state.signed && !key;
  document.getElementById("fav-title").textContent = title || "Избранное";
  root.replaceChildren();
  function buy(slugs) {
    if (!slugs.length) return;
    if (!window.miroCartAdd(slugs))
      throw Error("Проверьте cookies и лимит корзины в 12 разных модулей");
    location.assign("/cart");
  }
  if (!ctx.state.signed && !key)
    root.append(
      row(
        "Сохранено в этом браузере.",
        link("Войти для синхронизации", "/account"),
      ),
    );
  if (key) root.append(link("Моё избранное", "/favorites"));
  if (!key) {
    const visibleSlugs = new Set(items.map((x) => x.slug));
    const unavailable = [...ctx.keys].filter((k) => !visibleSlugs.has(k));
    if (unavailable.length) {
      const hidden = el("details");
      hidden.append(el("summary", "Сейчас недоступны · " + unavailable.length));
      for (const slug of unavailable)
        hidden.append(
          row(
            slug,
            button("Убрать", async () => {
              if (confirm("Убрать модуль, его заметку и подписки?"))
                await ctx.change([slug], false);
            }),
          ),
        );
      root.append(hidden);
    }
    const refs = signed ? bookmarks : ctx.localMarks();
    if (location.hash.startsWith("#read=")) {
      const [path, name] = JSON.parse(
        decodeURIComponent(location.hash.slice(6)),
      );
      if (
        /^\/docs\/[a-z0-9_-]+\/[a-z0-9_-]+\/?$/i.test(path) &&
        typeof name === "string"
      ) {
        root.append(
          row(
            name,
            button("Сохранить документацию", async () => {
              history.replaceState(null, "", location.pathname);
              await ctx.bookmark(path, name, true);
            }),
          ),
        );
      }
    }
    if (refs.length) {
      const d = el("details");
      d.append(el("summary", "Сохранённые материалы · " + refs.length));
      for (const [path, name] of refs) {
        const href = path.startsWith("/docs/")
          ? new URL(
              "/" + path.slice(6).replace(/^\/+/, ""),
              root.parentElement.dataset.docs,
            ).href
          : path;
        d.append(
          row(
            link(name, href),
            button("Убрать", () => ctx.bookmark(path, name, false)),
          ),
        );
      }
      root.append(d);
    }
  }
  if (signed && settings.collections) {
    if (!groups.some((g) => g.id === selected)) selected = "";
    const folder = select("Подборка", [
      ["", "Все модули · " + items.length],
      ...groups.map((g) => [
        g.id,
        g.title + " · " + items.filter((x) => x.groups.includes(g.id)).length,
      ]),
    ]);
    folder.value = selected;
    folder.onchange = () => {
      selected = folder.value;
      ctx.load().catch(ctx.error);
    };
    const bar = row(
      folder,
      button("+ Подборка", () => {
        const d = dialog("Новая подборка"),
          name = field("Название");
        name.maxLength = 96;
        name.required = true;
        d.append(
          row(
            name,
            button("Создать", async () => {
              if (!name.reportValidity()) return;
              selected = await ctx.api("create", { text: name.value });
              d.close();
              await ctx.load();
            }),
          ),
        );
        name.focus();
      }),
    );
    const g = groups.find((g) => g.id === selected);
    if (g) {
      if (settings.sharing)
        bar.append(
          button(g.key ? "Управление ссылкой" : "Поделиться подборкой", () => {
            const d = dialog(g.title);
            if (g.key) {
              const url = location.origin + "/favorites#s=" + g.key;
              d.append(
                el(
                  "p",
                  g.expires
                    ? "До " + new Date(g.expires).toLocaleDateString()
                    : "Без ограничения срока",
                ),
                row(
                  button("Поделиться", () => {
                    d.close();
                    share(ctx, g.title, url);
                  }),
                  button("Отозвать ссылку", async () => {
                    await ctx.api("share", { id: g.id, on: false });
                    d.close();
                    await ctx.load();
                  }),
                ),
              );
            } else {
              const days = select("Срок ссылки", [
                [7, "7 дней"],
                [30, "30 дней"],
                [0, "Без ограничения"],
              ]);
              d.append(
                el(
                  "p",
                  "Любой получивший ссылку увидит название и актуальный состав подборки. Личные заметки останутся скрыты.",
                ),
                row(
                  days,
                  button("Создать ссылку", async () => {
                    await ctx.api("share", {
                      id: g.id,
                      on: true,
                      days: Number(days.value),
                    });
                    d.close();
                    await ctx.load();
                    bar.remove();
                    const next = document.querySelector(
                      "#fav-body [data-link]",
                    );
                    next?.click();
                  }),
                ),
              );
            }
          }),
        );
      if (settings.sharing) bar.lastChild.dataset.link = "";
      bar.append(
        button("Удалить подборку", async () => {
          if (
            confirm(
              "Удалить подборку и отозвать ссылку? Модули останутся в избранном.",
            )
          ) {
            await ctx.api("delete", { id: g.id });
            selected = "";
            await ctx.load();
          }
        }),
      );
    }
    root.append(bar);
  }
  const data = items.filter(
    (x) =>
      !signed ||
      !settings.collections ||
      !selected ||
      x.groups.includes(selected),
  );
  if (!data.length) {
    root.append(
      el(
        "p",
        key
          ? "В подборке пока нет доступных модулей."
          : selected
            ? "Откройте «Все модули» и выберите подборку в меню модуля."
            : "Нажмите ♡ на модуле, чтобы вернуться к нему позже.",
        "fav-empty",
      ),
      link("Перейти в каталог →", "/catalog"),
    );
    return;
  }
  const filters = [
    ["Все", () => true],
    ["Со скидкой", (x) => x.regular > x.price],
    ["Подешевели", (x) => x.saved > x.price],
    ["Обновились", (x) => x.old && x.old !== x.version],
    ["Куплены", (x) => x.owned],
    ["Бесплатные", (x) => !x.price],
  ].filter(([, fn]) => data.some(fn));
  const sort = select("Сортировка", [
    ["recent", "Порядок добавления"],
    ["cheap", "По возрастанию цены"],
    ["price", "По убыванию цены"],
    ["name", "По названию"],
    ["rating", "По рейтингу"],
    ["drop", "Сначала подешевевшие"],
    ["updated", "Сначала обновлённые"],
  ]);
  const search = field("Найти модуль", "search"),
    filter = select(
      "Фильтр",
      filters.map(([name, fn], i) => [
        i,
        name + " · " + data.filter(fn).length,
      ]),
    );
  const build = select("Совместимость", [
    ["", "Все версии"],
    ...[...new Set(data.flatMap((x) => x.builds))]
      .sort()
      .map((v) => [v, version(v)]),
  ]);
  const controls = row(search, filter, build, sort);
  if (data.length > 3) root.append(controls);
  const chosen = new Set(
      data
        .filter((x) => x.price > 0 && !x.owned)
        .slice(0, 12)
        .map((x) => x.slug),
    ),
    list = el("div"),
    sum = el("strong");
  const checkout = button(
    "В корзину",
    () => buy([...chosen]),
    "primary-button",
  );
  function total() {
    sum.textContent =
      "Выбрано " +
      chosen.size +
      " · " +
      (chosen.size
        ? rub(data.reduce((s, x) => s + (chosen.has(x.slug) ? x.price : 0), 0))
        : "0 ₽");
    checkout.disabled = !chosen.size;
  }
  root.append(list);
  if (key || (selected && signed)) {
    const foot = row(sum, checkout);
    if (key)
      foot.append(
        button("Сохранить все", () =>
          ctx.change(
            data.map((x) => x.slug),
            true,
          ),
        ),
      );
    root.append(foot);
    total();
  }
  function paint() {
    const comparators = {
      cheap: (a, b) => a.price - b.price,
      price: (a, b) => b.price - a.price,
      name: (a, b) => a.title.localeCompare(b.title),
      rating: (a, b) => b.rating - a.rating,
      drop: (a, b) => b.saved - b.price - (a.saved - a.price),
      updated: (a, b) =>
        Number(b.old !== b.version) - Number(a.old !== a.version),
    };
    const visible = data
      .filter(filters[filter.value][1])
      .filter(
        (x) =>
          (!build.value || x.builds.includes(build.value)) &&
          (x.title + " " + x.author)
            .toLowerCase()
            .includes(search.value.trim().toLowerCase()),
      );
    if (comparators[sort.value]) visible.sort(comparators[sort.value]);
    list.replaceChildren();
    if (!visible.length) list.textContent = "Ничего не найдено";
    let cursor = 0;
    function more() {
      for (const x of visible.slice(cursor, cursor + 24)) {
        const card = el("article", "", "fav-item"),
          path = modulePath(x.slug);
        const img = el("img");
        img.loading = "lazy";
        img.alt = "";
        img.src = /^\/(static|media)\//.test(x.cover)
          ? x.cover
          : "/static/brand-logo-512.avif";
        const info = el("div"),
          actions = row();
        info.append(
          link(x.title, path),
          el(
            "p",
            [
              x.author,
              x.reviews ? "★ " + x.rating + " (" + x.reviews + ")" : "",
              x.builds.map(version).join(" · "),
            ]
              .filter(Boolean)
              .join(" · "),
          ),
        );
        if (x.owned) info.append(el("small", "Лицензия уже есть"));
        if (x.saved > x.price)
          info.append(
            el("small", "↓ Цена снизилась на " + rub(x.saved - x.price)),
          );
        if (x.old && x.old !== x.version)
          info.append(el("small", "Новая версия " + x.version));
        if (x.note) info.append(el("p", x.note));
        if (x.chapter)
          actions.append(
            link(
              "Документация",
              new URL(
                "/" +
                  encodeURIComponent(x.slug) +
                  "/" +
                  encodeURIComponent(x.chapter),
                root.parentElement.dataset.docs,
              ).href,
            ),
          );
        if (signed)
          actions.append(
            button("Заметка и настройки", () => edit(ctx, x, groups, settings)),
          );
        if (settings.sharing)
          actions.append(
            button("↗ Поделиться", () =>
              share(ctx, x.title, location.origin + path),
            ),
          );
        info.append(actions);
        for (const other of x.related)
          info.append(
            link("Также сохраняют · " + other.title, modulePath(other.slug)),
          );
        const side = el("div");
        side.append(el("strong", rub(x.price)));
        if ((key || (selected && signed)) && x.price) {
          const [label, c] = toggle("Выбрать", chosen.has(x.slug));
          c.onchange = () => {
            if (c.checked && chosen.size >= 12) {
              c.checked = false;
              ctx.toast("В одной корзине до 12 модулей");
              return;
            }
            c.checked ? chosen.add(x.slug) : chosen.delete(x.slug);
            total();
          };
          side.append(label);
        } else
          side.append(
            x.price
              ? button("В корзину", () => buy([x.slug]))
              : link("Подробнее", path),
          );
        if (!key) {
          const b = button(
            "Убрать",
            async () => {
              if (
                (x.note || x.groups.length || x.watch.length) &&
                !confirm(
                  "Удалить модуль вместе с заметкой, подписками и из всех подборок?",
                )
              )
                return;
              await ctx.change([x.slug], false);
            },
            "fav-btn",
          );
          side.append(b);
        }
        card.append(img, info, side);
        list.append(card);
      }
      cursor += 24;
      if (cursor < visible.length)
        list.append(
          button("Показать ещё", (b) => {
            b.remove();
            more();
          }),
        );
    }
    more();
  }
  controls.oninput = paint;
  paint();
}
function edit(ctx, x, groups, settings) {
  const d = dialog(x.title),
    note = el("textarea");
  note.placeholder = "Личная заметка";
  note.setAttribute("aria-label", note.placeholder);
  note.value = x.note || "";
  note.maxLength = 1000;
  d.append(note);
  const members = groups.map((g) => {
    const [l, c] = toggle(g.title, x.groups.includes(g.id));
    d.append(l);
    return [g.id, c];
  });
  const watches = [],
    period = frequency(x.cadence, settings.cadence);
  if (settings.alerts) {
    d.append(el("strong", "Сообщить мне"), row("Период напоминаний", period));
    for (const [k, t] of [
      ["price", "Цена снизилась"],
      ["version", "Вышла новая версия"],
      ["available", "Продажи возобновились"],
    ]) {
      const [l, c] = toggle(t, x.watch.includes(k));
      d.append(l);
      watches.push(() => (c.checked ? k : null));
    }
    for (const [prefix, values] of [
      ["oc:", ["oc23", "oc30", "oc40", "oc41", "ocstore23", "ocstore30"]],
      ["php:", ["7.4", "8.0", "8.1", "8.2", "8.3", "8.4", "8.5", "8.6"]],
    ]) {
      const sel = select(prefix, [
        [
          "",
          prefix === "oc:"
            ? "Новая совместимость с OpenCart"
            : "Новая совместимость с PHP",
        ],
        ...values.map((v) => [prefix + v, version(v)]),
      ]);
      sel.value = x.watch.find((w) => w.startsWith(prefix)) || "";
      d.append(sel);
      watches.push(() => sel.value);
    }
  }
  d.append(
    button(
      "Сохранить",
      async () => {
        const slug = x.slug;
        if (note.value !== x.note)
          await ctx.api("note", { slug, text: note.value });
        for (const [id, c] of members)
          if (c.checked !== x.groups.includes(id))
            await ctx.api("member", { id, slug, on: c.checked });
        const next = watches.map((fn) => fn()).filter(Boolean);
        if (
          settings.alerts &&
          (next.join() !== x.watch.join() ||
            Number(period.value) !== Math.max(x.cadence, settings.cadence))
        )
          await ctx.api("watch", {
            slug,
            watches: next,
            days: Number(period.value),
          });
        d.close();
        await ctx.load();
      },
      "primary-button",
    ),
  );
}
