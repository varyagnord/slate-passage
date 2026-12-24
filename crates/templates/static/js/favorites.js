(() => {
  "use strict";
  const { qr, panel } = document.currentScript.dataset;
  const $ = (q) => document.querySelector(q),
    all = (q) => [...document.querySelectorAll(q)];
  const channel = window.BroadcastChannel
    ? new BroadcastChannel("miro-favorites")
    : null;
  let state,
    keys = new Set(),
    pending = new Set(),
    busy,
    db,
    revision = 0;
  const admin = $("[data-fav-admin]");
  if (!admin && !$(".fav-head")) return;
  const origin = $(".fav-head")?.origin || location.origin;
  const docs = origin !== location.origin;
  async function api(op, args = {}) {
    const r = await fetch("/api/favorites", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      cache: "no-store",
      body: JSON.stringify({ op, account: state?.account, ...args }),
    });
    if (!r.ok)
      throw Error(
        r.status === 404
          ? "Подборка недоступна или срок ссылки истёк"
          : "Не удалось выполнить действие. Обновите страницу и повторите.",
      );
    return r.json();
  }
  function toast(msg, undo) {
    $("#fav-toast")?.remove();
    const box = document.createElement("div");
    box.id = "fav-toast";
    box.setAttribute("role", "status");
    box.textContent = msg;
    if (undo) {
      const b = document.createElement("button");
      b.type = "button";
      b.textContent = "Отменить";
      b.onclick = () => {
        box.remove();
        undo().catch(error);
      };
      box.append(b);
    }
    document.body.append(box);
    setTimeout(() => box.remove(), 5000);
  }
  const error = (e) => toast(e.message || "Ошибка сохранения");
  async function guest(action = "read", values = []) {
    db ??= await new Promise((ok, no) => {
      const req = indexedDB.open("miro-favorites", 1);
      req.onupgradeneeded = () =>
        req.result.createObjectStore("items", { keyPath: "slug" });
      req.onsuccess = () => ok(req.result);
      req.onerror = () => no(req.error);
    });
    return new Promise((ok, no) => {
      const tx = db.transaction(
          "items",
          action === "read" ? "readonly" : "readwrite",
        ),
        store = tx.objectStore("items");
      const list = store.getAll();
      list.onsuccess = () => {
        if (action === "add") {
          const existing = new Set(list.result.map((x) => x.slug));
          if (new Set([...existing, ...values]).size > 500) {
            tx.abort();
            return;
          }
          for (const slug of values)
            if (!existing.has(slug)) store.put({ slug, date: Date.now() });
        }
        if (action === "remove") for (const slug of values) store.delete(slug);
      };
      tx.oncomplete = () => ok(list.result.sort((a, b) => b.date - a.date));
      tx.onabort = () =>
        no(
          Error(
            "Не удалось сохранить. Проверьте доступ к хранилищу и лимит 500 модулей.",
          ),
        );
    });
  }
  function draw() {
    for (const b of all("[data-fav]")) {
      const on = keys.has(b.dataset.fav);
      b.hidden = !!state?.disabled;
      b.setAttribute("aria-pressed", String(on));
      b.title = on ? "Убрать из избранного" : "В избранное";
      if (b.firstElementChild?.tagName === "SPAN")
        b.firstElementChild.textContent = on ? "В избранном" : "В избранное";
    }
    for (const b of all("[data-fav-count]")) {
      b.hidden = !keys.size;
      b.textContent = keys.size;
      b.parentElement.hidden = !!state?.disabled;
    }
    for (const b of all("[data-share]"))
      b.hidden = state?.settings?.sharing === false;
    for (const b of all("[data-later]")) b.hidden = !!state?.disabled;
  }
  function localMarks() {
    const value = JSON.parse(localStorage.getItem("miro-reading") || "[]");
    return value.filter(([path]) =>
      /^\/(blog|news|forum|exchange|docs)\/[a-z0-9_/-]+$/i.test(path),
    );
  }
  async function bookmark(path, title, on) {
    if (state.signed)
      await api("bookmark", { slug: path, text: title.slice(0, 256), on });
    else {
      const rows = localMarks().filter(([key]) => key !== path);
      if (on) rows.unshift([path, title]);
      localStorage.setItem("miro-reading", JSON.stringify(rows.slice(0, 500)));
    }
    channel?.postMessage("refresh");
    await load();
  }
  const markPath = () => location.pathname.replace(/^\/[a-z]{2}\//, "/");
  async function showMark() {
    const b = $("[data-bookmark]");
    if (!b) return;
    b.hidden = !!state.disabled;
    const slug = markPath();
    const on = state.signed
      ? await api("marked", { slug })
      : localMarks().some(([key]) => key === slug);
    b.textContent = on ? "✓ Сохранено" : "＋ Сохранить";
    b.setAttribute("aria-pressed", String(on));
  }
  document.addEventListener("click", async (e) => {
    const b = e.target.closest("[data-bookmark]");
    if (!b) return;
    const title = $("h1")?.textContent.trim() || document.title;
    if (docs) {
      location.assign(
        $(".fav-head").href +
          "#read=" +
          encodeURIComponent(JSON.stringify(["/docs" + markPath(), title])),
      );
      return;
    }
    try {
      await busy;
      await bookmark(
        markPath(),
        title,
        b.getAttribute("aria-pressed") !== "true",
      );
    } catch (err) {
      error(err);
    }
  });
  const ctx = {
    bookmark,
    localMarks,
    api,
    toast,
    error,
    qr,
    draw,
    get state() {
      return state;
    },
    get keys() {
      return keys;
    },
    change,
    load,
  };
  async function load() {
    const seq = ++revision;
    if (admin) return (await import(panel)).admin(ctx, admin);
    let st = await api("state");
    let local = [];
    if (!st.disabled) {
      try {
        local = await guest();
      } catch (e) {
        if (!st.signed && $("#fav-body")) throw e;
      }
      if (st.signed && local.length) {
        try {
          await api("add", {
            account: st.account,
            slugs: local.map((x) => x.slug),
            dates: local.map((x) => x.date),
          });
        } catch (e) {
          if (!st.signed) throw e;
          toast(
            "Некоторые модули не удалось перенести. Они остались в этом браузере.",
          );
        }
        st = await api("state");
        await guest(
          "remove",
          local.filter((x) => st.slugs?.includes(x.slug)).map((x) => x.slug),
        );
      }
    }
    if (seq !== revision) return;
    state = st;
    keys = new Set(st.signed ? st.slugs : local.map((x) => x.slug));
    draw();
    await showMark();
    if ($("#fav-body") || $("[data-fav-seller]") || $("[data-cart-page]"))
      await (await import(panel)).render(ctx);
  }
  async function change(slugs, on, quiet = false) {
    if (!state) await busy;
    if (!state || state.disabled) throw Error("Избранное недоступно");
    if (slugs.some((k) => pending.has(k)))
      throw Error("Сохранение ещё не завершено");
    const before = slugs.filter((k) => keys.has(k) !== on);
    if (!before.length) return;
    for (const k of before) {
      pending.add(k);
      on ? keys.add(k) : keys.delete(k);
    }
    draw();
    try {
      if (state.signed)
        await api(
          on ? "add" : "remove",
          on ? { slugs: before } : { slug: before[0] },
        );
      else await guest(on ? "add" : "remove", before);
    } catch (e) {
      for (const k of before) on ? keys.delete(k) : keys.add(k);
      throw e;
    } finally {
      for (const k of before) pending.delete(k);
      draw();
    }
    channel?.postMessage("refresh");
    if (!quiet)
      toast(
        on ? "Добавлено в избранное" : "Удалено из избранного",
        before.length === 1 ? () => change(before, !on, true) : null,
      );
    if ($("#fav-body")) await load();
  }
  function refresh() {
    busy = load().catch((e) => {
      if ($("#fav-body")) $("#fav-body").textContent = e.message;
      else if (admin) error(e);
    });
  }
  document.addEventListener("click", async (e) => {
    const b = e.target.closest("[data-fav],[data-share],[data-later]");
    if (!b || e.defaultPrevented) return;
    e.preventDefault();
    try {
      if (b.hasAttribute("data-share")) {
        const url = new URL(
            b.dataset.share || location.pathname,
            location.origin,
          ).href,
          title =
            b.dataset.title || $("h1")?.textContent.trim() || document.title;
        if (new URL(url).origin !== location.origin) return;
        if (navigator.share && matchMedia("(pointer:coarse)").matches) {
          await navigator.share({ title, url });
          return;
        }
        (await import(panel)).share(ctx, title, url);
        return;
      }
      const slug = b.dataset.fav || b.dataset.later;
      if (!state) await busy;
      if (b.dataset.later) {
        await change([slug], true, true);
        const remove = all("[data-remove]").find(
          (r) => r.dataset.remove === slug,
        );
        if (remove) {
          try {
            sessionStorage.setItem("fav-later", slug);
          } catch {}
          remove.dataset.deferred = "1";
          remove.click();
        }
      } else await change([slug], !keys.has(slug));
    } catch (err) {
      if (err.name !== "AbortError") error(err);
    }
  });
  if (docs) return;
  let reloadTimer;
  function schedule() {
    clearTimeout(reloadTimer);
    reloadTimer = setTimeout(() => {
      if (document.hidden) return;
      if (pending.size || document.querySelector(".fav-dialog[open]")) {
        schedule();
        return;
      }
      if (document.activeElement?.closest("#fav-body")) {
        loadStateOnly().catch(error);
        return;
      }
      refresh();
    }, 400);
  }
  async function loadStateOnly() {
    const st = await api("state");
    if (!st.signed || st.account !== state?.account) {
      refresh();
      return;
    }
    state = st;
    keys = new Set(st.slugs);
    draw();
  }
  if (channel) channel.onmessage = schedule;
  document.addEventListener("miro:favorites", schedule);
  window.addEventListener("pageshow", (e) => {
    if (e.persisted) refresh();
  });
  window.addEventListener("hashchange", () => {
    if ($("#fav-body")) refresh();
  });
  document.addEventListener("htmx:after:swap", draw);
  document.addEventListener("miro:cards", draw);
  document.addEventListener("htmx:after:settle", draw);
  document.addEventListener("visibilitychange", () => {
    if (!document.hidden && !pending.size) schedule();
  });
  refresh();
  try {
    const k = sessionStorage.getItem("fav-later");
    if (k) {
      sessionStorage.removeItem("fav-later");
      toast("Модуль отложен", async () => {
        if (window.miroCartAdd([k])) location.reload();
      });
    }
  } catch {}
})();
