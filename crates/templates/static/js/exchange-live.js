(() => {
  const presets = {
    vat5: {
      title: 'Проверить ставку НДС в электронном чеке',
      summary: 'Сверьте ставку в заказе и в чеке с настройками магазина. Покажите результат на тестовых данных для оплаты и возврата.',
      min: 8500, max: 15000, days: 4,
    },
    cwv: {
      title: 'Ускорить загрузку каталога на телефоне',
      summary: 'При выборе фильтра товары появляются с задержкой. Найдите причину и сравните время загрузки до и после изменений на одной категории.',
      min: 12000, max: 22000, days: 6,
    },
    '1c': {
      title: 'Настроить обмен заказами и остатками с 1С',
      summary: 'Передавайте новые заказы в 1С, а остатки по складам — в магазин. Покажите на примере, что при повторном обмене заказ не дублируется.',
      min: 28000, max: 45000, days: 12,
    },
  };

  function setField(form, name, value) {
    const el = form?.querySelector(`[name="${name}"]`);
    if (el && value !== undefined && value !== null) {
      el.value = String(value);
    }
  }

  document.addEventListener('click', (event) => {
    const presetBtn = event.target.closest?.('.exchange-preset');
    if (presetBtn) {
      const p = presets[presetBtn.dataset.preset];
      const form = document.getElementById('exchange-create-form');
      if (p && form) {
        if (['title','summary','budget_min_rub','budget_max_rub','deadline_days'].some(key => form.elements[key]?.value.trim()) &&
            !window.confirm('Заменить описание, бюджет и срок значениями из примера?')) return;
        setField(form, 'category', {vat5:'54fz-payments',cwv:'speed-cwv','1c':'erp-1c-sync'}[presetBtn.dataset.preset]);
        setField(form, 'title', p.title);
        setField(form, 'summary', p.summary);

        setField(form, 'budget_min_rub', p.min);
        setField(form, 'budget_max_rub', p.max);
        setField(form, 'deadline_days', p.days);
      }
      return;
    }

    const applyAiBtn = event.target.closest?.('[data-apply-ai-brief]');
    if (applyAiBtn) {
      const form = document.getElementById('exchange-create-form');
      if (form) {
        setField(form, 'budget_min_rub', applyAiBtn.dataset.min);
        setField(form, 'budget_max_rub', applyAiBtn.dataset.max);
        setField(form, 'deadline_days', applyAiBtn.dataset.days);
        document.dispatchEvent(new CustomEvent('miro:toast', {
          detail: { message: 'Оценка бюджета и срока перенесена в форму задачи', tone: 'success' },
        }));
      }
      return;
    }

    const bidTplBtn = event.target.closest?.('.bid-tpl-btn');
    if (bidTplBtn) {
      const ta = document.getElementById('bid-pitch-field');
      if (ta) {
        ta.value = [ta.value.trim(), bidTplBtn.dataset.tpl].filter(Boolean).join('\n');
        ta.focus();
      }
    }
  });

  document.addEventListener('htmx:after:request', (event) => {
    const ok = Boolean(event.detail?.ctx?.response?.raw?.ok);
    if (!ok) return;
    const bidForm = event.target.closest?.('#bid-submit-form');
    if (bidForm) {
      bidForm.reset();
      document.getElementById('bid-feedback')?.replaceChildren();
    }
    const dealChatForm = event.target.closest?.('[data-deal-chat-form]');
    if (dealChatForm) {
      dealChatForm.reset();
      document.getElementById('deal-chat-feedback')?.replaceChildren();
    }
  });

  document.addEventListener('keydown', (event) => {
    if (!(event.ctrlKey || event.metaKey) || event.key !== 'Enter') return;
    const ta = event.target;
    if (!ta || ta.tagName !== 'TEXTAREA') return;
    const form = ta.closest?.('#bid-submit-form, [data-deal-chat-form]');
    if (!form) return;
    event.preventDefault();
    if (typeof form.requestSubmit === 'function') form.requestSubmit();
    else form.submit();
  });

  const roomControllers = [];
  function openRoomWs(path, onFrame) {
    if (typeof WebSocket !== 'function') return;
    let sock = null;
    let timer = null;
    let attempt = 0;
    let closed = false;

    function clearTimer() {
      if (timer !== null) {
        clearTimeout(timer);
        timer = null;
      }
    }

    function connect() {
      if (closed || document.hidden) return;
      if (sock && (sock.readyState === WebSocket.OPEN || sock.readyState === WebSocket.CONNECTING)) return;
      clearTimer();
      const proto = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
      let next;
      try {
        next = new WebSocket(`${proto}//${window.location.host}${path}`);
      } catch {
        scheduleReconnect();
        return;
      }
      sock = next;
      next.onopen = () => {
        if (sock === next) attempt = 0;
      };
      next.onmessage = (event) => {
        if (sock !== next) return;
        let frame;
        try { frame = JSON.parse(event.data); } catch { return; }
        if (frame && typeof frame.type === 'string') onFrame(frame);
      };
      next.onclose = () => {
        if (sock !== next) return;
        sock = null;
        if (!closed && !document.hidden) scheduleReconnect();
      };
    }

    function scheduleReconnect() {
      if (closed || document.hidden || timer !== null) return;
      const base = Math.min(30000, 1500 * Math.pow(2, Math.min(attempt, 5)));
      const jitter = Math.floor(Math.random() * 600);
      attempt += 1;
      timer = window.setTimeout(() => {
        timer = null;
        connect();
      }, base + jitter);
    }

    function pause() {
      clearTimer();
      if (sock) {
        const old = sock;
        sock = null;
        try { old.close(1000); } catch {}
      }
    }

    function dispose() {
      closed = true;
      pause();
    }

    roomControllers.push({ connect, pause, dispose });
    if (!document.hidden) connect();
  }

  function closeAll() {
    for (const ctrl of roomControllers) ctrl.dispose();
    roomControllers.length = 0;
  }

  document.addEventListener('visibilitychange', () => {
    for (const ctrl of roomControllers) {
      if (document.hidden) ctrl.pause();
      else ctrl.connect();
    }
  });
  window.addEventListener('online', () => {
    if (document.hidden) return;
    for (const ctrl of roomControllers) ctrl.connect();
  });

  // 1) Public Exchange Feed WS
  const feedEl = document.querySelector('[data-exchange-feed]');
  if (feedEl) {
    openRoomWs('/exchange/ws/feed', (frame) => {
      if (frame.type === 'task_created' && frame.slug) {
        if (!feedEl.querySelector(`[data-task-slug="${CSS.escape(frame.slug)}"]`)) {
          const article = document.createElement('article');
          article.className = 'p-5 space-y-2 hover:bg-stone-50/60 transition-colors';
          article.dataset.taskSlug = frame.slug;
          const top = document.createElement('div');
          top.className = 'flex flex-col sm:flex-row sm:items-start justify-between gap-3 sm:flex-nowrap';
          const link = document.createElement('a');
          link.href = `/exchange/tasks/${encodeURIComponent(frame.slug)}`;
          link.className = 'min-w-0 flex-1 text-base font-bold text-(--ink) hover:text-(--accent) leading-snug';
          link.textContent = frame.title || '';
          const budget = document.createElement('span');
          budget.className = 'font-mono text-sm font-extrabold text-(--ink) tabular-nums whitespace-nowrap shrink-0 sm:text-right';
          budget.textContent = frame.budget_label || '';
          top.append(link, budget);
          const meta = document.createElement('p');
          meta.className = 'text-xs text-(--muted) font-mono tabular-nums';
          meta.textContent = `${frame.oc_version || 'OpenCart'} · только что${frame.is_urgent ? ' · Срочный' : ''}`;
          article.append(top, meta);
          feedEl.prepend(article);
          document.dispatchEvent(new CustomEvent('miro:toast', {
            detail: {
              message: `Новая задача: ${frame.title}`,
              href: link.href,
              tone: 'info',
            },
          }));
        }
      } else if (frame.type === 'bid_count_updated' && frame.slug) {
        const badge = feedEl.querySelector(`[data-task-bids="${CSS.escape(frame.slug)}"]`);
        if (badge) badge.textContent = `Откликов: ${frame.bids_count}`;
      } else if (frame.type === 'task_closed' && frame.slug) {
        const card = feedEl.querySelector(`[data-task-slug="${CSS.escape(frame.slug)}"]`);
        if (card) card.classList.add('opacity-60');
      }
    });
  }

  // 2) Exchange Task Room WS
  const taskWrap = document.querySelector('[data-exchange-task-slug]');
  if (taskWrap) {
    const slug = taskWrap.dataset.exchangeTaskSlug;
    openRoomWs(`/exchange/ws/tasks/${encodeURIComponent(slug)}`, (frame) => {
      if (frame.type === 'bid_added') {
        const already = frame.id && document.querySelector(`[data-bid-id="${CSS.escape(frame.id)}"]`);
        if (!already && typeof window.htmx?.ajax === 'function') {
          window.htmx.ajax('GET', window.location.pathname, {
            target: '#exchange-task-bids-block',
            select: '#exchange-task-bids-block',
            swap: 'outerMorph transition:true',
          });
          document.dispatchEvent(new CustomEvent('miro:toast', {
            detail: { message: `Новый отклик от ${frame.executor_name || 'исполнителя'}`, tone: 'info' },
          }));
        }
      } else if (frame.type === 'status_changed') {
        document.dispatchEvent(new CustomEvent('miro:toast', {
          detail: {
            message: 'По задаче выбрали исполнителя — открыта сделка',
            href: frame.deal_url || '',
            tone: 'success',
          },
        }));
      }
    });
  }

  // 3) Exchange Deal Room WS
  const dealWrap = document.querySelector('[data-deal-id]');
  if (dealWrap && document.querySelector('[data-deal-chat-list]')) {
    const dealId = dealWrap.dataset.dealId;
    openRoomWs(`/exchange/ws/deals/${encodeURIComponent(dealId)}`, (frame) => {
      if (frame.type === 'presence') {
        const badge = document.querySelector('[data-deal-presence]');
        if (badge) {
          const n = Number(frame.viewers || 1);
          badge.textContent = n > 1 ? `Онлайн в сделке: ${n}` : 'Вы в сделке';
        }
      } else if (frame.type === 'message_added' && frame.id) {
        const list = document.querySelector('[data-deal-chat-list]');
        if (!list || document.getElementById(`deal-msg-${frame.id}`)) return;
        const empty = document.querySelector('[data-deal-chat-empty]');
        if (empty) empty.remove();
        const li = document.createElement('li');
        li.id = `deal-msg-${frame.id}`;
        li.dataset.dealMsgId = frame.id;
        li.className = 'rounded-xl p-3 text-sm max-w-[90%] border border-(--border) bg-stone-50';
        const top = document.createElement('div');
        top.className = 'flex flex-wrap items-center justify-between gap-2 text-xs text-(--muted)';
        const left = document.createElement('div');
        left.className = 'flex flex-wrap items-center gap-2';
        const who = document.createElement('strong');
        who.className = 'font-semibold text-(--ink)';
        who.textContent = frame.sender_name || 'Участник';
        left.append(who);
        if (frame.origin_channel && frame.origin_channel !== 'web') {
          const badge = document.createElement('span');
          badge.className = 'rounded border border-sky-200 bg-sky-50 px-1.5 py-0.5 text-[11px] font-medium text-sky-800';
          badge.textContent = frame.origin_channel;
          left.append(badge);
        }
        if (frame.contact_leak_flagged) {
          const leak = document.createElement('span');
          leak.className = 'rounded border border-amber-200 bg-amber-50 px-1.5 py-0.5 text-[11px] font-medium text-amber-800';
          leak.textContent = 'Фильтр контактов';
          left.append(leak);
        }
        const when = document.createElement('span');
        when.className = 'font-mono text-[11px] tabular-nums';
        when.textContent = frame.written_at || '';
        top.append(left, when);
        const p = document.createElement('p');
        p.className = 'mt-1.5 whitespace-pre-wrap break-words text-sm text-(--ink)';
        p.textContent = frame.body || '';
        li.append(top, p);
        list.append(li);
        li.scrollIntoView({ behavior: 'smooth', block: 'nearest' });
      } else if (frame.type === 'milestone_updated' || frame.type === 'sync') {
        if (typeof window.htmx?.ajax === 'function') {
          window.htmx.ajax('GET', window.location.pathname, {
            target: '#exchange-deal-milestones-block',
            select: '#exchange-deal-milestones-block',
            swap: 'outerMorph transition:true',
          });
        }
      }
    });
  }

  window.addEventListener('pagehide', closeAll);
})();

document.addEventListener('change', async event => {
  const input = event.target;
  if (!input.matches('[data-brief-file]')) return;
  const file = input.files[0];
  if (!file) return;
  const form = input.form;
  const output = form.elements.brief;
  const status = form.querySelector('[data-brief-status]');
  input.value = '';
  try {
    if (!/\.(txt|md)$/i.test(file.name) || file.size > 96000) throw Error();
    const text = new TextDecoder('utf-8', { fatal: true }).decode(await file.arrayBuffer()).trim();
    if (!text || /[\x00-\x08\x0b-\x1f]/.test(text.replace(/\r/g, ''))) throw Error();
    const combined = [output.value, text].filter(Boolean).join('\n\n');
    if (combined.length > output.maxLength) throw Error();
    output.value = combined;
    status.textContent = 'Текст добавлен. Проверьте его перед публикацией.';
    output.focus();
  } catch {
    status.textContent = 'Не удалось добавить текст. Проверьте формат, кодировку и лимит в 24 000 символов.';
  }
});
