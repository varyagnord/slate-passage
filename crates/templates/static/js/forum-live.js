(() => {
  const topicWrap = document.querySelector('[data-forum-topic-id]');
  if (!topicWrap) return;

  const labels = topicWrap.dataset;
  const roles = new Map(Array.from(topicWrap.querySelectorAll('[data-forum-roles] span'), el => [el.dataset.role, el.textContent]));
  const topicId = topicWrap.dataset.forumTopicId;
  const typingEl = document.getElementById('forum-typing');
  let ws = null;
  let reconnectTimer = null;
  let reconnectAttempt = 0;
  let typingHideTimer = null;
  let lastTypingSent = 0;

  function clearComposerOnSuccess(event) {
    const form = event.target.closest?.('[data-forum-reply-form]');
    if (!form) return;
    const ok = Boolean(event.detail?.ctx?.response?.raw?.ok);
    if (!ok) return;
    form.reset();
    form.querySelector('[data-quote-clear]')?.click();
  }
  document.addEventListener('htmx:after:request', clearComposerOnSuccess);

  function showTyping(author) {
    if (!typingEl) return;
    typingEl.textContent = `${author || labels.member} ${labels.typing}`;
    typingEl.hidden = false;
    if (typingHideTimer !== null) clearTimeout(typingHideTimer);
    typingHideTimer = window.setTimeout(() => {
      typingHideTimer = null;
      typingEl.hidden = true;
    }, 3200);
  }

  function updateRepliesCounter(count) {
    if (typeof count !== 'number') return;
    const headerCounter = document.getElementById('forum-replies-count');
    if (headerCounter) headerCounter.textContent = String(count);
    const discussionCounter = document.getElementById('forum-discussion-count');
    if (discussionCounter) discussionCounter.textContent = `(${count})`;
  }

  function appendPost(ev) {
    if (!ev?.id) return;
    updateRepliesCounter(ev.count);
    if (document.getElementById(`post-${ev.id}`)) return;
    let list = document.querySelector('#forum-discussion .forum-reply-list');
    if (!list) {
      if (typeof window.htmx?.ajax === 'function') {
        window.htmx.ajax('GET', window.location.pathname, {
          target: '#forum-discussion',
          select: '#forum-discussion > *',
          swap: 'innerMorph transition:true',
        });
      }
      return;
    }

    const li = document.createElement('li');
    li.id = `post-${ev.id}`;
    li.dataset.postId = ev.id;
    li.dataset.postAuthor = ev.author || '';
    li.className = `forum-post-card${ev.is_ai_helper ? ' is-ai-helper' : ''}`;

    const header = document.createElement('header');
    header.className = 'forum-post-head';
    const authorBox = document.createElement('div');
    authorBox.className = 'forum-post-author';
    const avatar = document.createElement('span');
    avatar.className = `forum-avatar forum-avatar-sm${ev.is_ai_helper ? ' is-ai' : ''}`;
    avatar.setAttribute('aria-hidden', 'true');
    avatar.textContent = ev.author_initial || '•';
    if (/^[0-9a-f-]{36}$/.test(ev.photo)) {
      const img = document.createElement("img");
      img.src = "/photos/" + ev.photo + "?w=32"; img.srcset = "/photos/" + ev.photo + "?w=64 2x"; img.alt = ""; img.className = "profile-icon";
      avatar.replaceChildren(img);
    }
    const metaWrap = document.createElement('div');
    const nameLine = document.createElement('p');
    nameLine.className = 'forum-author-name';
    const strong = document.createElement('strong');
    strong.textContent = ev.author || '';
    const roleSpan = document.createElement('span');
    roleSpan.className = 'forum-meta';
    roleSpan.textContent = ` · ${roles.get(ev.author_role) || ev.author_role || ''}`;
    nameLine.append(strong, roleSpan);
    const dateLine = document.createElement('p');
    dateLine.className = 'forum-meta';
    dateLine.textContent = ev.date || '';
    metaWrap.append(nameLine, dateLine);
    authorBox.append(avatar, metaWrap);
    header.append(authorBox);
    li.append(header);

    if (ev.quoted_excerpt) {
      const ref = document.createElement('div');
      ref.className = 'forum-quote-ref';
      const a = document.createElement('a');
      a.className = 'forum-quote-jump';
      a.href = ev.reply_to_post_id ? '#post-' + encodeURIComponent(ev.reply_to_post_id) : '#topic-body';
      if (ev.reply_to_post_id) a.dataset.jumpPost = ev.reply_to_post_id;
      const qMeta = document.createElement('span');
      qMeta.className = 'forum-meta';
      qMeta.textContent = ev.quoted_author ? `${labels.replyTo} ${ev.quoted_author}: ` : `${labels.reply}: `;
      const qTxt = document.createElement('span');
      qTxt.className = 'forum-quote-text';
      qTxt.textContent = `«${ev.quoted_excerpt}»`;
      a.append(qMeta, qTxt);
      ref.append(a);
      li.append(ref);
    }

    const body = document.createElement('div');
    body.className = 'prose forum-body';
    body.dataset.postBody = '';
    body.innerHTML = ev.html || '';
    li.append(body);
    list.append(li);
    if (typingEl) typingEl.hidden = true;
  }

  function applyVote(ev) {
    const selector = ev.post_id
      ? `#post-${CSS.escape(ev.post_id)} [data-forum-vote-count], #post-${CSS.escape(ev.post_id)} .tabular-nums`
      : '.forum-question-actions [data-forum-vote-count]';
    const el = document.querySelector(selector);
    if (el && typeof ev.votes === 'number') {
      el.textContent = String(ev.votes);
    }
  }

  function applySolution(ev) {
    if (!ev?.post_id) return;
    document.querySelectorAll('.forum-post-card.is-solution').forEach((n) => n.classList.remove('is-solution'));
    document.getElementById(`post-${ev.post_id}`)?.classList.add('is-solution');
    const banner = document.getElementById('forum-solution-banner');
    if (banner) {
      const box = document.createElement('section');
      box.className = 'forum-solution-summary';
      const head = document.createElement('div');
      head.className = 'forum-solution-head';
      const title = document.createElement('strong');
      title.textContent = labels.solved;
      const meta = document.createElement('span');
      meta.className = 'forum-meta';
      meta.textContent = `${labels.author}: ${ev.author || ''}`;
      head.append(title, meta);
      const ex = document.createElement('p');
      ex.className = 'forum-solution-excerpt';
      ex.textContent = ev.excerpt || '';
      box.append(head, ex);
      banner.replaceChildren(box);
    }
  }

  function connect() {
    if (!topicId || typeof WebSocket !== 'function' || document.hidden) return;
    if (ws && (ws.readyState === WebSocket.OPEN || ws.readyState === WebSocket.CONNECTING)) return;
    const proto = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
    const url = new URL(`${proto}//${window.location.host}/forum/ws/topics/${encodeURIComponent(topicId)}`);
    const lastPost = document.querySelector('#forum-discussion .forum-post-card:last-of-type');
    if (lastPost?.dataset.postId) url.searchParams.set('after', lastPost.dataset.postId);

    let sock;
    try {
      sock = new WebSocket(url.toString());
    } catch {
      return;
    }
    ws = sock;
    sock.onopen = () => {
      if (ws === sock) reconnectAttempt = 0;
    };
    sock.onmessage = (event) => {
      if (ws !== sock) return;
      let frame;
      try { frame = JSON.parse(event.data); } catch { return; }
      if (!frame || typeof frame.type !== 'string') return;
      if (frame.type === 'post_added') appendPost(frame);
      else if (frame.type === 'vote_updated') applyVote(frame);
      else if (frame.type === 'solution_marked') applySolution(frame);
      else if (frame.type === 'typing') showTyping(frame.author || '');
      else if (frame.type === 'sync' && typeof window.htmx?.ajax === 'function') {
        window.htmx.ajax('GET', window.location.pathname, {
          target: '#forum-discussion',
          select: '#forum-discussion > *',
          swap: 'innerMorph transition:true',
        });
      }
    };
    sock.onclose = () => {
      if (ws !== sock) return;
      ws = null;
      if (document.hidden || reconnectTimer !== null) return;
      const base = Math.min(30000, 1500 * Math.pow(2, Math.min(reconnectAttempt, 5)));
      const jitter = Math.floor(Math.random() * 600);
      reconnectAttempt += 1;
      reconnectTimer = window.setTimeout(() => {
        reconnectTimer = null;
        connect();
      }, base + jitter);
    };
  }

  function closeSocket() {
    if (reconnectTimer !== null) {
      clearTimeout(reconnectTimer);
      reconnectTimer = null;
    }
    if (ws) {
      const old = ws;
      ws = null;
      try { old.close(1000); } catch {}
    }
  }

  document.addEventListener('input', (event) => {
    if (!event.target.matches?.('[data-forum-textarea]')) return;
    if (!ws || ws.readyState !== WebSocket.OPEN) return;
    const now = Date.now();
    if (now - lastTypingSent < 2200) return;
    lastTypingSent = now;
    try { ws.send(JSON.stringify({ type: 'typing' })); } catch {}
  });

  document.addEventListener('keydown', (event) => {
    if (!(event.ctrlKey || event.metaKey) || event.key !== 'Enter') return;
    if (!event.target.matches?.('[data-forum-textarea]')) return;
    const form = event.target.closest?.('[data-forum-reply-form]');
    if (!form) return;
    event.preventDefault();
    if (typeof form.requestSubmit === 'function') form.requestSubmit();
    else form.submit();
  });

  document.addEventListener('visibilitychange', () => {
    if (document.hidden) closeSocket();
    else connect();
  });
  window.addEventListener('online', () => {
    if (!document.hidden) connect();
  });
  window.addEventListener('pagehide', closeSocket);

  connect();
})();
