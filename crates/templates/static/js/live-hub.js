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
    const map = {
      dm,
      forum,
      exchange,
      total: dm + forum + exchange,
    };
    for (const [key, count] of Object.entries(map)) {
      for (const el of document.querySelectorAll(`[data-live-counter="${key}"]`)) {
        el.textContent = count > 99 ? '99+' : String(count);
        el.hidden = count <= 0;
      }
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
      if (liveWs === sock) liveBackoff = 1500;
    };
    sock.onmessage = (event) => {
      if (liveWs !== sock) return;
      let frame;
      try { frame = JSON.parse(event.data); } catch { return; }
      if (!frame || typeof frame.type !== 'string') return;
      if (frame.type === 'unread_sync') {
        updateCounters(frame);
      } else if (frame.type === 'toast_notice') {
        showToast(frame.title || 'Новое событие', frame.kind || 'info', frame.href || '');
      } else if (frame.type === 'inbox_bump') {
        handleInboxBump(frame);
        document.dispatchEvent(new Event('miro:inbox'));
      }
    };
    sock.onclose = () => {
      if (liveWs !== sock) return;
      liveWs = null;
      if (document.hidden) return;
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

  document.addEventListener('visibilitychange', () => {
    if (document.hidden) {
      closeUserLive();
      closeOrderWs();
    } else {
      connectUserLive();
      connectOrderWs();
    }
  });
  window.addEventListener('online', () => {
    if (!document.hidden) {
      connectUserLive();
      connectOrderWs();
    }
  });
  window.addEventListener('pagehide', () => {
    closeUserLive();
    closeOrderWs();
  });

  connectUserLive();
  connectOrderWs();
})();
