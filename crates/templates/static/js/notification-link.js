// Only the response that issued a one-time link starts a bounded long poll.
(() => {
  const panel = document.getElementById('link-wait');
  if (!panel) return;
  const {attempt, channel} = panel.dataset;
  if (!/^[a-f0-9-]{36}$/.test(attempt) || !['max', 'telegram'].includes(channel)) return;
  const label = channel === 'max' ? 'MAX' : 'Telegram';
  const progress = document.getElementById('link-progress');
  const until = Date.now() + 900000;
  let timer, request, failures = 0, done = false;
  function pause() {
    clearTimeout(timer);
    request?.abort();
    request = null;
  }
  function finish(message, success = false) {
    done = true;
    pause();
    const status = document.createElement('p');
    status.className = 'font-semibold';
    status.textContent = message;
    panel.replaceChildren(status);
    if (success) {
      panel.className = 'rounded-xl border border-emerald-200 bg-emerald-50 p-4 text-emerald-900';
    } else {
      const link = document.createElement('a');
      link.href = '/seller/notifications';
      link.className = 'inline-flex py-3 font-semibold';
      link.textContent = 'Вернуться к уведомлениям →';
      panel.append(link);
    }
    history.replaceState(history.state, '', '/seller/notifications');
  }
  async function check() {
    clearTimeout(timer);
    if (done || request || !panel.isConnected) return;
    if (Date.now() >= until) return finish('Время ожидания истекло. Проверьте подключение в уведомлениях.');
    if (document.hidden || !navigator.onLine) {
      progress.textContent = 'Проверим подключение при возвращении на сайт и восстановлении сети.';
      timer = setTimeout(check, until - Date.now());
      return;
    }
    const controller = new AbortController();
    request = controller;
    const timeout = setTimeout(() => controller.abort(), 28000);
    progress.textContent = 'Ждём подтверждения от ' + label + '. Страница обновится автоматически.';
    let delay = 250;
    try {
      const res = await fetch('/seller/notifications/status/' + attempt, {
        signal: controller.signal, cache: 'no-store', redirect: 'error', mode: 'same-origin'
      });
      if (request !== controller || !panel.isConnected) return;
      if (res.status === 204) { failures = 0; return; }
      if (res.status === 410) return finish('Ссылка больше не действует. Проверьте подключение или создайте новую.');
      if ([401,403].includes(res.status)) return finish('Войдите снова, чтобы проверить подключение.');
      if (res.status !== 200) throw Error();
      const html = await res.text();
      if (request !== controller || !panel.isConnected) return;
      const doc = new DOMParser().parseFromString(html, 'text/html');
      const card = doc.querySelector('[data-channel-card="' + channel + '"]');
      const option = doc.querySelector('[data-channel-option="' + channel + '"]');
      if (!card || !option) return finish('Обновите настройки, чтобы проверить состояние канала.');
      document.getElementById('linked-channels').prepend(card);
      document.getElementById('link-preferences').prepend(option);
      finish(label + ' подключён. Можно отправить тестовое сообщение.', true);
      window.htmx?.process?.(card);
    } catch {
      if (request !== controller) return;
      progress.textContent = 'Связь прервалась. Повторим проверку автоматически.';
      delay = Math.min(15000, 1000 * 2 ** failures++) + Math.random() * 500;
    } finally {
      clearTimeout(timeout);
      if (request === controller) {
        request = null;
        timer = setTimeout(check, delay);
      }
    }
  }
  function resume() { pause(); check(); }
  document.addEventListener('visibilitychange', resume);
  window.addEventListener('online', resume);
  window.addEventListener('offline', resume);
  window.addEventListener('pagehide', pause);
  window.addEventListener('pageshow', event => { if (event.persisted) resume(); });
  check();
})();
