(() => {
  const panel = document.getElementById('homepage-chat');
  if (!panel) return;

  const viewport = document.getElementById('homepage-chat-feed');
  const list = document.getElementById('chat-messages');
  const empty = document.getElementById('chat-empty');
  const olderButton = document.getElementById('chat-older');
  const latestButton = document.getElementById('chat-latest');
  const form = document.getElementById('homepage-chat-form');
  const input = document.getElementById('chat-body');
  const send = document.getElementById('chat-send');
  const status = document.getElementById('chat-status');
  const emoji = document.getElementById('chat-emoji');
  const emojiToggle = document.getElementById('chat-emoji-toggle');
  const soundButton = document.getElementById('chat-sound-toggle');
  const dock = panel.closest('[data-chat-dock]');
  const dockToggle = dock?.querySelector('[data-chat-toggle]');
  const dockBadge = dock?.querySelector('[data-chat-unread-badge]');

  const fileInput = document.getElementById('chat-image');
  let uploadedId;
  document.getElementById('chat-image-control').hidden = false;
  fileInput.addEventListener('change', () => {
    uploadedId = undefined;
    input.required = !fileInput.files.length;
    status.textContent = fileInput.files[0]?.name || '';
  });

  const SOUND_KEY = 'miro_chat_sound';
  const LAST_SEEN_KEY = 'miro_chat_last_seen_id';
  const LAST_CHIME_KEY = 'miro_chat_last_chime_id';
  const CHIME_COOLDOWN_MS = 3000;
  const baseTitle = document.title;

  function readStorage(key) {
    try { return localStorage.getItem(key); } catch { return null; }
  }
  function writeStorage(key, value) {
    try { localStorage.setItem(key, value); } catch {}
  }

  let soundEnabled = readStorage(SOUND_KEY) === '1';
  let audioCtx = null;
  let lastChimeAt = 0;
  let recentSelfPosts = [];

  function syncSoundUi() {
    if (!soundButton) return;
    soundButton.setAttribute('aria-pressed', soundEnabled ? 'true' : 'false');
    const aria = soundEnabled ? panel.dataset.soundAriaOn : panel.dataset.soundAriaOff;
    if (aria) soundButton.setAttribute('aria-label', aria);
    const label = soundButton.querySelector('[data-sound-label]');
    if (label) label.textContent = soundEnabled ? (panel.dataset.soundOn || '🔊') : (panel.dataset.soundOff || '🔇');
    const iconOff = soundButton.querySelector('[data-sound-icon-off]');
    const iconOn = soundButton.querySelector('[data-sound-icon-on]');
    if (iconOff) iconOff.hidden = soundEnabled;
    if (iconOn) iconOn.hidden = !soundEnabled;
  }

  async function unlockAudio() {
    const Ctx = window.AudioContext || window.webkitAudioContext;
    if (!Ctx) return false;
    try {
      audioCtx ||= new Ctx();
      if (audioCtx.state === 'suspended') await audioCtx.resume();
      return audioCtx.state === 'running';
    } catch {
      return false;
    }
  }

  function playChime() {
    if (!audioCtx || audioCtx.state !== 'running') return;
    try {
      const notes = [587.33, 880];
      notes.forEach((freq, idx) => {
        const t = audioCtx.currentTime + idx * 0.085;
        const osc = audioCtx.createOscillator();
        const gain = audioCtx.createGain();
        osc.type = 'sine';
        osc.frequency.value = freq;
        gain.gain.setValueAtTime(0.0001, t);
        gain.gain.exponentialRampToValueAtTime(0.035, t + 0.014);
        gain.gain.exponentialRampToValueAtTime(0.0001, t + 0.16);
        osc.connect(gain).connect(audioCtx.destination);
        osc.start(t);
        osc.stop(t + 0.18);
      });
    } catch {}
  }

  function maybeNotifySound(messageId) {
    if (!soundEnabled || !messageId) return;
    const now = Date.now();
    if (now - lastChimeAt < CHIME_COOLDOWN_MS) return;
    const trigger = () => {
      if (readStorage(LAST_CHIME_KEY) === messageId) return;
      if (Date.now() - lastChimeAt < CHIME_COOLDOWN_MS) return;
      writeStorage(LAST_CHIME_KEY, messageId);
      lastChimeAt = Date.now();
      playChime();
    };
    if (navigator.locks?.request) {
      navigator.locks.request('miro-chat-chime', trigger).catch(() => {});
    } else if (document.hasFocus() || !document.hidden) {
      trigger();
    }
  }

  function isOwnRecentMessage(message) {
    const now = Date.now();
    recentSelfPosts = recentSelfPosts.filter(item => now - item.at < 15000);
    if (!recentSelfPosts.length || !message) return false;
    const body = String(message.body || '').trim().toLowerCase();
    const hasFile = Boolean(message.attachment);
    const idx = recentSelfPosts.findIndex(item => item.body === body && (!item.hasFile || hasFile));
    if (idx >= 0) {
      recentSelfPosts.splice(idx, 1);
      return true;
    }
    return false;
  }

  soundButton?.addEventListener('click', async () => {
    soundEnabled = !soundEnabled;
    writeStorage(SOUND_KEY, soundEnabled ? '1' : '0');
    syncSoundUi();
    if (soundEnabled) {
      const ok = await unlockAudio();
      if (ok) playChime();
    }
  });
  document.addEventListener('pointerdown', () => {
    if (soundEnabled) unlockAudio();
  }, { passive: true, once: true });
  syncSoundUi();

  let displayed = null;
  let latestIds = new Set();
  let unread = false;
  let unreadCount = 0;
  let lastSeenId = readStorage(LAST_SEEN_KEY) || '';
  let sending = false;
  let pending = null;
  let previousTop = 0;
  let connectionFailed = false;
  const edge = 36;
  const maxLength = 600;

  const isDockOpen = () => !dock || dock.open;
  const atBottom = () => isDockOpen() && (viewport.scrollHeight - viewport.clientHeight - viewport.scrollTop <= edge);
  const newestId = (win) => win?.messages?.at(-1)?.id;

  function syncUnreadUi() {
    const countText = unreadCount > 99 ? '99+' : String(unreadCount);
    if (dockBadge) {
      dockBadge.hidden = unreadCount <= 0;
      dockBadge.textContent = countText;
    }
    if (dockToggle) {
      const base = dockToggle.dataset.baseLabel || 'Chat';
      const tpl = dockToggle.dataset.unreadLabel || `${base} ({n})`;
      dockToggle.setAttribute('aria-label', unreadCount > 0 ? tpl.replace('{n}', String(unreadCount)) : base);
    }
    if (document.hidden && unreadCount > 0) {
      document.title = `(${countText}) ${baseTitle}`;
    } else if (document.title !== baseTitle) {
      document.title = baseTitle;
    }
  }

  function markRead(id) {
    unread = false;
    unreadCount = 0;
    if (id) {
      lastSeenId = id;
      writeStorage(LAST_SEEN_KEY, id);
    }
    syncUnreadUi();
  }

  function computeUnreadAfter(messages, seenId) {
    if (!Array.isArray(messages) || !messages.length || !seenId) return 0;
    const idx = messages.findIndex(m => m.id === seenId);
    if (idx === -1) return messages.length;
    return Math.max(0, messages.length - idx - 1);
  }

  function controls() {
    const enabled = displayed?.enabled ?? true;
    const canJump = displayed?.newer || unread || (isDockOpen() && !atBottom()) || connectionFailed;
    olderButton.disabled = !displayed?.older || !enabled || pending !== null;
    latestButton.disabled = !canJump || pending !== null;
    if (unread) {
      const tpl = panel.dataset.unreadTpl;
      latestButton.textContent = unreadCount > 0 && tpl
        ? tpl.replace('{n}', unreadCount > 99 ? '99+' : String(unreadCount))
        : panel.dataset.unread;
    } else {
      latestButton.textContent = connectionFailed
        ? panel.dataset.reload
        : panel.dataset.latest;
    }
    input.disabled = !enabled;
    fileInput.disabled = sending || !enabled;
    send.disabled = !enabled || sending;
    emoji.inert = !enabled;
    if (!enabled) emoji.open = false;
    syncUnreadUi();
  }

  const labels = panel.dataset;
  const tools = document.getElementById('chat-tools');
  const muted = new Set((readStorage('chat-muted') || '').split(',').filter(Boolean));
  const contact = /(?:\+?\d[\s().\-\u200b]*){10,19}|[^\s@]+@[^\s@]+\.\S+|(?:t\.me|wa\.me)\/\S+/gi;
  let replyId, prefs = {}, initialized = false;
  function button(text, fn) {
    const b = document.createElement('button');
    b.type = 'button';
    b.textContent = text;
    b.addEventListener('click', fn);
    return b;
  }
  let unbound = false;
  function bindMember() {
    if (!unbound) return;
    unbound = false;
    closeWs();
    connectWs();
  }
  async function act(op, id, text) {
    const args = new URLSearchParams({op});
    if (id) args.set('id', id);
    if (text) args.set('text', text);
    try {
      const r = await fetch('/chat/action', {method:'POST', body:args});
      if (!r.ok) throw Error();
      prefs = await r.json();
      if (prefs.newVisitor) unbound = true;
      else bindMember();
      if (prefs.notice) status.textContent = prefs.notice;
      rules.textContent = [prefs.rules,prefs.reputation].filter(Boolean).join(' · ');
      document.getElementById('chat-image-control').hidden = !prefs.images;
      alias.hidden = !prefs.guest;
      ask.hidden = !prefs.mentions;
      panel.classList.toggle('no-reactions', !prefs.reactions);
      if (op === 'alias' || (id && op !== 'report' && !wsConnected)) read('latest', null, true);
    } catch { status.textContent = labels.sendError; }
  }
  const reply = button('', () => { reply.hidden = true; replyId = null; });
  const clean = button(labels.remove, () => {
    input.value = input.value.normalize('NFKC').replace(contact, '…');
    clean.hidden = true;
    input.focus();
  });
  const alias = button(labels.alias, () => act('alias'));
  const ask = button(labels.keeper, () => {
    if (!input.value.includes(labels.keeper)) input.value = labels.keeper + ' ' + input.value;
    input.focus();
  });
  const restore = button(labels.restore, () => {
    muted.clear();
    writeStorage('chat-muted', '');
    restore.hidden = true;
    list.querySelectorAll('[data-message-id]').forEach(row => row.hidden = false);
  });
  restore.hidden = !muted.size;
  alias.hidden = reply.hidden = clean.hidden = true;
  const options = document.createElement('details');
  const title = document.createElement('summary');
  title.textContent = labels.more;
  const rules = document.createElement("p");
  options.append(title, rules, alias, restore, button(labels.appeal, () => {
    const text = window.prompt(labels.appeal)?.trim();
    if (text) act('appeal', null, text);
  }));
  tools.append(reply, clean, ask, options);
  input.addEventListener('input', () => { clean.hidden = !input.value.normalize('NFKC').match(contact); });
  function decorate(row, message, body, batch) {
    row.dataset.handle = message.handle;
    row.hidden = muted.has(message.handle);
    const meta = row.querySelector('.chat-message-meta');
    const badge = document.createElement('small');
    badge.textContent = message.badge;
    meta.append(badge);
    if (message.reply_id) {
      const parent = batch?.find(m => m.id === message.reply_id);
      const jump = button('↩ ' + (parent?.author || labels.reply), () => {
        list.querySelector('[data-message-id="'+message.reply_id+'"]')?.scrollIntoView({block:'nearest'});
      });
      meta.append(jump);
    }
    if (message.guardian) {
      row.classList.add('chat-guardian');
      body.replaceChildren();
      for (const line of message.body.split('\n')) {
        if (/^(?:\/module\/|\/blog\/|https:\/\/docs\.miropencart\.ru\/)[\w/-]+$/.test(line)) {
          const link = document.createElement('a');
          link.href = line;
          link.textContent = line;
          body.append(link);
        } else body.append(line);
        body.append(document.createElement('br'));
      }
    } else if (message.body.includes('```') || message.body.split('\n').length > 5 || message.body.length > 360) {
      const details = document.createElement('details');
      const summary = document.createElement('summary');
      summary.textContent = message.body.slice(0, 68) + '…';
      const code = document.createElement('code');
      for (const token of message.body.split(/(\b(?:function|return|class|select|from|where|const|let|public|private|echo|new|throw|if|else|true|false|null)\b|\$\w+)/gi)) {
        if (/^(?:function|return|class|select|from|where|const|let|public|private|echo|new|throw|if|else|true|false|null|\$\w+)$/i.test(token)) {
          const mark = document.createElement('b');
          mark.textContent = token;
          code.append(mark);
        } else code.append(token);
      }
      details.append(summary,code);
      body.replaceWith(details);
    }
    const product = message.body.match(/(?:^|\s)(?:https:\/\/miropencart\.ru)?(\/module\/([a-z0-9-]+))(?=\s|$)/);
    if (product && !message.guardian) {
      const link = document.createElement('a');
      link.href = product[1];
      link.textContent = '▣ ' + product[2].replaceAll('-', ' ') + ' ↗';
      row.append(link);
      const preview = async () => {
        if (link.dataset.checked) return;
        link.dataset.checked = '1';
        try {
          const response = await fetch('/api/v1/catalog/suggestions?q='+encodeURIComponent(product[2].replaceAll('-', ' ')), {signal:AbortSignal.timeout(3500)});
          if (!response.ok) return;
          const item = (await response.json()).find(x => x.slug === product[2]);
          if (item && link.isConnected) {
            link.textContent = '▣ ' + item.title + ' ↗';
            link.title = item.summary || '';
          }
        } catch { delete link.dataset.checked; }
      };
      link.addEventListener('pointerenter',preview);
      link.addEventListener('focus',preview);
    }
    const bar = document.createElement('div');
    bar.className = 'chat-tools';
    bar.append(button(labels.reply, () => {
      replyId = message.id;
      reply.textContent = '↩ ' + message.author + ' ×';
      reply.hidden = false;
      input.focus();
    }));
    for (const icon of ['👍','❤️','💡','🔥','✅']) {
      const b = button(icon + (message.reactions?.[icon] || ''), () => act(icon,message.id));
      b.className = 'chat-reaction';
      bar.append(b);
    }
    const menu = document.createElement('details');
    const more = document.createElement('summary');
    more.textContent = '•••';
    more.setAttribute('aria-label', labels.more);
    menu.append(more, button(labels.report, () => { menu.open=false; act('report',message.id); }),
      button(labels.ignore, () => {
        muted.add(message.handle);
        writeStorage('chat-muted', Array.from(muted).slice(-200).join(','));
        restore.hidden = false;
        for (const el of list.children) if (el.dataset.handle === message.handle) el.hidden=true;
      }));
    for (const [label, url] of [[labels.forum,'/forum/new'],[labels.task,'/exchange/new']]) {
      menu.append(button(label, () => {
        const related = [message];
        const available = (displayed?.messages || []).filter(m => !muted.has(m.handle) && m.body);
        for (let i=0;i<4;i++) {
          const parent = available.find(m => m.id === related[0].reply_id);
          if (!parent || related.includes(parent)) break;
          related.unshift(parent);
        }
        for (const child of available) {
          if (related.length >= 8) break;
          if (!related.includes(child) && related.some(m => m.id === child.reply_id)) related.push(child);
        }
        const body = related.map(m=>m.body).join('\n\n').slice(0,2000);
        try { sessionStorage.setItem('chat-transfer',JSON.stringify({url,body,at:Date.now()})); } catch {}
        location.assign(url+'#chat-transfer');
      }));
    }
    if (!message.guardian) {
      menu.append(button('@' + message.author, () => {
        replyId = message.id;
        reply.textContent = '↩ ' + message.author + ' ×';
        reply.hidden = false;
        input.value = '@[' + message.author.replace(/[[\]]/g,'') + '] ' + input.value;
        menu.open = false;
        input.focus();
      }));
    }
    bar.append(menu);
    row.append(bar);
  }

  function buildMessage(message, index, batch = displayed?.messages) {
    const row = document.createElement('li');
    row.className = 'chat-message';
    row.dataset.messageId = message.id;

    const meta = document.createElement('div');
    meta.className = 'chat-message-meta';
    const author = document.createElement('strong');
    const avatar = document.createElement('canvas');
    avatar.width = avatar.height = 48;
    avatar.style.width = avatar.style.height = '24px';
    avatar.style.verticalAlign = 'middle';
    avatar.setAttribute('aria-hidden','true');
    const ctx = avatar.getContext('2d');
    const seed = parseInt(message.handle?.slice(0,4),16)||0;
    ctx.translate(24,24);
    ctx.fillStyle = message.guardian ? '#2549ce' : ['#ffc85b','#75d8ba','#ff956b','#9ebcff'][seed%4];
    ctx.strokeStyle='#13233e';ctx.lineWidth=2.5;
    ctx.beginPath();ctx.arc(0,0,17,0,7);ctx.fill();ctx.stroke();
    ctx.beginPath();ctx.ellipse(0,0,23,7,-0.5,0,Math.PI);ctx.stroke();
    if (message.guardian) {
      ctx.strokeStyle='white';ctx.lineWidth=4;
      ctx.beginPath();ctx.moveTo(-8,-2);ctx.lineTo(-2,4);ctx.lineTo(8,-7);ctx.stroke();
    } else {
      ctx.fillStyle='#13233e';
      for(const x of [-6,6]){ctx.beginPath();ctx.arc(x,-5,2.4,0,7);ctx.fill();}
      ctx.beginPath();ctx.arc(0,-2,5,0.2,2.8);ctx.stroke();
      ctx.fillStyle='white';ctx.beginPath();ctx.arc((seed%12)-6,-12,2,0,7);ctx.fill();
    }
    author.append(avatar,' '+message.author);
    const time = document.createElement('span');
    time.className = 'tabular-nums';
    time.textContent = message.written_at;
    meta.append(author, time);
    if (message.translated) {
      const label = document.createElement('span');
      label.textContent = panel.dataset.translated;
      meta.append(label);
    }

    const body = document.createElement('p');
    body.className = 'chat-message-body';
    body.textContent = message.body;
    row.append(meta, body);
    if (message.attachment?.startsWith('/media/images/')) {
      const link = document.createElement('a');
      link.href = message.attachment;
      const image = document.createElement('img');
      image.src = message.attachment;
      image.alt = panel.dataset.attachment;
      image.loading = 'lazy';
      image.className = 'max-h-40 rounded';
      link.append(image);
      row.append(link);
      const preview = async () => {
        if (link.dataset.checked) return;
        link.dataset.checked = '1';
        try {
          const response = await fetch('/api/v1/catalog/suggestions?q='+encodeURIComponent(product[2].replaceAll('-', ' ')), {signal:AbortSignal.timeout(3500)});
          if (!response.ok) return;
          const item = (await response.json()).find(x => x.slug === product[2]);
          if (item && link.isConnected) {
            link.textContent = '▣ ' + item.title + ' ↗';
            link.title = item.summary || '';
          }
        } catch { delete link.dataset.checked; }
      };
      link.addEventListener('pointerenter',preview);
      link.addEventListener('focus',preview);
    }
    decorate(row,message,body,batch);
    return row;
  }

  function render(next, follow) {
    const unchanged = displayed?.messages.length === next.messages.length
      && next.messages.every((message, index) => {
        const previous = displayed.messages[index];
        return message.id === previous.id && message.body === previous.body
          && JSON.stringify(message.reactions) === JSON.stringify(previous.reactions) && message.author === previous.author && message.translated === previous.translated;
      });
    const viewportTop = viewport.getBoundingClientRect().top;
    const keep = new Set(next.messages.map(message => message.id));
    const anchor = follow ? null : Array.from(list.children).find(row =>
      keep.has(row.dataset.messageId) && row.getBoundingClientRect().bottom > viewportTop
    );
    const distance = anchor?.getBoundingClientRect().top - viewportTop;
    const oldTop = viewport.scrollTop;

    if (!unchanged) list.replaceChildren(...next.messages.map(buildMessage));
    displayed = next;
    empty.hidden = next.enabled && next.messages.length > 0;
    empty.textContent = next.enabled
      ? panel.dataset.empty
      : panel.dataset.offline;

    if (follow) {
      viewport.scrollTop = viewport.scrollHeight;
    } else if (anchor) {
      const matching = Array.from(list.children).find(row => row.dataset.messageId === anchor.dataset.messageId);
      if (matching) {
        viewport.scrollTop += matching.getBoundingClientRect().top - viewportTop - distance;
      }
    } else {
      viewport.scrollTop = oldTop;
    }
    previousTop = viewport.scrollTop;
  }

  function latest(next, force) {
    const last = newestId(next);
    const hadLoaded = latestIds.size > 0;
    const prevIds = new Set(latestIds);
    latestIds = new Set(next.messages.map(message => message.id));

    if (!hadLoaded && !lastSeenId && last) {
      // First visit: establish baseline silently instead of showing a fake unread count.
      lastSeenId = last;
      writeStorage(LAST_SEEN_KEY, last);
    }

    if (!isDockOpen()) {
      const incoming = hadLoaded
        ? next.messages.filter(m => m && m.id && !prevIds.has(m.id) && !isOwnRecentMessage(m))
        : [];
      unreadCount = next.enabled ? computeUnreadAfter(next.messages, lastSeenId) : 0;
      unread = unreadCount > 0;
      render(next, false);
      if (incoming.length > 0) {
        maybeNotifySound(incoming[incoming.length - 1].id);
      }
      return;
    }

    if (force || !displayed?.enabled || (!displayed.newer && atBottom())) {
      markRead(last);
      render(next, true);
    } else if (!displayed.newer && (!last
      || newestId(displayed) === last
      || (!hadLoaded || next.messages.every(m => prevIds.has(m.id))))) {
      render(next, false);
    } else if (hadLoaded && last && !prevIds.has(last)) {
      const incoming = next.messages.filter(m => m && m.id && !prevIds.has(m.id) && !isOwnRecentMessage(m));
      displayed.newer = true;
      if (incoming.length > 0) {
        unread = true;
        unreadCount += incoming.length;
        maybeNotifySound(incoming[incoming.length - 1].id);
      }
      syncUnreadUi();
    }
  }

  function applyLiveMessages(incoming) {
    if (!displayed || !displayed.enabled || !Array.isArray(incoming) || incoming.length === 0) return;
    for (const m of incoming) {
      const i = displayed.messages.findIndex(prev => prev.id === m?.id);
      if (i >= 0) {
        displayed.messages[i] = m;
        list.querySelector('[data-message-id="'+m.id+'"]')?.replaceWith(buildMessage(m));
      }
    }
    const fresh = incoming.filter(m => m && m.id && !latestIds.has(m.id));
    if (!fresh.length) return;
    for (const m of fresh) latestIds.add(m.id);

    const othersFresh = fresh.filter(m => !isOwnRecentMessage(m));
    const notifyId = othersFresh.length ? othersFresh[othersFresh.length - 1].id : '';
    const lastId = fresh[fresh.length - 1].id;

    if (!isDockOpen()) {
      if (othersFresh.length > 0) {
        unread = true;
        unreadCount += othersFresh.length;
      }
      const limit = displayed.limit || 30;
      const merged = [...displayed.messages, ...fresh];
      const next = {
        ...displayed,
        older: displayed.older || merged.length > limit,
        newer: false,
        messages: merged.length > limit ? merged.slice(merged.length - limit) : merged,
      };
      render(next, false);
      if (notifyId) maybeNotifySound(notifyId);
      controls();
      return;
    }

    if (displayed.newer) {
      if (othersFresh.length > 0) {
        unread = true;
        unreadCount += othersFresh.length;
        if (notifyId) maybeNotifySound(notifyId);
      }
      controls();
      return;
    }

    const follow = atBottom();
    const limit = displayed.limit || 30;
    const merged = [...displayed.messages, ...fresh];
    const trimmed = merged.length > limit;
    const nextMessages = trimmed ? merged.slice(merged.length - limit) : merged;
    const next = {
      ...displayed,
      older: displayed.older || trimmed,
      newer: false,
      messages: nextMessages,
    };
    if (follow) {
      markRead(lastId);
      render(next, true);
      if (document.hidden && notifyId) maybeNotifySound(notifyId);
    } else {
      if (othersFresh.length > 0) {
        unread = true;
        unreadCount += othersFresh.length;
        if (notifyId) maybeNotifySound(notifyId);
      }
      render(next, false);
    }
    controls();
  }

  function applyHideMessage(id) {
    if (!displayed || !id) return;
    latestIds.delete(id);
    if (!displayed.messages.some(m => m.id === id)) return;
    const next = {
      ...displayed,
      messages: displayed.messages.filter(m => m.id !== id),
    };
    if (unreadCount > 0 && !isDockOpen()) {
      unreadCount = computeUnreadAfter(next.messages, lastSeenId);
      unread = unreadCount > 0;
    }
    render(next, false);
    controls();
  }

  // Fallback HTTP polling (active only while WebSocket is disconnected or unavailable)
  let pollDelayMs = 15000;
  let pollTimer = null;
  let inViewport = Boolean(dock) || !('IntersectionObserver' in window);
  let hasLoadedOnce = false;
  const MIN_POLL_MS = 10000;
  const MAX_POLL_MS = 60000;

  // WebSocket live transport state
  let ws = null;
  let wsConnected = false;
  let wsReconnectTimer = null;
  let wsBackoffMs = 1000;
  const WS_MAX_BACKOFF_MS = 15000;

  function clearPoll() {
    if (pollTimer !== null) {
      clearTimeout(pollTimer);
      pollTimer = null;
    }
  }

  function clearWsReconnect() {
    if (wsReconnectTimer !== null) {
      clearTimeout(wsReconnectTimer);
      wsReconnectTimer = null;
    }
  }

  function closeWs() {
    clearWsReconnect();
    wsConnected = false;
    if (ws) {
      const old = ws;
      ws = null;
      old.onopen = old.onmessage = old.onclose = old.onerror = null;
      try { old.close(1000); } catch {}
    }
  }

  function schedulePoll() {
    clearPoll();
    if (wsConnected || !inViewport || document.hidden) return;
    pollTimer = window.setTimeout(async () => {
      pollTimer = null;
      if (wsConnected || !inViewport || document.hidden) return;
      await read('latest', null, false);
      schedulePoll();
    }, pollDelayMs);
  }

  function buildWsUrl() {
    const proto = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
    const url = new URL(`${proto}//${window.location.host}/chat/ws`);
    if (displayed && !displayed.newer) {
      const last = newestId(displayed);
      if (last) url.searchParams.set('after', last);
      if (typeof displayed.generation === 'number') {
        url.searchParams.set('gen', String(displayed.generation));
      }
    }
    return url.toString();
  }

  function connectWs() {
    if (typeof WebSocket !== 'function' || !inViewport || document.hidden) return;
    if (ws && (ws.readyState === WebSocket.OPEN || ws.readyState === WebSocket.CONNECTING)) return;
    clearWsReconnect();

    let socket;
    try {
      socket = new WebSocket(buildWsUrl());
    } catch {
      schedulePoll();
      return;
    }
    ws = socket;

    socket.onopen = () => {
      if (ws !== socket) return;
      wsConnected = true;
      wsBackoffMs = 1000;
      clearPoll();
      if (connectionFailed) {
        connectionFailed = false;
        status.textContent = '';
        controls();
      }
    };

    socket.onmessage = (event) => {
      if (ws !== socket) return;
      let msg;
      try { msg = JSON.parse(event.data); } catch { return; }
      if (!msg || typeof msg.type !== 'string') return;

      if (msg.type === 'notice') { status.textContent = msg.notice; return; }
      if (msg.type === 'hello') {
        if (displayed && (displayed.generation !== msg.generation || displayed.enabled !== msg.enabled)) {
          read('latest', null, true);
        }
      } else if (msg.type === 'message' && msg.message) {
        applyLiveMessages([msg.message]);
      } else if (msg.type === 'batch' && Array.isArray(msg.messages)) {
        applyLiveMessages(msg.messages);
      } else if (msg.type === 'hide' && msg.id) {
        applyHideMessage(msg.id);
      } else if (msg.type === 'reset' || msg.type === 'sync') {
        read('latest', null, true);
      }
    };

    socket.onerror = () => {
      // onclose handles backoff + HTTP fallback cleanly
    };

    socket.onclose = () => {
      if (ws !== socket) return;
      ws = null;
      wsConnected = false;
      if (!inViewport || document.hidden) return;
      schedulePoll();
      const jitter = Math.floor(Math.random() * 350);
      const delay = Math.min(WS_MAX_BACKOFF_MS, wsBackoffMs) + jitter;
      wsBackoffMs = Math.min(WS_MAX_BACKOFF_MS, wsBackoffMs * 2);
      wsReconnectTimer = window.setTimeout(() => {
        wsReconnectTimer = null;
        connectWs();
      }, delay);
    };
  }

  async function fetchWindow(direction, cursor, force) {
    const prevGen = displayed?.generation;
    const prevLast = displayed ? newestId(displayed) : undefined;
    const prevCount = displayed?.messages?.length ?? 0;
    const query = direction === 'latest' ? '' : '?' + new URLSearchParams({ [direction]: cursor });
    try {
      const response = await fetch('/chat/window' + query, { headers: { Accept: 'application/json' } });
      if (!response.ok) throw new Error('Chat feed unavailable');
      const next = await response.json();

      if (connectionFailed) status.textContent = '';
      connectionFailed = false;
      const changed = prevGen !== next.generation
        || newestId(next) !== prevLast
        || next.messages.length !== prevCount;
      if (changed) {
        pollDelayMs = MIN_POLL_MS;
      } else if (direction === 'latest' && !force) {
        pollDelayMs = Math.min(MAX_POLL_MS, Math.round(pollDelayMs * 1.5));
      }
      if (displayed && displayed.generation !== next.generation) {
        markRead(newestId(next));
        latestIds.clear();
        render(next, true);
      } else if (!next.enabled) {
        markRead('');
        latestIds.clear();
        render(next, false);
      } else if (direction === 'latest') {
        latest(next, force);
      } else if (next.messages.length) {
        if (!next.newer) markRead(newestId(next));
        render(next, false);
      } else {
        displayed[direction === 'before' ? 'older' : 'newer'] = false;
      }
    } catch {
      connectionFailed = true;
      pollDelayMs = Math.min(MAX_POLL_MS, Math.round(pollDelayMs * 1.5));
      if (!displayed) empty.textContent = panel.dataset.loadError;
      status.textContent = panel.dataset.reconnecting;
    }
  }

  function activateChat() {
    if (!inViewport || document.hidden) return;
    pollDelayMs = MIN_POLL_MS;
    clearPoll();
    if (!initialized) { initialized = true; act('status'); }
    const initial = !hasLoadedOnce;
    if (initial || !wsConnected) {
      read('latest', null, initial).finally(() => {
        hasLoadedOnce = true;
        connectWs();
        if (!wsConnected) schedulePoll();
      });
    }
  }

  function read(direction = 'latest', cursor = null, force = false) {
    if (pending) return pending;
    pending = fetchWindow(direction, cursor, force).finally(() => {
      pending = null;
      controls();
    });
    controls();
    return pending;
  }

  function turn(direction) {
    const count = displayed?.messages.length ?? 0;
    if (pending || count === 0) return;
    // Keep an overlap so the same visible message can anchor the scroll position.
    const step = Math.max(1, Math.floor(displayed.limit / 3));
    const index = direction === 'before'
      ? Math.max(0, count - step)
      : Math.min(count - 1, step - 1);
    read(direction, displayed.messages[index].id);
  }

  olderButton.addEventListener('click', () => turn('before'));
  latestButton.addEventListener('click', () => {
    pollDelayMs = MIN_POLL_MS;
    read('latest', null, true).finally(() => {
      connectWs();
      if (!wsConnected) schedulePoll();
    });
  });
  viewport.addEventListener('scroll', () => {
    const currentTop = viewport.scrollTop;
    if (currentTop < previousTop && currentTop <= edge && displayed?.older) {
      turn('before');
    } else if (currentTop > previousTop && atBottom() && displayed?.newer) {
      turn('after');
    } else if (atBottom() && !displayed?.newer && unread) {
      markRead(newestId(displayed));
    }
    previousTop = currentTop;
    controls();
  }, { passive: true });

  emoji.addEventListener('click', event => {
    const button = event.target.closest('[data-emoji]');
    if (!button) return;
    const from = input.selectionStart;
    const to = input.selectionEnd;
    const value = input.value.slice(0, from) + button.dataset.emoji + input.value.slice(to);
    if (Array.from(value).length > maxLength) {
      status.textContent = panel.dataset.lengthLimit;
      return;
    }
    input.setRangeText(button.dataset.emoji, from, to, 'end');
    emoji.open = false;
    input.focus();
  });
  document.addEventListener('click', event => {
    if (emoji.open && !emoji.contains(event.target)) emoji.open = false;
  });
  emoji.addEventListener('keydown', event => {
    if (event.key === 'Escape' && emoji.open) {
      event.preventDefault();
      emoji.open = false;
      emojiToggle.focus();
    }
  });

  form.addEventListener('submit', async event => {
    event.preventDefault();
    const body = input.value.trim();
    if (body.normalize('NFKC').match(contact)) { clean.hidden=false; clean.focus(); status.textContent=labels.remove; return; }
    const file = fileInput.files[0];
    if (sending || (!body && !file)) return;
    if (Array.from(body).length > maxLength) {
      status.textContent = panel.dataset.lengthLimit;
      return;
    }
    sending = true;
    status.textContent = '';
    controls();
    try {
      if (file && !uploadedId) {
        if (file.size > 20 * 1024 * 1024) { status.textContent = panel.dataset.imageLimit; return; }
        status.textContent = panel.dataset.imageProcessing;
        const upload = await fetch('/chat/images', { method: 'POST', body: file, headers: { Accept: 'application/json' } });
        if (!upload.ok) {
          status.textContent = upload.status === 401 ? panel.dataset.imageLogin : panel.dataset.imageError;
          return;
        }
        uploadedId = (await upload.json()).id;
      }
      const payload = new URLSearchParams({ body });
      if (replyId) payload.set('reply_id',replyId);
      if (uploadedId) payload.set('image_id', uploadedId);
      const selfFp = { body: body.trim().toLowerCase(), hasFile: Boolean(uploadedId), at: Date.now() };
      recentSelfPosts.push(selfFp);
      const response = await fetch(form.action, {
        method: 'POST',
        headers: { Accept: 'application/json' },
        body: payload
      });
      if (response.status === 204 || response.status === 202) {
        bindMember();
        reply.click();
        if (input.value.trim() === body) { form.reset(); input.required = true; uploadedId = undefined; }
        status.textContent = response.status === 202 ? (await response.json()).notice : panel.dataset.sent;
        pollDelayMs = MIN_POLL_MS;
        if (!wsConnected) {
          if (pending) await pending;
          await read('latest', null, true);
          schedulePoll();
        }
       } else if (response.status === 422) {
        recentSelfPosts = recentSelfPosts.filter(item => item !== selfFp);
        status.textContent = (await response.json()).notice;
      } else if (response.status === 409) {
        recentSelfPosts = recentSelfPosts.filter(item => item !== selfFp);
        if (pending) await pending;
        await read();
        schedulePoll();
      } else {
        recentSelfPosts = recentSelfPosts.filter(item => item !== selfFp);
        status.textContent = response.status === 429
          ? panel.dataset.rateLimit
          : panel.dataset.sendError;
      }
    } catch {
      recentSelfPosts = recentSelfPosts.filter(item => item !== selfFp);
      status.textContent = panel.dataset.sendError;
    } finally {
      sending = false;
      controls();
    }
  });

  if (dock) {
    dock.addEventListener('toggle', () => {
      if (dock.open) {
        inViewport = true;
        if (hasLoadedOnce && displayed?.enabled) {
          markRead(newestId(displayed));
          if (!displayed.newer) {
            viewport.scrollTop = viewport.scrollHeight;
            previousTop = viewport.scrollTop;
          }
          controls();
        }
        activateChat();
      }
    });
    activateChat();
  } else if ('IntersectionObserver' in window) {
    const observer = new IntersectionObserver(entries => {
      const visible = entries.some(entry => entry.isIntersecting);
      if (visible === inViewport) return;
      inViewport = visible;
      if (inViewport) {
        activateChat();
      } else {
        clearPoll();
        closeWs();
      }
    }, { rootMargin: '320px 0px' });
    observer.observe(panel);
  } else {
    activateChat();
  }

  panel.addEventListener('focusin', () => {
    if (!inViewport) {
      inViewport = true;
      activateChat();
    }
  });

  document.addEventListener('visibilitychange', () => {
    syncUnreadUi();
    if (!document.hidden && inViewport) {
      activateChat();
    } else if (document.hidden) {
      clearPoll();
      closeWs();
    }
  });
  window.addEventListener('online', () => {
    if (inViewport && !document.hidden) activateChat();
  });
  window.addEventListener('pagehide', () => {
    document.title = baseTitle;
    clearPoll();
    closeWs();
  });
})();
