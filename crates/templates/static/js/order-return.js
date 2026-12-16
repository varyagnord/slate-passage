// Only the authenticated order page and the server ledger establish the result.
(() => {
  const card = () => document.getElementById('order-card');
  const id = card()?.dataset.id;
  if (!id || !/^[0-9a-f-]{36}$/.test(id)) return;
  const path = location.pathname;
  let busy = false, started = false, sdk;
  const reload = () => {
    if (location.pathname === path && card()?.dataset.id === id) location.replace(path);
  };
  function loadSdk() {
    return sdk ??= new Promise((resolve, reject) => {
      const script = document.createElement('script');
      script.src = 'https://widget.cloudpayments.ru/bundles/cloudpayments.js';
      script.referrerPolicy = 'no-referrer';
      const timeout = setTimeout(reject, 10000);
      script.onload = () => { clearTimeout(timeout); resolve(); };
      script.onerror = () => { clearTimeout(timeout); reject(); };
      document.head.append(script);
    });
  }
  document.addEventListener('submit', async event => {
    const form = event.target;
    if (!form.matches('[data-order-pay]') || event.defaultPrevented) return;
    if (busy) { event.preventDefault(); return; }
    busy = true;
    if (!form.hasAttribute('data-widget') || event.submitter?.name === 'hosted') return;
    event.preventDefault();
    form.querySelectorAll('button').forEach(button => button.disabled = true);
    const note = form.querySelector('[data-payment-note]');
    note.textContent = 'Подключаем CloudPayments…';
    try {
      await loadSdk();
      const widget = new window.cp.CloudPayments();
      const response = await fetch('/account/orders/' + id, {
        method: 'POST', headers: {'X-Miro-Widget':'1'}, cache:'no-store',
        redirect:'error', signal: AbortSignal.timeout(10000)
      });
      if (!response.ok) return reload();
      const intent = await response.json();
      if (!form.isConnected || intent.externalId !== id || card()?.dataset.id !== id) return reload();
      note.textContent = 'После оплаты проверим статус заказа.';
      started = true;
      await widget.start(intent);
      reload();
    } catch {
      // Cancellation or an unknown outcome must never initiate another payment.
      if (started) return reload();
      busy = false;
      form.removeAttribute('data-widget');
      form.querySelector('[name="hosted"]').remove();
      form.querySelector('button').disabled = false;
      note.textContent = 'Виджет недоступен. Продолжите оплату в этой вкладке.';
    }
  });
  window.addEventListener('pageshow', event => { if (event.persisted) reload(); });
})();
