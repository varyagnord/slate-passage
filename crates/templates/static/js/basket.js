(() => {
  const valid = value => /^[a-z0-9_-]{1,128}$/i.test(value);
  const tabId = 't-' + Math.random().toString(36).slice(2, 10);
  let channel = null;
  let isRemoteUpdate = false;
  try {
    if (typeof BroadcastChannel !== 'undefined') {
      channel = new BroadcastChannel('miro-storefront-sync:' + (document.body?.dataset.liveScope || 'guest'));
    }
  } catch {}

  function read() {
    const raw = document.cookie.split('; ').find(x => x.startsWith('miro_cart='));
    return [...new Set((raw || '').slice(10).split(',').filter(valid))].slice(0, 12);
  }

  let serverSyncTimer = null;
  function syncCartServer(clean) {
    if (document.body?.dataset.userSignedIn !== '1') return;
    if (serverSyncTimer !== null) clearTimeout(serverSyncTimer);
    serverSyncTimer = window.setTimeout(() => {
      serverSyncTimer = null;
      fetch('/api/v1/cart/sync', {
        method: 'POST',
        credentials: 'same-origin',
        keepalive: true,
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ slugs: clean }),
      }).catch(() => {});
    }, 180);
  }

  function save(list, broadcast = true) {
    const clean = [...new Set(list.filter(valid))].slice(0, 12);
    document.cookie = 'miro_cart=' + clean.join(',') + '; Path=/; Max-Age=' + (clean.length ? 2592000 : 0) +
      '; SameSite=Lax' + (location.protocol === 'https:' ? '; Secure' : '');
    const ok = read().join(',') === clean.join(',');
    if (ok && broadcast && !isRemoteUpdate) {
      if (channel) {
        try {
          channel.postMessage({ type: 'cart:replace', slugs: clean, originTabId: tabId });
        } catch {}
      }
      syncCartServer(clean);
    }
    return ok;
  }

  window.miroCartAdd = slugs => {
    const list = [...new Set([...read(), ...slugs])];
    if (list.length > 12 || !list.every(valid) || !save(list)) return false;
    draw();
    return true;
  };

  function draw() {
    const items = read();
    for (const badge of document.querySelectorAll('[data-cart-count]')) {
      badge.hidden = !items.length;
      badge.textContent = items.length;
    }
    for (const add of document.querySelectorAll('[data-cart-add]')) {
      const inCart = items.includes(add.dataset.cartAdd);
      if (add.dataset.open && add.dataset.add) {
        add.textContent = inCart ? add.dataset.open : add.dataset.add;
      }
      if (add.dataset.cart && add.dataset.buy) {
        add.setAttribute('href', inCart ? add.dataset.cart : add.dataset.buy);
      }
      add.classList.toggle('is-in-cart', inCart);
      add.setAttribute('aria-pressed', String(inCart));
    }
    const now = document.querySelector('[data-cart-now]');
    if (now) now.hidden = false;
  }

  document.addEventListener('click', e => {
    const add = e.target.closest('[data-cart-add]');
    const remove = e.target.closest('[data-remove]');
    if (e.defaultPrevented || e.ctrlKey || e.metaKey || e.shiftKey || e.altKey || !(add || remove)) return;
    const items = read();
    if (add && !items.includes(add.dataset.cartAdd)) {
      if (items.length >= 12) { e.preventDefault(); location.assign(add.dataset.cart); return; }
      if (!valid(add.dataset.cartAdd) || !save([...items, add.dataset.cartAdd])) return;
      e.preventDefault();
      draw();
      document.dispatchEvent(new CustomEvent('miro:toast', {
        detail: { message: 'Модуль добавлен в корзину', tone: 'success', href: add.dataset.cart || '/cart' }
      }));
    }
    if (remove && save(items.filter(s => s !== remove.dataset.remove))) {
      if (remove.dataset.deferred) { location.reload(); return; }
      if (remove.dataset.cart) { location.assign(remove.dataset.cart); return; }
      draw();
      refreshCart();
    }
  });

  if (channel) {
    channel.onmessage = ev => {
      const msg = ev && ev.data;
      if (!msg || msg.originTabId === tabId || msg.type !== 'cart:replace' || !Array.isArray(msg.slugs)) return;
      isRemoteUpdate = true;
      try {
        save(msg.slugs, false);
        draw();
      } finally {
        isRemoteUpdate = false;
      }
    };
  }

  document.addEventListener('miro:cart-sync', ev => {
    const slugs = ev?.detail?.slugs;
    if (!Array.isArray(slugs)) return;
    isRemoteUpdate = true;
    try {
      save(slugs, false);
      draw();
    } finally {
      isRemoteUpdate = false;
    }
  });

  document.addEventListener('htmx:after:swap', draw);
  document.addEventListener('htmx:after:settle', draw);

  // Only remove a product from the current checkout, never from an old order page.
  document.addEventListener('submit', event => {
    const slug = event.target.dataset.basketSubmit;
    if (slug && read().includes(slug)) {
      try { sessionStorage.setItem('checkoutItem', JSON.stringify({ slug, time: Date.now() })); } catch {}
    }
  });

  function order() {
    const card = document.getElementById('order-card');
    if (!card) return;
    try {
      const key = 'checkoutCart:' + card.dataset.id;
      const cart = JSON.parse(sessionStorage.getItem(key));
      if (cart && card.dataset.orderState === 'paid') {
        sessionStorage.removeItem(key);
        if (Date.now() - cart.time < 3600000 && Array.isArray(cart.slugs)) {
          save(read().filter(s => !cart.slugs.includes(s)));
          draw();
        }
        sessionStorage.removeItem('checkoutItem');
      }
      const current = JSON.parse(sessionStorage.getItem('checkoutItem'));
      if (current && current.slug === card.dataset.basketProduct &&
          Date.now() - current.time < 3600000 && (!current.id || current.id === card.dataset.id)) {
        if (card.dataset.orderState === 'paid') {
          save(read().filter(s => s !== current.slug));
          sessionStorage.removeItem('checkoutItem');
          draw();
        } else {
          sessionStorage.setItem('checkoutItem', JSON.stringify({ ...current, id: card.dataset.id }));
        }
      }
    } catch {}
    const next = card.querySelector('[data-next-cart]');
    if (next) next.hidden = !read().length;
  }

  if (document.getElementById('order-card')) {
    order();
    new MutationObserver(order).observe(document.getElementById('order-card').parentElement, { childList: true });
  }

  let page = document.querySelector('[data-cart-page]');
  async function refreshCart() {
    if (!page || page.inert) return;
    page.inert = true;
    try {
      const result = await fetch(location.href, { cache: 'no-store', redirect: 'error', signal: AbortSignal.timeout(10000) });
      if (!result.ok) throw Error();
      const doc = new DOMParser().parseFromString(await result.text(), 'text/html');
      const replacement = doc.querySelector('[data-cart-page]');
      if (!replacement) throw Error();
      page.replaceWith(replacement);
      page = replacement;
      const heading = page.querySelector('h1');
      heading.tabIndex = -1;
      heading.focus({ preventScroll: true });
    } catch { location.reload(); }
  }

  if (page) {
    const seen = new Set([...page.querySelectorAll('[data-cart-row]')].map(e => e.dataset.cartRow));
    const items = read();
    if (items.some(s => !seen.has(s))) save(items.filter(s => seen.has(s)));
  }

  window.addEventListener('pageshow', e => { if (page && e.persisted) location.reload(); else draw(); });
  draw();
})();
