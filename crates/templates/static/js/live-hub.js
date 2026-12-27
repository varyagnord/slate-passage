(() => {
  const progressBar = document.getElementById('hx-top-progress');
  const toastStack = document.getElementById('live-toast-stack');
  let activeRequests = 0;
  let progressTimer = null;

  function showProgress() {
    if (!progressBar) return;
    activeRequests += 1;
    if (progressTimer !== null) {
      clearTimeout(progressTimer);
      progressTimer = null;
    }
    progressBar.classList.remove('is-finishing');
    progressBar.classList.add('is-active');
  }

  function hideProgress() {
    if (!progressBar) return;
    activeRequests = Math.max(0, activeRequests - 1);
    if (activeRequests > 0) return;
    progressBar.classList.remove('is-active');
    progressBar.classList.add('is-finishing');
    progressTimer = window.setTimeout(() => {
      progressBar.classList.remove('is-finishing');
      progressTimer = null;
    }, 220);
  }

  document.addEventListener('htmx:before:request', showProgress);
  document.addEventListener('htmx:after:request', hideProgress);

  function showToast(message, tone = 'info', href = '') {
    if (!toastStack || !message) return;
    const item = document.createElement('div');
    item.className = 'live-toast';
    item.dataset.tone = tone;
    item.setAttribute('role', 'status');

    const bodyWrap = document.createElement('div');
    bodyWrap.className = 'min-w-0 flex-1 space-y-1';
    if (href) {
      const link = document.createElement('a');
      link.href = href;
      link.className = 'font-medium underline-offset-2 hover:underline block';
      link.textContent = String(message);
      bodyWrap.append(link);
    } else {
      const p = document.createElement('p');
      p.className = 'font-medium';
      p.textContent = String(message);
      bodyWrap.append(p);
    }

    const closeBtn = document.createElement('button');
    closeBtn.type = 'button';
    closeBtn.className = 'shrink-0 text-base leading-none opacity-65 hover:opacity-100 px-1';
    closeBtn.setAttribute('aria-label', 'Закрыть уведомление');
    closeBtn.textContent = '×';
    closeBtn.addEventListener('click', () => item.remove());

    item.append(bodyWrap, closeBtn);
    toastStack.append(item);
    while (toastStack.children.length > 4) {
      toastStack.firstElementChild?.remove();
    }
    window.setTimeout(() => {
      if (item.isConnected) item.remove();
    }, 4800);
  }

  function handleToastEvent(event) {
    const detail = event.detail;
    if (!detail) return;
    if (typeof detail === 'string') {
      showToast(detail, 'info');
      return;
    }
    const msg = detail.message || detail.title || '';
    const tone = detail.tone || detail.kind || 'info';
    const href = typeof detail.href === 'string' ? detail.href : '';
    if (msg) showToast(msg, tone, href);
  }

  document.addEventListener('miro:toast', handleToastEvent);

  function updateCounters(payload) {
    const dm = Number(payload.dm_unread || 0);
    const forum = Number(payload.forum_unread || 0);
    const exchange = Number(payload.exchange_active || 0);
    const inbox = Number(payload.inbox_unread || 0);
    const map = {
      dm,
      forum,
      exchange,
      inbox,
      total: dm + forum + exchange + inbox,
    };
    for (const [key, count] of Object.entries(map)) {
      for (const el of document.querySelectorAll(`[data-live-counter="${key}"]`)) {
        el.textContent = count > 99 ? '99+' : String(count);
        el.hidden = count <= 0;
      }
    }
    if (typeof navigator !== 'undefined' && navigator.setAppBadge && navigator.clearAppBadge) {
      if (map.total > 0) navigator.setAppBadge(map.total).catch(() => {});
      else navigator.clearAppBadge().catch(() => {});
    }
  }

  function handleInboxBump(payload) {
    const list = document.getElementById('seller-inbox-list');
    if (!list || !payload?.thread_id) return;
    const href = `/seller/messages/${encodeURIComponent(payload.thread_id)}`;
    let row = list.querySelector(`li[data-thread-id="${CSS.escape(payload.thread_id)}"]`);
    if (!row) {
      const empty = list.querySelector('[data-inbox-empty]');
      if (empty) empty.remove();
      row = document.createElement('li');
      row.dataset.threadId = payload.thread_id;
      const link = document.createElement('a');
      link.className = 'block rounded py-3 hover:text-(--accent) focus-visible:outline-(--accent)';
      link.href = href;
      const top = document.createElement('div');
      top.className = 'flex flex-wrap items-baseline justify-between gap-x-3';
      const title = document.createElement('strong');
      title.textContent = payload.module_title || 'Диалог';
      const time = document.createElement('time');
      time.className = 'text-sm text-(--muted)';
      time.textContent = payload.updated_at || '';
      top.append(title, time);
      const excerpt = document.createElement('p');
      excerpt.className = 'mt-1 truncate text-sm text-(--muted)';
      excerpt.textContent = payload.excerpt || '';
      link.append(top, excerpt);
      row.append(link);
    } else {
      const time = row.querySelector('time');
      if (time && payload.updated_at) time.textContent = payload.updated_at;
      const excerpt = row.querySelector('p');
      if (excerpt && payload.excerpt) excerpt.textContent = payload.excerpt;
    }
    row.classList.toggle('font-semibold', Boolean(payload.unread));
    list.prepend(row);
  }

  let liveWs = null;
  let liveTimer = null;
  let liveBackoff = 1500;
  window.__miroLiveWsOpen = false;

  function emitLiveWsState(open) {
    window.__miroLiveWsOpen = open;
    document.dispatchEvent(new CustomEvent('miro:live-ws-state', { detail: { open } }));
  }

  function connectUserLive() {
    if (document.body?.dataset.userSignedIn !== '1' || typeof WebSocket !== 'function' || document.hidden) {
      return;
    }
    if (liveWs && (liveWs.readyState === WebSocket.OPEN || liveWs.readyState === WebSocket.CONNECTING)) {
      return;
    }
    const proto = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
    let sock;
    try {
      sock = new WebSocket(`${proto}//${window.location.host}/ws/live`);
    } catch {
      return;
    }
    liveWs = sock;
    sock.onopen = () => {
      if (liveWs !== sock) return;
      liveBackoff = 1500;
      // Reconcile progress missed between sockets. Share an in-flight initial GET.
      emitLiveWsState(true);
      if (importPollTimer !== null) clearTimeout(importPollTimer);
      importPollTimer = null;
      if (lastImportActive && !importRequest) pollImportBanner();
    };
    sock.onmessage = (event) => {
      if (liveWs !== sock) return;
      let frame;
      try { frame = JSON.parse(event.data); } catch { return; }
      if (!frame || typeof frame.type !== 'string') return;
      if (frame.type === 'favorites_changed') { document.dispatchEvent(new Event('miro:favorites')); return; }
      if (frame.type === 'unread_sync') {
        updateCounters(frame);
        document.dispatchEvent(new CustomEvent('miro:unread-sync', { detail: frame }));
        if (document.querySelector('[data-notif-bell][open]') && document.getElementById('notif-bell-body') && typeof window.htmx?.ajax === 'function') {
          window.htmx.ajax('GET', '/api/v1/notifications/panel', {
            target: '#notif-bell-body',
            swap: 'innerHTML',
          });
        }
      } else if (frame.type === 'toast_notice') {
        showToast(frame.title || 'Новое событие', frame.kind || 'info', frame.href || '');
      } else if (frame.type === 'inbox_bump') {
        handleInboxBump(frame);
        document.dispatchEvent(new Event('miro:inbox'));
      } else if (frame.type === 'import_progress') {
        stopImportPoll();
        renderImportBanner(Number(frame.queued || 0) > 0 ? frame : null);
        document.dispatchEvent(new CustomEvent('miro:import-ws', { detail: frame }));
      } else if (frame.type === 'import_finished') {
        stopImportPoll();
        // Backend sends a dedicated ToastNotice alongside import_finished, so suppress duplicate banner toast
        lastImportActive = false;
        renderImportBanner(null);
        document.dispatchEvent(new CustomEvent('miro:import-ws-done', { detail: frame }));
      }
    };
    sock.onclose = () => {
      if (liveWs !== sock) return;
      liveWs = null;
      emitLiveWsState(false);
      if (document.hidden) return;
      if (lastImportActive || (() => { try { return sessionStorage.getItem('miro_import_active') === '1'; } catch { return false; } })()) {
        pollImportBanner();
      }
      const delay = Math.min(20000, liveBackoff) + Math.floor(Math.random() * 400);
      liveBackoff = Math.min(20000, liveBackoff * 2);
      liveTimer = window.setTimeout(() => {
        liveTimer = null;
        connectUserLive();
      }, delay);
    };
  }

  function closeUserLive() {
    if (liveTimer !== null) {
      clearTimeout(liveTimer);
      liveTimer = null;
    }
    if (liveWs) {
      const old = liveWs;
      liveWs = null;
      old.onopen = old.onmessage = old.onclose = old.onerror = null;
      try { old.close(1000); } catch {}
    }
    if (window.__miroLiveWsOpen) emitLiveWsState(false);
  }

  // Live order status WS on cloud_order.html (#order-card[data-order-ws-id])
  let orderWs = null;
  let orderTimer = null;
  let orderBackoff = 1500;
  window.__miroOrderWsOpen = false;

  function closeOrderWs() {
    window.__miroOrderWsOpen = false;
    if (orderTimer !== null) {
      clearTimeout(orderTimer);
      orderTimer = null;
    }
    if (orderWs) {
      const old = orderWs;
      orderWs = null;
      old.onopen = old.onmessage = old.onclose = old.onerror = null;
      try { old.close(1000); } catch {}
    }
  }

  function connectOrderWs() {
    const card = document.querySelector('[data-order-ws-id]');
    if (!card || typeof WebSocket !== 'function' || document.hidden) {
      if (!card) closeOrderWs();
      return;
    }
    const orderId = card.dataset.orderWsId;
    if (!orderId) return;
    if (orderWs && (orderWs.readyState === WebSocket.OPEN || orderWs.readyState === WebSocket.CONNECTING)) {
      return;
    }
    const proto = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
    let sock;
    try {
      sock = new WebSocket(`${proto}//${window.location.host}/account/orders/ws/${encodeURIComponent(orderId)}`);
    } catch {
      return;
    }
    orderWs = sock;
    sock.onopen = () => {
      if (orderWs === sock) {
        orderBackoff = 1500;
        window.__miroOrderWsOpen = true;
      }
    };
    sock.onmessage = (event) => {
      if (orderWs !== sock) return;
      let frame;
      try { frame = JSON.parse(event.data); } catch { return; }
      if (frame?.type === 'status_changed' && typeof window.htmx?.ajax === 'function') {
        window.htmx.ajax('GET', window.location.pathname, {
          target: '#order-card',
          swap: 'outerMorph transition:true',
        });
        showToast('Статус заказа обновлён', 'success');
      }
    };
    sock.onclose = () => {
      if (orderWs !== sock) return;
      orderWs = null;
      window.__miroOrderWsOpen = false;
      if (document.hidden || orderTimer !== null || !document.querySelector('[data-order-ws-id]')) return;
      const delay = Math.min(20000, orderBackoff) + Math.floor(Math.random() * 400);
      orderBackoff = Math.min(20000, orderBackoff * 2);
      orderTimer = window.setTimeout(() => {
        orderTimer = null;
        connectOrderWs();
      }, delay);
    };
  }

  // Close orderWs automatically once #order-card swaps to a terminal state without data-order-ws-id
  document.addEventListener('htmx:after:swap', () => {
    if (orderWs && !document.querySelector('[data-order-ws-id]')) {
      closeOrderWs();
    }
  });

  // Background seller import progress banner across all cabinet pages
  let importPollTimer = null;
  let lastImportActive = false;

  function formatEtaRu(sec) {
    if (sec == null || !Number.isFinite(sec) || sec <= 0) return '';
    if (sec < 5) return 'почти готово';
    if (sec < 60) {
      const r = sec <= 15 ? Math.round(sec) : Math.round(sec / 5) * 5;
      return `~${r} сек`;
    }
    const mins = Math.floor(sec / 60);
    const rem = Math.round((sec % 60) / 10) * 10;
    if (rem >= 60) return `~${mins + 1} мин`;
    return rem === 0 || mins >= 5 ? `~${mins} мин` : `~${mins} мин ${rem} сек`;
  }

  function renderImportBanner(active) {
    const banner = document.querySelector('[data-import-live-banner]');
    if (!banner) return;
    if (!active || !active.queued) {
      banner.hidden = true;
      banner.dataset.active = '0';
      try { sessionStorage.removeItem('miro_import_active'); } catch {}
      if (lastImportActive) {
        lastImportActive = false;
        showToast(
          'Фоновый импорт модулей завершён — черновики готовы к проверке.',
          'success',
          '/seller/transfer',
        );
      }
      return;
    }
    lastImportActive = true;
    try { sessionStorage.setItem('miro_import_active', '1'); } catch {}
    const total = Number(active.total || 0);
    const processed = Number(active.processed || 0);
    const pct = Math.max(2, Math.min(99, Number(active.percent || 0)));
    const mediaImported = Number(active.media_imported || 0);
    const mediaTotal = Number(active.media_total || 0);
    let etaText = '';
    if (active.started_at && processed >= 2) {
      const elapsed = Math.max(1, Math.floor(Date.now() / 1000) - Number(active.started_at));
      const perItem = Math.min(25, Math.max(0.35, elapsed / processed));
      etaText = formatEtaRu(Math.round(Number(active.queued) * perItem));
    } else if (active.queued > 0) {
      etaText = formatEtaRu(Math.round(Number(active.queued) * 1.4));
    }
    const titleEl = banner.querySelector('[data-import-live-title]');
    const metaEl = banner.querySelector('[data-import-live-meta]');
    const barEl = banner.querySelector('[data-import-live-bar]');
    const fillEl = banner.querySelector('[data-import-live-fill]');
    const cancelBtn = banner.querySelector('[data-import-live-cancel]');
    if (titleEl) titleEl.textContent = `Импорт: ${processed} / ${total} (${pct}%)`;
    const parts = [`в очереди: ${active.queued}`];
    if (mediaTotal > 0) parts.push(`AVIF: ${mediaImported}/${mediaTotal}`);
    if (etaText) parts.push(`осталось ${etaText}`);
    if (metaEl) metaEl.textContent = parts.join(' · ');
    if (barEl) barEl.setAttribute('aria-valuenow', String(pct));
    if (fillEl) fillEl.style.transform = `scaleX(${(pct / 100).toFixed(3)})`;
    if (cancelBtn) {
      cancelBtn.hidden = !active.batch;
      cancelBtn.dataset.batch = active.batch || '';
    }
    banner.dataset.active = '1';
    banner.hidden = false;
  }

  let importRequest = null;
  let retryMs = 3000;
  function stopImportPoll() {
    importRequest?.abort();
    importRequest = null;
    if (importPollTimer !== null) {
      clearTimeout(importPollTimer);
      importPollTimer = null;
    }
  }

  async function pollImportBanner() {
    if (importRequest) return;
    stopImportPoll();
    const banner = document.querySelector('[data-import-live-banner]');
    // When on /seller/modules/new, draft-import.js drives miro:import-progress directly
    if (!banner || document.hidden || document.querySelector('#transfer[data-batch]')) return;
    const controller = new AbortController();
    importRequest = controller;
    try {
      const res = await fetch('/seller/imports', {
        signal: AbortSignal.any([controller.signal, AbortSignal.timeout(10000)]),
        cache: 'no-store', redirect: 'error',
        credentials: 'same-origin',
        headers: { Accept: 'application/json' },
      });
      if (res.status >= 500) throw new Error('Temporary import error');
      if (!res.ok) return;
      const data = await res.json();
      if (controller !== importRequest || document.hidden) return;
      retryMs = 3000;
      renderImportBanner(data?.active || null);
      if (
        data?.active &&
        Number(data.active.queued || 0) > 0 &&
        !document.hidden &&
        !window.__miroLiveWsOpen
      ) {
        importPollTimer = window.setTimeout(pollImportBanner, 3000);
      }
    } catch {
      if (controller === importRequest && !document.hidden && !window.__miroLiveWsOpen) {
        importPollTimer = setTimeout(pollImportBanner, retryMs);
        retryMs = Math.min(30000, retryMs * 2);
      }
    } finally {
      if (controller === importRequest) importRequest = null;
    }
  }

  document.addEventListener('miro:import-progress', (ev) => {
    renderImportBanner(ev?.detail || null);
  });

  document.addEventListener('click', async (ev) => {
    const btn = ev.target?.closest?.('[data-import-live-cancel]');
    if (!btn || !btn.dataset.batch) return;
    if (btn.dataset.armed !== '1') {
      btn.dataset.armed = '1';
      btn.dataset.origLabel = btn.textContent || 'Отменить остаток';
      btn.textContent = 'Точно отменить?';
      window.setTimeout(() => {
        if (!btn.isConnected || btn.dataset.armed !== '1') return;
        btn.dataset.armed = '0';
        btn.textContent = btn.dataset.origLabel || 'Отменить остаток';
      }, 5000);
      return;
    }
    btn.dataset.armed = '0';
    btn.disabled = true;
    try {
      const res = await fetch('/seller/imports', {
        method: 'POST',
        credentials: 'same-origin',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ action: 'cancel', batch: btn.dataset.batch }),
      });
      if (res.ok) {
        stopImportPoll();
        showToast('Остаток партии импорта отменён.', 'info');
        pollImportBanner();
        document.dispatchEvent(new Event('miro:import-refresh'));
      }
    } finally {
      btn.disabled = false;
      btn.textContent = btn.dataset.origLabel || 'Отменить остаток';
    }
  });

  document.addEventListener('visibilitychange', () => {
    if (document.hidden) {
      closeUserLive();
      closeOrderWs();
      stopImportPoll();
    } else {
      connectUserLive();
      connectOrderWs();
      pollImportBanner();
    }
  });
  window.addEventListener('online', () => {
    if (!document.hidden) {
      connectUserLive();
      connectOrderWs();
      pollImportBanner();
    }
  });
  window.addEventListener('pagehide', () => {
    closeUserLive();
    closeOrderWs();
    stopImportPoll();
  });

  connectUserLive();
  connectOrderWs();
  pollImportBanner();
})();
