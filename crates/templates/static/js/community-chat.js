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

  let displayed = null;
  let latestIds = new Set();
  let unread = false;
  let sending = false;
  let pending = null;
  let previousTop = 0;
  let connectionFailed = false;
  const edge = 36;
  const maxLength = 600;

  const atBottom = () => viewport.scrollHeight - viewport.clientHeight - viewport.scrollTop <= edge;
  const newestId = (window) => window.messages.at(-1)?.id;

  function controls() {
    const enabled = displayed?.enabled ?? true;
    const canJump = displayed?.newer || unread || !atBottom() || connectionFailed;
    olderButton.disabled = !displayed?.older || !enabled || pending !== null;
    latestButton.disabled = !canJump || pending !== null;
    latestButton.textContent = unread ? 'Новые сообщения ↓' : connectionFailed ? 'Обновить' : 'К последним';
    input.disabled = !enabled;
    send.disabled = !enabled || sending;
    emoji.inert = !enabled;
    if (!enabled) emoji.open = false;
  }

  function buildMessage(message) {
    const row = document.createElement('li');
    row.className = 'chat-message';
    row.dataset.messageId = message.id;

    const meta = document.createElement('div');
    meta.className = 'chat-message-meta';
    const author = document.createElement('strong');
    author.textContent = message.author;
    const time = document.createElement('span');
    time.className = 'tabular-nums';
    time.textContent = message.written_at;
    meta.append(author, time);
    if (message.translated) {
      const label = document.createElement('span');
      label.textContent = 'Перевод';
      meta.append(label);
    }

    const body = document.createElement('p');
    body.className = 'chat-message-body';
    body.textContent = message.body;
    row.append(meta, body);
    return row;
  }

  function render(next, follow) {
    const unchanged = displayed?.messages.length === next.messages.length
      && next.messages.every((message, index) => {
        const previous = displayed.messages[index];
        return message.id === previous.id && message.body === previous.body
          && message.author === previous.author && message.translated === previous.translated;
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
      ? 'Сообщений пока нет. Задайте первый вопрос.'
      : 'Чат сообщества сейчас выключен.';

    if (follow) {
      viewport.scrollTop = viewport.scrollHeight;
    } else if (anchor) {
      const matching = Array.from(list.children).find(row => row.dataset.messageId === anchor.dataset.messageId);
      viewport.scrollTop += matching.getBoundingClientRect().top - viewportTop - distance;
    } else {
      viewport.scrollTop = oldTop;
    }
    previousTop = viewport.scrollTop;
  }

  function latest(next, force) {
    const last = newestId(next);
    const latestChanged = latestIds.size > 0 && last && !latestIds.has(last);
    latestIds = new Set(next.messages.map(message => message.id));
    if (force || !displayed?.enabled || (!displayed.newer && atBottom())) {
      unread = false;
      render(next, true);
    } else if (!displayed.newer && (!last
      || newestId(displayed) === last
      || (!latestChanged && displayed.messages.some(message => message.id === last)))) {
      render(next, false);
    } else if (latestChanged || (last && !displayed.messages.some(message => message.id === last))) {
      displayed.newer = true;
      unread ||= Boolean(latestChanged);
    }
  }

  let pollDelayMs = 10000;
  let pollTimer = null;
  let inViewport = !('IntersectionObserver' in window);
  let hasLoadedOnce = false;
  const MIN_POLL_MS = 10000;
  const MAX_POLL_MS = 60000;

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
        unread = false;
        latestIds.clear();
        render(next, true);
      } else if (!next.enabled) {
        unread = false;
        latestIds.clear();
        render(next, false);
      } else if (direction === 'latest') {
        latest(next, force);
      } else if (next.messages.length) {
        if (!next.newer) unread = false;
        render(next, false);
      } else {
        displayed[direction === 'before' ? 'older' : 'newer'] = false;
      }
    } catch {
      connectionFailed = true;
      pollDelayMs = Math.min(MAX_POLL_MS, Math.round(pollDelayMs * 1.5));
      if (!displayed) empty.textContent = 'Не удалось загрузить сообщения.';
      status.textContent = 'Связь потеряна. Повторяем загрузку.';
    }
  }

  function clearPoll() {
    if (pollTimer !== null) {
      clearTimeout(pollTimer);
      pollTimer = null;
    }
  }

  function schedulePoll() {
    clearPoll();
    if (!inViewport || document.hidden) return;
    pollTimer = window.setTimeout(async () => {
      pollTimer = null;
      if (!inViewport || document.hidden) return;
      await read('latest', null, false);
      schedulePoll();
    }, pollDelayMs);
  }

  function activateChat() {
    if (!inViewport || document.hidden) return;
    pollDelayMs = MIN_POLL_MS;
    clearPoll();
    read('latest', null, !hasLoadedOnce).finally(() => {
      hasLoadedOnce = true;
      schedulePoll();
    });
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
    read('latest', null, true).finally(schedulePoll);
  });
  viewport.addEventListener('scroll', () => {
    const currentTop = viewport.scrollTop;
    if (currentTop < previousTop && currentTop <= edge && displayed?.older) {
      turn('before');
    } else if (currentTop > previousTop && atBottom() && displayed?.newer) {
      turn('after');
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
      status.textContent = 'Максимум 600 символов.';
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
    if (sending || !body) return;
    if (Array.from(body).length > maxLength) {
      status.textContent = 'Максимум 600 символов.';
      return;
    }
    sending = true;
    status.textContent = '';
    controls();
    try {
      const response = await fetch(form.action, {
        method: 'POST',
        headers: { Accept: 'application/json' },
        body: new URLSearchParams({ body })
      });
      if (response.status === 204) {
        if (input.value.trim() === body) form.reset();
        status.textContent = 'Сообщение отправлено.';
        pollDelayMs = MIN_POLL_MS;
        if (pending) await pending;
        await read('latest', null, true);
        schedulePoll();
      } else if (response.status === 409) {
        if (pending) await pending;
        await read();
        schedulePoll();
      } else {
        status.textContent = response.status === 429
          ? 'Подождите несколько секунд.'
          : 'Сообщение не отправилось.';
      }
    } catch {
      status.textContent = 'Сообщение не отправилось.';
    } finally {
      sending = false;
      controls();
    }
  });

  if ('IntersectionObserver' in window) {
    const observer = new IntersectionObserver(entries => {
      const visible = entries.some(entry => entry.isIntersecting);
      if (visible === inViewport) return;
      inViewport = visible;
      if (inViewport) {
        activateChat();
      } else {
        clearPoll();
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
    if (!document.hidden && inViewport) {
      activateChat();
    } else if (document.hidden) {
      clearPoll();
    }
  });
  window.addEventListener('online', () => {
    if (inViewport && !document.hidden) activateChat();
  });
})();
