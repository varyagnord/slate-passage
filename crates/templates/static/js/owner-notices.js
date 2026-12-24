(() => {
  const panel = document.querySelector('#owner-bell');
  if (!panel) return;
  const trigger = panel.querySelector('summary');
  const countEl = panel.querySelector('[data-count]');
  const list = panel.querySelector('[data-items]');
  const readAllBtn = panel.querySelector('[data-read-all]');
  const sound = panel.querySelector('[data-sound]');
  const soundLabel = sound?.querySelector('[data-sound-label]');
  const soundIconOff = sound?.querySelector('[data-sound-icon-off]');
  const soundIconOn = sound?.querySelector('[data-sound-icon-on]');
  const soundKey = 'owner-notification-audio';
  const lastChimeKey = 'owner-last-chime';
  const CHIME_COOLDOWN_MS = 3000;

  let audio = null;
  let latest = undefined;
  let tabTimer = null;
  let lastChimeAt = 0;

  function readStore(key) {
    try { return localStorage.getItem(key); } catch { return null; }
  }
  function writeStore(key, val) {
    try { localStorage.setItem(key, val); } catch {}
  }
  function isSoundOn() {
    return readStore(soundKey) === 'on';
  }
  function syncSoundUi() {
    if (!sound) return;
    const on = isSoundOn();
    sound.setAttribute('aria-pressed', on ? 'true' : 'false');
    sound.setAttribute('aria-label', on ? 'Выключить звук уведомлений' : 'Включить звук уведомлений');
    if (soundLabel) soundLabel.textContent = on ? 'Звук вкл' : 'Звук выкл';
    if (soundIconOff) soundIconOff.toggleAttribute('hidden', on);
    if (soundIconOn) soundIconOn.toggleAttribute('hidden', !on);
  }
  function syncBadge(unread) {
    const num = Math.max(0, Number(unread || 0));
    if (countEl) {
      countEl.dataset.total = String(num);
      countEl.hidden = num <= 0;
      countEl.textContent = num > 99 ? '99+' : String(num);
    }
    if (trigger) {
      const base = trigger.dataset.baseLabel || 'Уведомления владельца';
      trigger.setAttribute('aria-label', num > 0 ? `${base}: ${num} непрочитанных` : base);
    }
    if (readAllBtn) readAllBtn.hidden = num <= 0;
  }
  async function chime() {
    if (!audio || audio.state !== 'running') return;
    try {
      [660, 880].forEach((frequency, index) => {
        const t = audio.currentTime + index * 0.095;
        const oscillator = audio.createOscillator();
        const gain = audio.createGain();
        oscillator.type = 'sine';
        oscillator.frequency.value = frequency;
        gain.gain.setValueAtTime(0.001, t);
        gain.gain.exponentialRampToValueAtTime(0.04, t + 0.012);
        gain.gain.exponentialRampToValueAtTime(0.001, t + 0.17);
        oscillator.connect(gain).connect(audio.destination);
        oscillator.start(t);
        oscillator.stop(t + 0.18);
      });
    } catch {}
  }
  async function unlock() {
    const Ctx = window.AudioContext || window.webkitAudioContext;
    if (!Ctx) return false;
    try {
      audio ||= new Ctx();
      if (audio.state === 'suspended') await audio.resume();
      return audio.state === 'running';
    } catch {
      return false;
    }
  }
  sound?.addEventListener('click', async () => {
    const on = !isSoundOn();
    writeStore(soundKey, on ? 'on' : 'off');
    syncSoundUi();
    if (on && await unlock()) await chime();
  });
  document.addEventListener('pointerdown', () => {
    if (isSoundOn()) unlock();
  }, { passive: true, once: true });

  document.addEventListener('pointerdown', (event) => {
    if (panel.open && !panel.contains(event.target)) panel.open = false;
  });
  panel.addEventListener('keydown', (event) => {
    if (event.key === 'Escape' && panel.open) {
      event.preventDefault();
      panel.open = false;
      trigger?.focus();
    }
  });

  readAllBtn?.addEventListener('click', async () => {
    readAllBtn.disabled = true;
    try {
      const res = await fetch('/admin/payouts/notifications/read-all', {
        method: 'POST',
        cache: 'no-store',
        redirect: 'error',
      });
      if (res.ok) {
        syncBadge(0);
        for (const el of list.querySelectorAll('.is-unread')) el.classList.remove('is-unread');
      }
    } finally {
      readAllBtn.disabled = false;
    }
  });

  function renderEmpty(text) {
    const li = document.createElement('li');
    li.className = 'owner-popover-empty';
    li.textContent = text;
    list.replaceChildren(li);
  }

  async function refresh() {
    clearTimeout(tabTimer);
    try {
      const response = await fetch('/admin/payouts/notifications', { cache: 'no-store', redirect: 'error' });
      if (!response.ok) {
        if (!list.children.length || list.querySelector('.owner-popover-empty')) {
          renderEmpty('Не удалось обновить уведомления — повторим автоматически.');
        }
        return;
      }
      const { items = [], unread = 0 } = await response.json();
      syncBadge(unread);
      if (!items.length) {
        renderEmpty('Новых уведомлений пока нет.');
      } else {
        const frag = document.createDocumentFragment();
        for (const item of items) {
          const li = document.createElement('li');
          li.className = item.unread ? 'owner-notice-item is-unread' : 'owner-notice-item';
          const a = document.createElement('a');
          a.href = item.target || '/admin/payouts';
          const title = document.createElement('span');
          title.className = 'owner-notice-title';
          title.textContent = item.title || 'Событие';
          a.append(title);
          if (item.created_at) {
            const time = document.createElement('time');
            time.className = 'owner-notice-time';
            time.textContent = `${item.created_at} МСК`;
            a.append(time);
          }
          a.addEventListener('click', () => {
            if (!item.unread || item.pending) return;
            item.pending = true;
            fetch('/admin/payouts/notifications/' + encodeURIComponent(item.id) + '/read', {
              method: 'POST', keepalive: true, redirect: 'error',
            }).then(res => {
              if (!res.ok || !li.isConnected) return;
              item.unread = false;
              li.classList.remove('is-unread');
              const current = Number(countEl?.dataset.total || 0);
              if (current > 0) syncBadge(current - 1);
            }).catch(() => {}).finally(() => { item.pending = false; });
          });
          li.append(a);
          frag.append(li);
        }
        list.replaceChildren(frag);
      }

      const first = items[0]?.id || '';
      if (latest !== undefined && first && first !== latest && isSoundOn() && audio?.state === 'running') {
        const notify = () => {
          const now = Date.now();
          if (now - lastChimeAt < CHIME_COOLDOWN_MS) return;
          if (readStore(lastChimeKey) === first) return;
          writeStore(lastChimeKey, first);
          lastChimeAt = now;
          chime();
        };
        if (navigator.locks?.request) {
          await navigator.locks.request('owner-chime', notify).catch(() => {});
        } else if (document.hasFocus()) {
          notify();
        }
      }
      latest = first;

      if (location.hash.startsWith('#instruction-')) {
        const item = document.getElementById(location.hash.slice(1));
        if (item) {
          for (let el = item; el; el = el.parentElement) {
            if (el.tagName === 'DETAILS') el.open = true;
          }
        }
      }
    } catch {
      if (list.querySelector('.owner-popover-empty')) {
        renderEmpty('Не удалось обновить уведомления — повторим автоматически.');
      }
    } finally {
      tabTimer = setTimeout(refresh, document.hidden ? 60000 : 15000);
    }
  }

  syncSoundUi();
  refresh();
})();
