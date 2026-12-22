(() => {
  const box = document.querySelector('[data-batch]');
  if (!box) return;
  const get = (q) => box.querySelector(q);
  const el = (tag, text = '', cls = '') => {
    const n = document.createElement(tag);
    n.textContent = text;
    n.className = cls;
    return n;
  };
  const btn = (text, click) => {
    const b = el('button', text, 'admin-link');
    b.type = 'button';
    b.onclick = click;
    return b;
  };
  const file = get('[type=file]'),
    status = get('[role=status]'),
    category = get('[data-category]'),
    source = get('[data-source]'),
    save = get('[data-start]'),
    rights = get('[data-rights]'),
    list = get('ol');
  let rows = [],
    revision = 0,
    busy = false,
    timer,
    tick = 0;
  box.hidden = false;
  const download = (csv) => {
    const row = {
      slug: 'demo-delivery',
      title: 'Расчёт доставки',
      summary: 'Срок доставки в корзине.',
      content: 'Выберите регион и способ доставки.',
      price: '1200.00',
    };
    const a = el('a');
    a.href = URL.createObjectURL(
      new Blob([
        csv
          ? '\uFEFF' +
            Object.keys(row).join(';') +
            '\r\n' +
            Object.values(row).join(';')
          : JSON.stringify([row], null, 2),
      ]),
    );
    a.download = 'modules.' + (csv ? 'csv' : 'json');
    a.click();
    setTimeout(() => URL.revokeObjectURL(a.href), 1000);
  };
  get('[data-example]').onclick = () => download(false);
  get('[data-csv]').onclick = () => download(true);
  function csv(text) {
    const delimiter = text.split(/\r?\n/, 1)[0].includes(';') ? ';' : ',';
    const result = [];
    let row = [],
      value = '',
      quoted = false,
      closed = false;
    for (let i = 0; i < text.length; i++) {
      const c = text[i];
      if (quoted) {
        if (c !== '"') value += c;
        else if (text[i + 1] === '"') {
          value += c;
          i++;
        } else {
          quoted = false;
          closed = true;
        }
      } else if (c === delimiter || c === '\n' || c === '\r') {
        row.push(value);
        value = '';
        closed = false;
        if (row.length > 30) throw Error();
        if (c !== delimiter) {
          if (row.some(Boolean)) result.push(row);
          row = [];
          if (result.length > 31) throw Error();
        }
      } else if (c === '"' && !value && !closed) quoted = true;
      else if (c === '"' || closed) throw Error();
      else value += c;
    }
    if (quoted) throw Error();
    if (value || row.length) result.push([...row, value]);
    const keys = result.shift().map((x) => x.trim());
    if (new Set(keys).size !== keys.length) throw Error();
    return result.map((values) => {
      if (values.length !== keys.length) throw Error();
      return Object.fromEntries(keys.map((key, i) => [key, values[i]]));
    });
  }
  function update() {
    const selected = rows.filter((r) => r.check.checked);
    save.disabled =
      busy ||
      !rights.checked ||
      !selected.length ||
      selected.some((r) => !r.cat.value && !category.value);
    save.textContent = busy
      ? 'Отправляем…'
      : 'Создать черновики' + (selected.length ? ' · ' + selected.length : '');
  }
  box.addEventListener('change', update);
  const live = get('[data-live]');
  function showLive() {
    live.hidden = !source.selectedOptions[0]?.text.startsWith(
      'https://liveopencart.ru/',
    );
  }
  function clear() {
    for (const node of [
      rights.closest('label'),
      category.closest('label'),
      save,
    ])
      node.hidden = false;
    ++revision;
    rows = [];
    list.replaceChildren();
    rights.checked = false;
    update();
  }
  source.onchange = () => {
    clear();
    file.value = '';
    showLive();
    status.textContent = '';
  };
  live.onclick = async () => {
    clear();
    file.value = '';
    const seq = revision;
    live.disabled = true;
    status.textContent = 'Проверяем профиль, цены и совместимость…';
    try {
      const r = await fetch('/seller/imports/live', {
        method: 'POST',
        redirect: 'error',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ id: source.value }),
      });
      if (!r.ok) throw Error();
      const data = await r.json();
      if (revision !== seq) return;
      if (!data.modules.length) {
        status.textContent = data.total
          ? 'Не удалось разобрать карточки. Данные не сохранены.'
          : 'На первой странице нет доступных модулей.';
        return;
      }
      display(data.modules, true);
      status.textContent +=
        ' Ссылок — ' +
        data.total +
        ' · ошибок — ' +
        data.errors.length +
        ' · пропущено — ' +
        data.skipped +
        '.';
    } catch {
      if (revision === seq)
        status.textContent =
          'Нет результата. Проверьте профиль или повторите через две минуты.';
    } finally {
      live.disabled = false;
    }
  };
  file.onchange = async () => {
    clear();
    const seq = revision;
    const f = file.files[0];
    if (!f) return;
    try {
      const zip = /\.zip$/i.test(f.name);
      if (!zip && f.size > 262144) throw Error();
      const text = new TextDecoder('utf-8', { fatal: true }).decode(
        zip
          ? await (await import(box.dataset.zip)).manifest(f)
          : await f.arrayBuffer(),
      );
      if (seq !== revision) return;
      const parsed = /\.csv$/i.test(f.name) ? csv(text) : JSON.parse(text);
      const data = Array.isArray(parsed) ? parsed : parsed.modules;
      display(data);
    } catch {
      if (seq === revision)
        status.textContent =
          'Проверьте размер, кодировку UTF-8 и число карточек (1–30). В ZIP нужен manifest.json до 256 КБ в корне.';
    }
    update();
  };
  const rub = (n) => Number(n).toLocaleString('ru-RU') + '\u00a0₽';
  function evidence(row, li) {
    const heading = el('details', '', 'transfer-check');
    const summary = el('summary');
    const c = row.candidates?.[0];
    if (c && /^\/static\/products\/[a-z0-9._-]+\.avif$/.test(c.cover)) {
      const image = el('img');
      image.alt = '';
      image.src = c.cover;
      image.loading = 'lazy';
      summary.append(image);
    }
    const label = el('span');
    label.append(
      el(
        'strong',
        row.trial
          ? 'Пробная версия · ' + (c?.title || row.title)
          : c?.title || row.title,
      ),
    );
    const text = row.trial
      ? 'Проверить условия пробного периода'
      : !c
        ? 'Проверить цену и описание'
        : c.status === 'draft'
          ? 'Уже есть черновик'
          : c.status === 'published'
            ? 'Уже на витрине'
            : 'Карточка существует';
    const comparePrice =
      c && row.effective != null
        ? Math.round(Number(row.effective) * 100) === c.effective &&
          Math.round(Number(row.price) * 100) === c.price
          ? ' · цены совпадают'
          : ' · проверьте цены'
        : '';
    label.append(el('small', text + comparePrice));
    summary.append(
      label,
      el(
        'b',
        row.trial
          ? 'Пробная'
          : row.effective == null
            ? 'Без цены'
            : rub(row.effective),
      ),
    );
    heading.append(summary);
    const body = el('div', '', 'transfer-body');
    const line = (label, text) => {
      const p = el('p');
      p.append(el('strong', label + ' · '), String(text));
      body.append(p);
    };
    line('LiveOpenCart', row.title);
    if (row.price != null)
      line(
        'Цена источника',
        rub(row.price) +
          (row.special ? ' · по акции ' + rub(row.effective) : ''),
      );
    if (row.trial)
      line(
        'Условия',
        'Ограниченный доступ. Не создавать бесплатную бессрочную лицензию.',
      );
    if (row.cms?.length) line('Сборки источника', row.cms.join(', '));
    if (row.php?.length) line('PHP в источнике', row.php.join(', '));
    if (row.unmatched?.length)
      line('Нет точного соответствия', row.unmatched.join(', '));
    if (row.changes) line('Из истории обновлений', row.changes.slice(0, 200));
    for (const local of row.candidates || []) {
      line(
        local.reason,
        local.title + ' · ' + (local.version || 'версия не задана'),
      );
      line(
        'У нас',
        rub(local.price / 100) +
          (local.price !== local.effective
            ? ' · по акции ' + rub(local.effective / 100)
            : ''),
      );
      line('PHP у нас', local.php?.join(', ') || 'Не указано');
      line(
        'Материалы',
        'Галерея — ' +
          local.gallery +
          ' · одобренных релизов — ' +
          local.releases,
      );
      if (local.cms?.length) line('Сборки у нас', local.cms.join(', '));
      if (local.check_versions?.length)
        line('Сверить отчёт сканера',local.check_versions.join(', '));
      if (!local.releases)
        line('До публикации', 'Проверьте дистрибутив и его версию.');
      line('Документация', local.docs?.join(' • ') || 'Нет страниц');
      if (/^[a-f0-9-]{36}$/.test(local.id))
        for (const [path, name] of [
          ['', 'Открыть карточку'],
          ['/docs', 'Документация'],
        ]) {
          const a = el('a', name + ' ↗', 'admin-link');
          a.href = '/seller/modules/' + local.id + path;
          a.target = '_blank';
          a.rel = 'noopener';
          body.append(a);
        }
    }
    const original = (url, label) => {
      if (
        !/^https:\/\/liveopencart\.ru\/(?:image\/data\/products|opencart-moduli-shablony\/moduli)\//.test(
          url,
        )
      )
        return;
      const a = el('a', label + ' ↗', 'admin-link');
      a.href = url;
      a.rel = 'noopener noreferrer';
      a.target = '_blank';
      body.append(a);
    };
    original(row.source_url, 'Источник');
    (row.images || [])
      .slice(0, 20)
      .forEach((url, i) => original(url, 'Фото ' + (i + 1)));
    if (row.changes?.length > 200)
      line('Подробности', 'Откройте ссылку на источник для полной истории.');
    const full = el('details');
    full.append(
      el('summary', 'Описание на площадке'),
      el('p', row.content.replace(/<[^<>]{1,512}>/g, ' ').replace(/\s+/g, ' ')),
    );
    body.append(full);
    heading.append(body);
    li.append(heading);
  }
  function display(data, fromLive = false) {
    let compared = 0;
    if (!Array.isArray(data) || !data.length || data.length > 30) throw Error();
    const seen = new Set();
    for (const [i, row] of data.entries()) {
      const li = el('li', '', 'border-t py-3 wrap-anywhere');
      list.append(li);
      try {
        if (fromLive && (row.review_only || row.matches?.length)) {
          evidence(row, li);
          compared++;
          continue;
        }
        const { slug, title, summary, content, price } = row;
        if (
          ![title, summary, content, slug].every(
            (x) => typeof x === 'string' && x.trim(),
          ) ||
          !/^[a-z0-9]+(-[a-z0-9]+)*$/.test(slug) ||
          slug.length > 80 ||
          seen.has(slug) ||
          !['number', 'string'].includes(typeof price) ||
          !/^\d{1,7}([.,]\d{1,2})?$/.test(price)
        )
          throw Error();
        const item = {
          slug,
          title,
          summary,
          content,
          price: String(price),
          search_title: row.search_title || title,
          search_description: row.search_description || summary,
        };
        for (const k of ['external_id', 'video_url', 'faq'])
          if (row[k]) item[k] = String(row[k]);
        if (row.test_copy !== undefined && row.test_copy !== '') {
          if (!['true', 'false'].includes(String(row.test_copy))) throw Error();
          item.test_copy = String(row.test_copy) === 'true';
        }
        if (row.specs) {
          const ids = Array.isArray(row.specs)
            ? row.specs
            : JSON.parse(row.specs);
          if (!Array.isArray(ids) || !ids.every(Number.isSafeInteger))
            throw Error();
          item.specs = JSON.stringify(ids);
        }
        const check = el('input');
        check.type = 'checkbox';
        check.checked = true;
        const label = el('label', '', 'flex items-center gap-2 font-semibold');
        label.append(
          check,
          title +
            ' · ' +
            (Number(item.price.replace(',', '.')) === 0
              ? 'Бесплатно'
              : Number(item.price.replace(',', '.')).toLocaleString('ru-RU') +
                '\u00a0₽'),
        );
        const detail = el('details');
        detail.append(
          el(
            'summary',
            'Проверить описание и раздел',
            'admin-link cursor-pointer',
          ),
          el('p', '/module/' + slug),
          el('p', summary),
          el(
            'p',
            content.replace(/<[^<>]{1,512}>/g, ' ').replace(/[ \t]+/g, ' '),
            'whitespace-pre-wrap my-3',
          ),
        );
        if (item.specs) {
          const labels = JSON.parse(item.specs).map(
            (id) =>
              document
                .querySelector('[data-spec][value="' + id + '"]')
                ?.closest('label')
                ?.textContent.trim() || '№ ' + id,
          );
          if (labels.length)
            detail.append(el('p', 'Характеристики · ' + labels.join(', ')));
        }
        const cat = category.cloneNode(true);
        cat.removeAttribute('data-category');
        cat.setAttribute('aria-label', 'Раздел для ' + title);
        cat.options[0].text = 'Как у всей партии';
        cat.selectedIndex = 0;
        if (row.category) {
          const match = [...cat.options].filter(
            (o) =>
              o.value &&
              o.text.trim().toLowerCase() ===
                String(row.category).trim().toLowerCase(),
          );
          if (match.length === 1) cat.value = match[0].value;
          else {
            check.checked = false;
            detail.open = true;
            detail.append(
              el(
                'p',
                'Уточните раздел «' + row.category + '» и отметьте карточку.',
              ),
            );
          }
        }
        if (Array.isArray(row.matches) && row.matches.length) {
          check.checked = false;
          check.disabled = true;
          detail.open = true;
          detail.append(
            el(
              'p',
              'Возможное совпадение в вашем каталоге — ' +
                row.matches.join(', ') +
                '. Повторное создание пропущено.',
            ),
          );
        }
        if (Array.isArray(row.unmatched) && row.unmatched.length) {
          check.checked = false;
          detail.open = true;
          detail.append(
            el(
              'p',
              'В справочнике нет совпадения для ' +
                row.unmatched.join(', ') +
                '. Эти версии не попадут в черновик.',
            ),
          );
        }
        detail.append(cat);
        li.append(label, detail);
        rows.push({ item, check, cat });
        seen.add(slug);
      } catch {
        li.textContent =
          'Строка ' +
          (i + 1) +
          ' пропущена. Проверьте поля и уникальность адреса.';
      }
    }
    status.textContent =
      (compared ? 'Для сравнения — ' + compared + '. ' : '') +
      'Новых карточек — ' +
      rows.length +
      '.';
    for (const node of [
      rights.closest('label'),
      category.closest('label'),
      save,
    ])
      node.hidden = compared > 0 && !rows.length;
    update();
  }
  async function api(body) {
    const r = await fetch('/seller/imports', {
      cache: 'no-store',
      redirect: 'error',
      ...(body
        ? {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify(body),
          }
        : {}),
    });
    if (!r.ok) throw Error();
    return r.json();
  }
  async function refresh() {
    clearTimeout(timer);
    const id = ++tick;
    try {
      const data = await api();
      if (id !== tick) return;
      const old = source.value,
        claims = get('[data-claims]');
      claims.replaceChildren();
      source.length = 1;
      for (const s of data.sources) {
        if (s.phase === 'verified') source.add(new Option(s.address, s.id));
        const li = el(
          'li',
          s.address +
            ' · ' +
            {
              pending: 'На проверке',
              verified: 'Подтверждён',
              revoked: 'Отозван',
            }[s.phase],
          'wrap-anywhere',
        );
        if (
          s.phase === 'pending' &&
          s.address.startsWith('https://liveopencart.ru/')
        ) {
          if (s.proved)
            li.append(
              el(
                'p',
                'Управление подтверждено. Код можно убрать из профиля. Ожидается решение администрации.',
              ),
            );
          else {
            if (s.token)
              li.append(
                el(
                  'p',
                  'Поместите код отдельной строкой в описание профиля. Он действует 20 минут с момента выдачи.',
                ),
                el('code', 'miro-verify-' + s.token),
              );
            li.append(
              btn(
                s.token ? 'Проверить код' : 'Получить код для профиля',
                async () => {
                  try {
                    const r = await fetch('/seller/imports/proof', {
                      method: 'POST',
                      redirect: 'error',
                      headers: { 'Content-Type': 'application/json' },
                      body: JSON.stringify({ id: s.id, issue: !s.token }),
                    });
                    if (!r.ok) throw Error();
                    status.textContent = s.token
                      ? 'Код подтверждён.'
                      : 'Код добавлен к заявке.';
                  } catch {
                    status.textContent =
                      'Проверка не завершена. Проверьте код и повторите через минуту.';
                  }
                  await refresh();
                },
              ),
            );
          }
        }
        if (s.phase !== 'revoked')
          li.append(
            btn('Отозвать', () => {
              if (confirm('Отозвать источник и остановить перенос из него?'))
                send({ action: 'revoke', id: s.id });
            }),
          );
        claims.append(li);
      }
      if (old) {
        source.value = old;
        if (!source.value) {
          clear();
          status.textContent = 'Проверьте источник.';
          update();
        }
      }
      showLive();
      const history = get('[data-history]');
      history.hidden = !data.rows.length;
      const ul = history.querySelector('ul');
      ul.replaceChildren();
      const batches = new Set();
      for (const r of data.rows) {
        const li = el(
          'li',
          r.title +
            ' · ' +
            (r.notice ||
              {
                queued: 'В очереди',
                saved: 'Черновик создан',
                cancelled: 'Отменено',
              }[r.phase]),
          'wrap-anywhere border-t py-3',
        );
        if (r.module) {
          const a = el('a', 'Открыть →', 'admin-link');
          a.href = '/seller/modules/' + encodeURIComponent(r.module);
          li.append(a);
        }
        if (r.phase === 'queued' && !batches.has(r.batch)) {
          batches.add(r.batch);
          li.append(
            btn('Отменить остаток партии', () =>
              send({ action: 'cancel', batch: r.batch }),
            ),
          );
        }
        ul.append(li);
      }
      if (batches.size && box.open && !document.hidden)
        timer = setTimeout(refresh, 2500);
    } catch {
      status.textContent =
        'Не удалось обновить историю. Закройте и снова откройте перенос.';
    }
  }
  async function send(body) {
    if (busy) return;
    busy = true;
    file.disabled =
      source.disabled =
      category.disabled =
      rights.disabled =
      live.disabled =
        true;
    const locked = [...list.querySelectorAll('input:enabled,select:enabled')];
    for (const input of locked) input.disabled = true;
    update();
    try {
      if (
        body.action === 'start' &&
        new Blob([JSON.stringify(body)]).size > 524288
      ) {
        status.textContent =
          'Партия превышает 512 КБ. Снимите отметки с части карточек.';
        return;
      }
      await api(body);
      if (body.action === 'start') {
        rows = rows.filter((r) => {
          if (!r.check.checked) return true;
          r.check.closest('li').remove();
          return false;
        });
        file.value = '';
        rights.checked = false;
      }
      if (body.action === 'claim') get('[data-address]').value = '';
      status.textContent =
        body.action === 'start'
          ? 'Задание принято. Результаты появятся ниже.'
          : 'Запрос обработан.';
      await refresh();
    } catch {
      status.textContent =
        'Нет подтверждения. Проверьте историю, адрес источника и лимит 120 карточек в час.';
    } finally {
      busy = false;
      file.disabled =
        source.disabled =
        category.disabled =
        rights.disabled =
        live.disabled =
          false;
      for (const input of locked) input.disabled = false;
      update();
    }
  }
  get('[data-claim]').onclick = () =>
    send({ action: 'claim', address: get('[data-address]').value.trim() });
  save.onclick = () => {
    if (!save.disabled)
      send({
        action: 'start',
        source: source.value || null,
        rights: rights.checked,
        rows: rows
          .filter((r) => r.check.checked)
          .map((r) => ({
            ...r.item,
            category_id: r.cat.value || category.value,
          })),
      });
  };
  document.addEventListener('visibilitychange', () => {
    if (document.hidden) clearTimeout(timer);
    else if (box.open) refresh();
  });
  box.ontoggle = () => {
    if (box.open) refresh();
    else clearTimeout(timer);
  };
  window.addEventListener('hashchange', () => {
    if (location.hash === '#transfer') box.open = true;
  });
  if (location.hash === '#transfer') {
    box.open = true;
    box.scrollIntoView();
  }
})();
