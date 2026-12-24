/* Мир OpenCart PWA Installer, Web Push Manager & Announcement Bar Controller */
(() => {
  'use strict';

  const DISMISSED_PREFIX = 'miroc_ann_dismissed:';
  const SNOOZE_KEY = 'miroc_pwa_snooze_until';
  let deferredPrompt = null;

  function isStandalone() {
    return (
      (window.matchMedia && window.matchMedia('(display-mode: standalone)').matches) ||
      window.navigator.standalone === true
    );
  }

  function isIosBrowser() {
    const ua = navigator.userAgent || '';
    const isAppleMobile = /iPhone|iPad|iPod/i.test(ua) || (navigator.platform === 'MacIntel' && navigator.maxTouchPoints > 1);
    return isAppleMobile && !window.MSStream;
  }

  function urlBase64ToUint8Array(base64String) {
    const padding = '='.repeat((4 - (base64String.length % 4)) % 4);
    const base64 = (base64String + padding).replace(/-/g, '+').replace(/_/g, '/');
    const rawData = atob(base64);
    const out = new Uint8Array(rawData.length);
    for (let i = 0; i < rawData.length; i++) {
      out[i] = rawData.charCodeAt(i);
    }
    return out;
  }

  function pushHeaders() {
    return document.querySelector('[data-owner-push]') ? {'X-Miro-Owner-Push': '1'} : {};
  }
  async function registerServiceWorker() {
    if (!('serviceWorker' in navigator)) return null;
    try {
      const reg = await navigator.serviceWorker.register('/sw.js', { scope: '/' });
      return reg;
    } catch (_) {
      return null;
    }
  }

  function initAnnouncements() {
    const bars = document.querySelectorAll('[data-site-ann-bar]');
    for (const bar of bars) {
      const id = bar.dataset.annId || '';
      try {
        if (id && localStorage.getItem(DISMISSED_PREFIX + id) === '1') {
          bar.remove();
          continue;
        }
      } catch (_) {}

      const closeBtn = bar.querySelector('[data-ann-dismiss]');
      if (closeBtn) {
        closeBtn.addEventListener('click', () => {
          try {
            if (id) localStorage.setItem(DISMISSED_PREFIX + id, '1');
          } catch (_) {}
          bar.remove();
          if (id) {
            fetch(`/api/v1/announcements/${encodeURIComponent(id)}/dismiss`, {
              method: 'POST',
              credentials: 'same-origin',
              keepalive: true,
            }).catch(() => {});
          }
        });
      }

      const cta = bar.querySelector('[data-ann-click]');
      if (cta && id) {
        cta.addEventListener('click', () => {
          fetch(`/api/v1/announcements/${encodeURIComponent(id)}/click`, {
            method: 'POST',
            credentials: 'same-origin',
            keepalive: true,
          }).catch(() => {});
        });
      }
    }
  }

  function updateInstallUi() {
    const standalone = isStandalone();
    const ios = isIosBrowser();
    const triggers = document.querySelectorAll('[data-pwa-install-trigger]');
    const installedMsgs = document.querySelectorAll('[data-pwa-installed-msg]');
    const fallbackMsgs = document.querySelectorAll('[data-pwa-fallback-msg]');
    const iosGuides = document.querySelectorAll('[data-pwa-ios-guide]');

    for (const el of installedMsgs) el.hidden = !standalone;
    for (const el of iosGuides) el.hidden = !(ios && !standalone);

    if (standalone) {
      for (const btn of triggers) btn.hidden = true;
      for (const el of fallbackMsgs) el.hidden = true;
      return;
    }

    const canNativePrompt = Boolean(deferredPrompt);
    for (const btn of triggers) {
      btn.hidden = !canNativePrompt;
    }
    for (const el of fallbackMsgs) {
      el.hidden = canNativePrompt || ios;
    }
  }

  async function triggerInstallPrompt() {
    if (!deferredPrompt) {
      if (isIosBrowser()) {
        window.location.href = '/account/notifications#pwa';
      }
      return;
    }
    deferredPrompt.prompt();
    try {
      const res = await deferredPrompt.userChoice;
      if (res && res.outcome === 'dismissed') {
        try {
          localStorage.setItem(SNOOZE_KEY, String(Date.now() + 7 * 86400 * 1000));
        } catch (_) {}
      }
    } catch (_) {}
    deferredPrompt = null;
    updateInstallUi();
  }

  function updateTzOffsetInput() {
    const input = document.querySelector('[data-tz-offset-input]');
    if (!input) return;
    // JS getTimezoneOffset is negative east of UTC; backend stores minutes east of UTC (MSK = +180)
    const offsetEastMin = -new Date().getTimezoneOffset();
    if (Number.isFinite(offsetEastMin)) {
      input.value = String(offsetEastMin);
    }
  }

  async function subscribeCurrentDevice(swReg, resultEl, statusPill, enableButtons) {
    if (!('PushManager' in window) || !('Notification' in window)) {
      if (resultEl) resultEl.textContent = 'Ваш браузер не поддерживает Web Push уведомления.';
      return false;
    }
    if (!swReg) {
      swReg = await registerServiceWorker();
    }
    if (!swReg) {
      if (resultEl) resultEl.textContent = 'Не удалось зарегистрировать Service Worker (/sw.js).';
      return false;
    }

    const notifyErr = (msg) => {
      if (resultEl) {
        resultEl.textContent = msg;
      } else {
        document.dispatchEvent(new CustomEvent('miro:toast', { detail: { title: msg, tone: 'warning' } }));
      }
    };

    const permission = await Notification.requestPermission();
    if (permission !== 'granted') {
      notifyErr(
        permission === 'denied'
          ? 'Доступ к уведомлениям заблокирован в настройках браузера.'
          : 'Запрос разрешения на уведомления отклонён.',
      );
      return false;
    }

    const keyResp = await fetch('/api/v1/push/vapid-key', { credentials: 'same-origin' });
    if (!keyResp.ok) {
      notifyErr('Сервер временно не вернул VAPID-ключ.');
      return false;
    }
    const cfg = await keyResp.json();
    if (!cfg.ready || !cfg.public_key) {
      notifyErr('Web Push отключён администратором площадки.');
      return false;
    }

    let sub = await swReg.pushManager.getSubscription();
    if (!sub) {
      sub = await swReg.pushManager.subscribe({
        userVisibleOnly: true,
        applicationServerKey: urlBase64ToUint8Array(cfg.public_key),
      });
    }

    const subJson = sub.toJSON();
    const platform = isIosBrowser()
      ? 'ios_pwa'
      : /Android/i.test(navigator.userAgent || '')
        ? 'android'
        : 'desktop';

    const saveResp = await fetch('/api/v1/push/subscribe', {
      method: 'POST',
      credentials: 'same-origin',
      headers: { ...pushHeaders(), 'Content-Type': 'application/json' },
      body: JSON.stringify({
        endpoint: subJson.endpoint,
        keys: subJson.keys,
        platform,
        timezone_offset_min: -new Date().getTimezoneOffset(),
      }),
    });

    if (!saveResp.ok) {
      if (resultEl) resultEl.textContent = 'Войдите в аккаунт для сохранения подписки устройства.';
      return false;
    }

    if (resultEl) resultEl.textContent = 'Web Push активирован на этом устройстве.';
    if (statusPill) {
      statusPill.textContent = 'Устройство подключено';
      statusPill.className = 'sub-status-badge sub-status-active';
    }
    for (const b of enableButtons) {
      b.textContent = 'Web Push включён';
    }
    for (const optCard of document.querySelectorAll('[data-push-optin-card]')) {
      optCard.remove();
    }
    document.dispatchEvent(
      new CustomEvent('miro:toast', {
        detail: { title: 'Web Push подключён на это устройство', tone: 'success' },
      }),
    );
    return true;
  }

  async function initPushControls(swPromise) {
    const stateLabel = document.querySelector('[data-push-browser-state]');
    const resultEl = document.querySelector('[data-push-test-result]');
    const statusPill = document.querySelector('[data-push-status-pill]');

    if (!('Notification' in window) || !('PushManager' in window)) {
      if (stateLabel) {
        stateLabel.textContent = isIosBrowser() && !isStandalone()
          ? 'На iPhone/iPad добавьте сайт на экран «Домой», чтобы включить Web Push.'
          : 'Этот браузер не поддерживает Push API.';
      }
    } else if (stateLabel) {
      const perm = Notification.permission;
      if (perm === 'granted') {
        const reg = await swPromise;
        const existing = reg ? await reg.pushManager.getSubscription().catch(() => null) : null;
        stateLabel.textContent = existing
          ? 'Разрешение выдано, подписка браузера активна.'
          : 'Разрешение браузера выдано. Нажмите «Включить Web Push» для синхронизации ключа.';
      } else if (perm === 'denied') {
        stateLabel.textContent = 'Уведомления заблокированы в настройках браузера — разрешите их для сайта.';
      } else {
        stateLabel.textContent = 'Разрешение ещё не запрашивалось.';
      }
    }

    document.addEventListener('click', async (event) => {
      const enableBtn = event.target.closest?.('[data-push-enable-btn]');
      if (enableBtn) {
        event.preventDefault();
        const enableButtons = document.querySelectorAll('[data-push-enable-btn]');
        enableBtn.disabled = true;
        try {
          const swReg = await swPromise;
          await subscribeCurrentDevice(swReg, resultEl, statusPill, enableButtons);
        } finally {
          enableBtn.disabled = false;
        }
        return;
      }

      const testBtn = event.target.closest?.('[data-push-test-btn]');
      if (testBtn) {
        event.preventDefault();
        testBtn.disabled = true;
        try {
          const resp = await fetch('/api/v1/push/test', {
            headers: pushHeaders(),
            method: 'POST',
            credentials: 'same-origin',
          });
          const data = await resp.json().catch(() => ({}));
          if (resultEl) {
            resultEl.textContent = resp.ok
              ? 'Тестовый Push поставлен в очередь — придёт через 1–3 секунды.'
              : (data.error || 'Не удалось отправить тестовый Push.');
          }
        } finally {
          testBtn.disabled = false;
        }
        return;
      }

      const installBtn = event.target.closest?.('[data-pwa-install-trigger]');
      if (installBtn) {
        event.preventDefault();
        await triggerInstallPrompt();
      }
    });
  }

  window.addEventListener('beforeinstallprompt', (event) => {
    event.preventDefault();
    deferredPrompt = event;
    updateInstallUi();
  });

  window.addEventListener('appinstalled', () => {
    deferredPrompt = null;
    updateInstallUi();
    document.dispatchEvent(
      new CustomEvent('miro:toast', {
        detail: { title: 'Приложение «Мир OpenCart» установлено', tone: 'success' },
      }),
    );
  });

  function initBellPopoverBehavior() {
    document.addEventListener('click', (ev) => {
      const bell = document.querySelector('[data-notif-bell][open]');
      if (!bell) return;
      if (!bell.contains(ev.target) || ev.target.closest?.('a[href]')) {
        bell.open = false;
      }
    });
    document.addEventListener('keydown', (ev) => {
      if (ev.key === 'Escape') {
        const bell = document.querySelector('[data-notif-bell][open]');
        if (bell) bell.open = false;
      }
    });
    document.addEventListener('htmx:after:swap', () => {
      updateInstallUi();
      updateTzOffsetInput();
    });
    document.addEventListener('submit', (ev) => {
      if (ev.target?.matches?.('form[action="/auth/logout"]')) {
        navigator.serviceWorker?.controller?.postMessage({ type: 'CLEAR_DOC_CACHE' });
      }
    });
  }

  function initSwPushMessageSync() {
    if (!('serviceWorker' in navigator)) return;
    navigator.serviceWorker.addEventListener('message', (event) => {
      const msg = event?.data;
      if (!msg || msg.type !== 'PUSH_RECEIVED') return;
      if (typeof msg.badge_count === 'number') {
        const badges = document.querySelectorAll('[data-live-counter="inbox"]');
        for (const el of badges) {
          el.textContent = msg.badge_count > 99 ? '99+' : String(Math.max(0, msg.badge_count));
          el.hidden = msg.badge_count <= 0;
        }
        const histCount = document.getElementById('notif-history-unread');
        if (histCount) histCount.textContent = String(Math.max(0, msg.badge_count));
      }
      const openBell = document.querySelector('[data-notif-bell][open]');
      if (openBell && typeof window.htmx?.ajax === 'function' && document.getElementById('notif-bell-body')) {
        window.htmx.ajax('GET', '/api/v1/notifications/panel', { target: '#notif-bell-body', swap: 'innerHTML' });
      }
    });
  }

  document.addEventListener('DOMContentLoaded', () => {
    const swPromise = registerServiceWorker();
    initSwPushMessageSync();
    initAnnouncements();
    updateTzOffsetInput();
    updateInstallUi();
    initPushControls(swPromise);
    initBellPopoverBehavior();
  });
})();
