// The gateway never controls the opener. Only an authenticated response from
// our order endpoint can finish this flow. No card data or URL tokens here.
(() => {
  const card = () => document.getElementById('order-card');
  const id = card()?.dataset.id;
  if (!id || !/^[0-9a-f-]{36}$/.test(id)) return;
  const path = location.pathname;
  const desktop = matchMedia('(min-width: 860px) and (pointer: fine)');
  const terminal = state => ['paid', 'failed', 'refunded', 'cancelled'].includes(state);
  let popup, timer, observer, busy = false;
  // A cross-origin popup with a severed opener cannot be closed remotely.
  // Once back on our origin, close only if the original tab is still showing
  // the same confirmed result. A missing parent leaves a usable receipt page.
  const key = 'order-return:' + id;
  let channel, childTab = false;
  try {
    channel = new BroadcastChannel(key);
    childTab = sessionStorage.getItem(key) === 'popup';
    const announce = () => {
      const current = card();
      if (current?.dataset.id !== id || !terminal(current.dataset.orderState)) return;
      channel.postMessage({role:childTab ? 'child' : 'parent',state:current.dataset.orderState});
    };
    channel.onmessage = ({data}) => {
      const current = card();
      if (current?.dataset.id !== id) return;
      if (!childTab && data?.role === 'child') {
        if (terminal(current.dataset.orderState)) announce();
        else check();
      } else if (childTab && data?.role === 'parent' && terminal(data.state)) {
        if (current.dataset.orderState === data.state) window.close();
        else if (!terminal(current.dataset.orderState)) check();
      }
    };
    announce();
  } catch { /* Storage restrictions: both tabs remain independently usable. */ }
  function stop() {
    clearInterval(timer);
    observer?.disconnect();
    popup = null;
  }
  function finish() {
    stop();
    location.replace(path);
  }
  async function check() {
    if (busy) return;
    if (location.pathname !== path || card()?.dataset.id !== id) return stop();
    if (terminal(card().dataset.orderState)) return finish();
    busy = true;
    const controller = new AbortController();
    const timeout = setTimeout(() => controller.abort(), 8000);
    try {
      const response = await fetch(path, {headers: {'HX-Request':'true'}, cache:'no-store',
        credentials:'same-origin', redirect:'error', signal:controller.signal});
      if (!response.ok || location.pathname !== path || card()?.dataset.id !== id) return;
      const html = document.createElement('template');
      html.innerHTML = await response.text();
      const result = html.content.querySelector('#order-card');
      if (result?.dataset.id === id && terminal(result.dataset.orderState)) finish();
    } catch { /* Retry reads only. Never replay a payment. */ }
    finally { clearTimeout(timeout); busy = false; }
  }
  function note() {
    const hint = card()?.querySelector('[data-window-note]');
    if (hint) hint.hidden = !desktop.matches;
  }
  note();
  desktop.addEventListener?.('change', note);
  document.addEventListener('htmx:after:swap', note);
  document.addEventListener('submit', event => {
    const form = event.target;
    if (!form.matches('[data-order-pay]') || !desktop.matches || event.defaultPrevented) return;
    if (popup && !popup.closed) {
      event.preventDefault();
      popup.focus();
      return;
    }
    childTab = false;
    try { sessionStorage.removeItem(key); } catch { /* optional */ }
    const child = window.open('about:blank','_blank','popup,width=780,height=780');
    if (!child) return; // Normal same-tab POST remains available.
    try {
      child.opener = null;
      try { child.sessionStorage.setItem(key,'popup'); } catch { /* optional */ }
      const payment = child.document.createElement('form');
      payment.method = 'post';
      payment.action = new URL('/account/orders/' + id, location.origin).href;
      child.document.body.append(payment);
      payment.submit();
    } catch {
      child.close();
      return;
    }
    event.preventDefault();
    stop();
    popup = child;
    const until = Date.now()+20*60*1000;
    observer = new MutationObserver(() => {
      if (card()?.dataset.id === id && terminal(card().dataset.orderState)) finish();
    });
    observer.observe(card().parentElement,{childList:true,subtree:true,attributes:true,attributeFilter:['data-order-state']});
    timer = setInterval(() => {
      if (Date.now() > until || !popup || popup.closed) {
        stop();
        check();
      } else if (document.hidden || !window.__miroOrderWsOpen || !card()?.dataset.orderWsId) check();
    }, 5000);
  });
  window.addEventListener('pagehide',stop);
  window.addEventListener('pageshow', event => {
    if (event.persisted) location.reload();
  });
  document.addEventListener('visibilitychange', () => {
    if (!document.hidden && !terminal(card()?.dataset.orderState)) check();
  });
})();
