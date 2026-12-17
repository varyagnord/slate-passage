(() => {
  const section = document.getElementById('messages');
  const typingEl = document.getElementById('thread-typing');
  const textarea = document.getElementById('message-body');
  const form = document.querySelector('[data-thread-compose]');
  const typingLabel = section?.dataset.typingLabel || 'печатает…';
  const quoteLabel = section?.dataset.quoteLabel || 'Цитировать';

  const quoteIdInput = form?.querySelector('[data-quote-id-input]');
  const quoteExcerptInput = form?.querySelector('[data-quote-excerpt-input]');
  const quoteBar = form?.querySelector('[data-quote-bar]');
  const quoteBarAuthor = form?.querySelector('[data-quote-bar-author]');
  const quoteBarExcerpt = form?.querySelector('[data-quote-bar-excerpt]');
  const quoteClearBtn = form?.querySelector('[data-quote-clear]');

  const copilotStatus = form?.querySelector('[data-copilot-status]');
  const copilotSources = form?.querySelector('[data-copilot-sources]');
  const templatesDialog = section?.querySelector('[data-templates-dialog]');
  const templatesSaveStatus = templatesDialog?.querySelector('[data-templates-save-status]');

  let ws = null;
  let activeThreadId = '';
  let reconnectTimer = null;
  let typingHideTimer = null;
  let copilotAbort = null;
  let backoffMs = 1000;
  let lastTypingEmit = 0;
  const MAX_BACKOFF_MS = 15000;

  function getContainer() {
    return document.getElementById('thread-messages');
  }

  function getThreadId() {
    return getContainer()?.dataset.threadId?.trim() || '';
  }

  function getLastMessageId() {
    const items = getContainer()?.querySelectorAll('li[data-message-id]');
    if (!items || !items.length) return '';
    return items[items.length - 1].dataset.messageId || '';
  }

  function clampExcerpt(text, maxChars = 240) {
    const clean = String(text || '').replace(/\s+/g, ' ').trim();
    const chars=Array.from(clean);
    return chars.length<=maxChars?clean:chars.slice(0,maxChars-1).join('')+'…';
  }

  function resolvePlaceholders(raw) {
    const title = section?.dataset.moduleTitle || '';
    const version = section?.dataset.moduleVersion || '';
    const builds = section?.dataset.moduleBuilds || '';
    const php = section?.dataset.modulePhp || '';
    const docsUrl = section?.dataset.moduleDocsUrl || '';
    return String(raw || '')
      .replaceAll('{{module}}', title)
      .replaceAll('{{version}}', version)
      .replaceAll('{{builds}}', builds)
      .replaceAll('{{php}}', php)
      .replaceAll('{{docs_url}}', docsUrl);
  }

  function setAttachedQuote(messageId, author, excerpt) {
    if (!quoteIdInput || !quoteExcerptInput || !quoteBar) return;
    const cleanExcerpt = clampExcerpt(excerpt, 320);
    if (!messageId || !cleanExcerpt) return;
    quoteIdInput.value = messageId;
    quoteExcerptInput.value = cleanExcerpt;
    if (quoteBarAuthor) quoteBarAuthor.textContent = author || 'Сообщение';
    if (quoteBarExcerpt) quoteBarExcerpt.textContent = cleanExcerpt;
    quoteBar.hidden = false;
    quoteBar.scrollIntoView({block:'nearest'});
    if(!matchMedia('(prefers-reduced-motion: reduce)').matches)
      quoteBar.animate([{opacity:.25,transform:'translateY(-5px)'},{opacity:1,transform:'none'}],{duration:210});
    if(textarea?.miro) textarea.miro.focus(); else textarea?.focus();
  }

  function clearAttachedQuote() {
    if (quoteIdInput) quoteIdInput.value = '';
    if (quoteExcerptInput) quoteExcerptInput.value = '';
    if (quoteBar) quoteBar.hidden = true;
  }

  function jumpToMessage(messageId) {
    if (!messageId) return;
    const target = document.getElementById(`msg-${messageId}`);
    if (!target) return;
    target.scrollIntoView({ behavior: 'smooth', block: 'center' });
    target.classList.remove('is-quote-target');
    void target.offsetWidth;
    target.classList.add('is-quote-target');
    window.setTimeout(() => target.classList.remove('is-quote-target'), 1800);
  }

  function getSelectedTextInside(element) {
    const sel = window.getSelection?.();
    if (!sel || sel.isCollapsed || sel.rangeCount === 0) return '';
    const text = sel.toString().trim();
    if (!text) return '';
    const anchorIn = element.contains(sel.anchorNode);
    const focusIn = element.contains(sel.focusNode);
    return anchorIn && focusIn ? text : '';
  }

  function insertIntoTextarea(text, replaceAll = false) {
    if (!textarea || !text) return;
    if (!replaceAll && textarea.miro?.insertText(text)) return;
    if (replaceAll || !textarea.value.trim()) {
      textarea.value = text.slice(0, textarea.maxLength || 2000);
    } else {
      const start = textarea.selectionStart ?? textarea.value.length;
      const end = textarea.selectionEnd ?? textarea.value.length;
      const sep = start > 0 && !/\s$/.test(textarea.value.slice(0, start)) ? '\n\n' : '';
      const next = `${textarea.value.slice(0, start)}${sep}${text}${textarea.value.slice(end)}`;
      textarea.value = next.slice(0, textarea.maxLength || 2000);
    }
    if(textarea.miro) textarea.miro.focus(); else textarea.focus();
    textarea.dispatchEvent(new Event('input', { bubbles: true }));
  }

  function buildMessageItem(msg) {
    const li = document.createElement('li');
    li.id = `msg-${msg.id}`;
    li.dataset.messageId = msg.id;
    li.dataset.messageAuthor = msg.author || '';
    li.className = msg.own
      ? 'thread-msg max-w-[92%] rounded-xl p-3.5 ml-auto border border-blue-200 bg-blue-50/90'
      : 'thread-msg max-w-[92%] rounded-xl p-3.5 border border-slate-200 bg-slate-50';

    const meta = document.createElement('div');
    meta.className = 'flex flex-wrap items-center justify-between gap-x-4 gap-y-1 text-xs text-slate-600';
    const left = document.createElement('div');
    left.className = 'flex flex-wrap items-center gap-2';
    const strong = document.createElement('strong');
    strong.className = 'font-semibold text-slate-900';
    strong.textContent = msg.author || '';
    left.append(strong);

    if (msg.origin_channel === 'telegram' || msg.origin_channel === 'max' || msg.origin_channel === 'email') {
      const originBadge = document.createElement('span');
      const labels = {
        telegram: ['через Telegram', 'rounded border border-sky-200 bg-sky-50 px-1.5 py-0.5 text-[11px] font-medium text-sky-800'],
        max: ['через MAX', 'rounded border border-indigo-200 bg-indigo-50 px-1.5 py-0.5 text-[11px] font-medium text-indigo-800'],
        email: ['через Email', 'rounded border border-emerald-200 bg-emerald-50 px-1.5 py-0.5 text-[11px] font-medium text-emerald-800'],
      };
      const [label, cls] = labels[msg.origin_channel];
      originBadge.className = cls;
      originBadge.textContent = label;
      left.append(originBadge);
    }

    const right = document.createElement('div');
    right.className = 'flex items-center gap-3';
    const time = document.createElement('span');
    time.textContent = msg.written_at || '';
    right.append(time);
    if (msg.own) {
      const tick = document.createElement('span');
      tick.className = `thread-read-tick${msg.is_read ? ' is-read' : ''}`;
      tick.dataset.readTick = '';
      tick.textContent = msg.is_read ? '✓✓' : '✓';
      tick.title = msg.is_read ? 'Прочитано' : 'Отправлено';
      right.append(tick);
    }
    const quoteBtn = document.createElement('button');
    quoteBtn.type = 'button';
    quoteBtn.className = 'thread-quote-action text-xs font-medium text-blue-700 hover:underline';
    quoteBtn.dataset.quoteBtn = msg.id;
    quoteBtn.textContent = quoteLabel;
    right.append(quoteBtn);
    meta.append(left, right);
    li.append(meta);

    if (msg.quoted_excerpt) {
      const quoteLink = document.createElement('a');
      quoteLink.className = 'thread-quote-card mt-2 block';
      if (msg.reply_to_id) {
        quoteLink.href = `#msg-${encodeURIComponent(msg.reply_to_id)}`;
        quoteLink.dataset.jumpMessage = msg.reply_to_id;
      } else {
        quoteLink.href = '#messages';
      }
      const qAuthor = document.createElement('span');
      qAuthor.className = 'thread-quote-author';
      qAuthor.textContent = msg.reply_to_author || 'Цитата из диалога';
      const qText = document.createElement('span');
      qText.className = 'thread-quote-text';
      qText.textContent = msg.quoted_excerpt;
      quoteLink.append(qAuthor, qText);
      li.append(quoteLink);
    }

    const body = document.createElement('div');
    body.className = 'mt-2 wrap-anywhere whitespace-pre-wrap text-sm leading-relaxed text-slate-900';
    body.dataset.messageBody = '';
    body.dataset.formatted = '';
    body.setAttribute('hx-ignore','');
    // Only the server's restricted renderer supplies this field. Raw text stays text.
    if (msg.rendered) body.innerHTML = msg.rendered;
    else body.textContent = msg.body || '';
    li.append(body);
    return li;
  }

  function appendMessages(incoming) {
    const container = getContainer();
    if (!container || !Array.isArray(incoming) || !incoming.length) return;
    let list = container.querySelector('[data-thread-list]') || container.querySelector('ol');
    if (!list) {
      list = document.createElement('ol');
      list.className = 'space-y-3';
      list.dataset.threadList = '';
      container.append(list);
    }

    let appended = false;
    for (const msg of incoming) {
      if (!msg || !msg.id) continue;
      if (list.querySelector(`li[data-message-id="${CSS.escape(msg.id)}"]`)) continue;
      list.append(buildMessageItem(msg));
      appended = true;
    }

    if (appended) {
      const empty = container.querySelector('[data-thread-empty]');
      if (empty) empty.remove();
      if (typingEl) typingEl.hidden = true;
      const last = list.lastElementChild;
      if (last && typeof last.scrollIntoView === 'function') {
        last.scrollIntoView({ behavior: 'smooth', block: 'nearest' });
      }
    }
  }

  function showTyping(author) {
    if (!typingEl) return;
    typingEl.textContent = author ? `${author} ${typingLabel}` : typingLabel;
    typingEl.hidden = false;
    if (typingHideTimer !== null) clearTimeout(typingHideTimer);
    typingHideTimer = window.setTimeout(() => {
      typingHideTimer = null;
      typingEl.hidden = true;
    }, 3500);
  }

  function clearReconnect() {
    if (reconnectTimer !== null) {
      clearTimeout(reconnectTimer);
      reconnectTimer = null;
    }
  }

  function closeSocket() {
    clearReconnect();
    if (ws) {
      const old = ws;
      ws = null;
      old.onopen = old.onmessage = old.onclose = old.onerror = null;
      try { old.close(1000); } catch {}
    }
  }

  function connect() {
    if (typeof WebSocket !== 'function' || document.hidden) return;
    const threadId = getThreadId();
    if (!threadId) return;
    if (ws && activeThreadId === threadId && (ws.readyState === WebSocket.OPEN || ws.readyState === WebSocket.CONNECTING)) {
      return;
    }
    if (activeThreadId && activeThreadId !== threadId) closeSocket();
    activeThreadId = threadId;
    clearReconnect();

    const proto = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
    const url = new URL(`${proto}//${window.location.host}/messages/ws/${encodeURIComponent(threadId)}`);
    const lastId = getLastMessageId();
    if (lastId) url.searchParams.set('after', lastId);

    let socket;
    try {
      socket = new WebSocket(url.toString());
    } catch {
      return;
    }
    ws = socket;

    socket.onopen = () => {
      if (ws !== socket) return;
      backoffMs = 1000;
      if (!document.hidden) {
        try { socket.send(JSON.stringify({ type: 'read' })); } catch {}
      }
    };

    socket.onmessage = (event) => {
      if (ws !== socket) return;
      let frame;
      try { frame = JSON.parse(event.data); } catch { return; }
      if (!frame || typeof frame.type !== 'string') return;

      if (frame.type === 'translated' && frame.message) {
        const node = document.getElementById('msg-' + frame.message.id)?.querySelector('[data-message-body]');
        if (node) node.replaceChildren(...buildMessageItem(frame.message).querySelector('[data-message-body]').childNodes);
        return;
      }
      if (frame.type === 'message' && frame.message) {
        appendMessages([frame.message]);
        if (!frame.message.own && !document.hidden) {
          try { socket.send(JSON.stringify({ type: 'read' })); } catch {}
        }
      } else if (frame.type === 'batch' && Array.isArray(frame.messages)) {
        appendMessages(frame.messages);
        if (!document.hidden) {
          try { socket.send(JSON.stringify({ type: 'read' })); } catch {}
        }
      } else if (frame.type === 'typing') {
        showTyping(frame.author || '');
      } else if (frame.type === 'read') {
        for (const tick of document.querySelectorAll('#thread-messages [data-read-tick]')) {
          tick.textContent = '✓✓';
          tick.classList.add('is-read');
          if (frame.read_at) tick.title = `Прочитано ${frame.read_at}`;
        }
      } else if (frame.type === 'presence') {
        const p = document.getElementById('thread-presence');
        if (p) {
          const viewers = Number(frame.viewers || 1);
          p.textContent = viewers > 1 ? 'Собеседник онлайн в диалоге' : '';
          p.hidden = viewers <= 1;
        }
      }
    };

    socket.onclose = () => {
      if (ws !== socket) return;
      ws = null;
      if (document.hidden || !getThreadId()) return;
      const delay = Math.min(MAX_BACKOFF_MS, backoffMs) + Math.floor(Math.random() * 300);
      backoffMs = Math.min(MAX_BACKOFF_MS, backoffMs * 2);
      reconnectTimer = window.setTimeout(() => {
        reconnectTimer = null;
        connect();
      }, delay);
    };
  }

  // Preserve the selected range on touch and keyboard activation.
  const cite=document.createElement('button');
  cite.type='button';cite.className='thread-selection-action';cite.hidden=true;
  cite.textContent='❝  '+quoteLabel;
  document.body.append(cite);
  let picked,timer;
  const dismiss=()=>{clearTimeout(timer);cite.hidden=true;picked=null};
  document.addEventListener('selectionchange',()=>{
    if(document.activeElement===cite)return;
    dismiss();
    timer=setTimeout(()=>{
      const selection=getSelection();
      if(!selection?.rangeCount||selection.isCollapsed)return;
      const range=selection.getRangeAt(0);
      const start=range.startContainer;
      const body=(start.nodeType===1?start:start.parentElement)?.closest('[data-message-body]');
      const item=body?.closest('[data-message-id]');
      if(!item||!section.contains(item)||!body.contains(range.endContainer))return;
      const text=getSelectedTextInside(body);
      if(!text)return;
      picked={item,text};
      const rect=range.getBoundingClientRect();
      cite.hidden=false;
      cite.style.left=Math.max(8,Math.min(innerWidth-cite.offsetWidth-8,rect.left))+'px';
      cite.style.top=(rect.top>60?rect.top-cite.offsetHeight-7:rect.bottom+7)+'px';
    },165);
  });
  cite.onmousedown=e=>e.preventDefault();
  cite.onclick=()=>{
    if(picked?.item.isConnected){
      const {item,text}=picked;
      setAttachedQuote(item.dataset.messageId,item.dataset.messageAuthor,text);
    }
    dismiss()
  };
  document.addEventListener('keydown',e=>{
    if(e.key==='Escape')dismiss();
    if(e.altKey&&e.key==='F10'&&!cite.hidden){e.preventDefault();cite.focus()}
  });
  window.addEventListener('scroll',dismiss,true);
  window.addEventListener('resize',dismiss);

  // Delegated handlers for quoting & jumping to quoted messages
  section?.addEventListener('click', (event) => {
    const quoteBtn = event.target.closest?.('[data-quote-btn]');
    if (quoteBtn) {
      const li = quoteBtn.closest('li[data-message-id]');
      if (!li) return;
      const msgId = li.dataset.messageId || '';
      const author = li.dataset.messageAuthor || '';
      const bodyEl = li.querySelector('[data-message-body]');
      const selected = picked?.item===li?picked.text:bodyEl ? getSelectedTextInside(bodyEl) : '';
      const excerpt = selected || bodyEl?.textContent || '';
      setAttachedQuote(msgId, author, excerpt);
      return;
    }

    const jumpLink = event.target.closest?.('[data-jump-message]');
    if (jumpLink) {
      const targetId = jumpLink.dataset.jumpMessage || '';
      if (targetId && document.getElementById(`msg-${targetId}`)) {
        event.preventDefault();
        jumpToMessage(targetId);
      }
      return;
    }

    const tplBtn = event.target.closest?.('[data-quick-template-slot]');
    if (tplBtn) {
      const resolved = tplBtn.dataset.templateResolved || resolvePlaceholders(tplBtn.dataset.templateRaw || '');
      insertIntoTextarea(resolved, false);
      return;
    }

    const copilotBtn = event.target.closest?.('[data-copilot-draft]');
    if (copilotBtn && form?.dataset.assistUrl) {
      const mode = copilotBtn.dataset.copilotDraft;
      runSellerCopilot(mode);
      return;
    }

    const docsInsertBtn = event.target.closest?.('[data-docs-search-insert]');
    if (docsInsertBtn) {
      const title = docsInsertBtn.dataset.docsSearchInsert || 'Документация';
      const url = docsInsertBtn.dataset.docsUrl || '';
      const snippet = url ? `${title}: ${url}` : title;
      insertIntoTextarea(snippet, false);
    }
  });

  quoteClearBtn?.addEventListener('click', () => {
    clearAttachedQuote();
    if(textarea?.miro) textarea.miro.focus(); else textarea?.focus();
  });

  async function runSellerCopilot(operation) {
    if (!form?.dataset.assistUrl || !textarea) return;
    copilotAbort?.abort();
    const controller = new AbortController();
    copilotAbort = controller;

    if (copilotStatus) {
      copilotStatus.textContent = operation === 'draft_sales'
        ? 'Подбираем факты модуля и готовим продающий черновик…'
        : 'Ищем подходящие разделы документации и готовим черновик ответа…';
      copilotStatus.hidden = false;
    }
    if (copilotSources) {
      copilotSources.replaceChildren();
      copilotSources.hidden = true;
    }

    try {
      const response = await fetch(form.dataset.assistUrl, {
        method: 'POST',
        signal: controller.signal,
        cache: 'no-store',
        headers: { 'Content-Type': 'application/json', Accept: 'application/json' },
        body: JSON.stringify({
          operation,
          text: textarea.value,
          quote: quoteExcerptInput?.value || '',
        }),
      });
      if (!response.ok) throw new Error('Draft request failed');
      const data = await response.json();
      if (controller.signal.aborted) return;

      if (typeof data.text === 'string' && data.text.trim()) {
        insertIntoTextarea(data.text.trim(), true);
      }

      if (copilotStatus) {
        const modeText = operation === 'draft_sales' ? 'Продающий черновик готов' : 'Черновик поддержки готов';
        const engineText = data.engine === 'docs_template'
          ? ' (сформирован по фактам и документации модуля)'
          : ' (подготовлен с учётом диалога и документации)';
        copilotStatus.textContent = `${modeText}${engineText}. Проверьте и отправьте клиенту.`;
        copilotStatus.hidden = false;
      }

      if (copilotSources && Array.isArray(data.sources) && data.sources.length) {
        const label = document.createElement('span');
        label.className = 'font-medium text-slate-600';
        label.textContent = 'Источники из docs:';
        copilotSources.append(label);

        for (const src of data.sources) {
          if (!src || typeof src.url !== 'string' || typeof src.title !== 'string') continue;
          let parsed;
          try { parsed = new URL(src.url, window.location.origin); } catch { continue; }
          if (parsed.protocol !== 'https:' && parsed.protocol !== 'http:') continue;
          const a = document.createElement('a');
          a.href = parsed.toString();
          a.target = '_blank';
          a.rel = 'noopener noreferrer';
          a.className = 'underline hover:text-blue-900';
          a.textContent = src.title;
          copilotSources.append(a);
        }
        copilotSources.hidden = false;
      }
    } catch {
      if (!controller.signal.aborted && copilotStatus) {
        copilotStatus.textContent = 'Не удалось подготовить черновик. Воспользуйтесь быстрым шаблоном ниже или напишите вручную.';
        copilotStatus.hidden = false;
      }
    } finally {
      if (copilotAbort === controller) copilotAbort = null;
    }
  }

  // Seller 3 quick templates dialog
  section?.querySelector('[data-edit-templates-open]')?.addEventListener('click', () => {
    if (!templatesDialog) return;
    if (templatesSaveStatus) templatesSaveStatus.textContent = '';
    templatesDialog.showModal();
  });

  for (const closeBtn of section?.querySelectorAll('[data-edit-templates-close]') || []) {
    closeBtn.addEventListener('click', () => templatesDialog?.close());
  }

  templatesDialog?.querySelector('[data-save-templates]')?.addEventListener('click', async () => {
    const items = [];
    for (const slot of [1, 2, 3]) {
      const labelEl = templatesDialog.querySelector(`[data-template-input-label="${slot}"]`);
      const bodyEl = templatesDialog.querySelector(`[data-template-input-body="${slot}"]`);
      if (!labelEl || !bodyEl) continue;
      const label = labelEl.value.trim();
      const body = bodyEl.value.trim();
      if (label.length < 2 || label.length > 48 || body.length < 5 || body.length > 1500) {
        if (templatesSaveStatus) {
          templatesSaveStatus.textContent = `Проверьте кнопку ${slot}: название 2–48 символов, текст 5–1500 символов.`;
        }
        return;
      }
      items.push({ slot, label, body });
    }

    if (templatesSaveStatus) templatesSaveStatus.textContent = 'Сохраняем шаблоны…';
    try {
      const resp = await fetch('/seller/messages/templates', {
        method: 'POST',
        cache: 'no-store',
        headers: { 'Content-Type': 'application/json', Accept: 'application/json' },
        body: JSON.stringify({ templates: items }),
      });
      if (!resp.ok) throw new Error('Save failed');
      for (const item of items) {
        const btn = section?.querySelector(`[data-quick-template-slot="${item.slot}"]`);
        if (!btn) continue;
        btn.textContent = item.label;
        btn.dataset.templateLabel = item.label;
        btn.dataset.templateRaw = item.body;
        btn.dataset.templateResolved = resolvePlaceholders(item.body);
      }
      if (templatesSaveStatus) templatesSaveStatus.textContent = 'Шаблоны сохранены.';
      window.setTimeout(() => templatesDialog.close(), 350);
    } catch {
      if (templatesSaveStatus) {
        templatesSaveStatus.textContent = 'Не удалось сохранить шаблоны. Попробуйте ещё раз.';
      }
    }
  });

  if (textarea) {
    textarea.addEventListener('input', () => {
      if (!ws || ws.readyState !== WebSocket.OPEN) return;
      const now = Date.now();
      if (now - lastTypingEmit < 2200) return;
      lastTypingEmit = now;
      try { ws.send(JSON.stringify({ type: 'typing' })); } catch {}
    });
  }

  document.addEventListener('htmx:after:request', (event) => {
    const { ctx } = event.detail;
    const activeForm = event.target.closest?.('[data-thread-compose]');
    if (!activeForm || !ctx?.response?.raw.ok) return;
    activeForm.reset();
    clearAttachedQuote();
    if (copilotStatus) copilotStatus.hidden = true;
    if (copilotSources) copilotSources.hidden = true;
    document.querySelector('#thread-feedback')?.replaceChildren();
    window.requestAnimationFrame(() => connect());
  });

  document.addEventListener('visibilitychange', () => {
    if (document.hidden) {
      closeSocket();
    } else {
      connect();
    }
  });
  window.addEventListener('online', () => {
    if (!document.hidden) connect();
  });
  window.addEventListener('pagehide', closeSocket);

  connect();
})();

document.addEventListener('DOMContentLoaded',()=>{
 const shell=document.querySelector('[data-dm]');
 if(!shell||!window.miroCards)return;
 const {tr,el,load,cover,cost}=window.miroCards;
 const $=s=>shell.querySelector(s), form=$('form[data-thread-compose]'),head=$('.dm-head'),person=$('.dm-person strong');
 const list=$('.dm-list'),tools=$('.dm-tools'),role=shell.dataset.dm,product=shell.dataset.product;
 const active=()=>$('#thread-messages')?.dataset.threadId;
 const search=(key)=>{
   const i=el('input');i.type='search';i.placeholder=tr(key);i.setAttribute('aria-label',i.placeholder);return i
 };
 function button(text,label,run){
   const b=el('button','',text);b.type='button';b.title=tr(label);b.setAttribute('aria-label',b.title);b.onclick=run;return b
 }
 function avatar(n,name,photo){
   n.textContent=(name.trim()[0]||'?').toUpperCase();
   if(photo){const img=el('img');img.src='/photos/'+encodeURIComponent(photo)+'?w=64';img.alt='';img.loading='lazy';img.onerror=()=>img.remove();n.append(img)}
 }
 const back=$('.dm-back');
 back.onclick=()=>back.setAttribute('aria-expanded',String(shell.classList.toggle('dm-open')));
 const q=search('Поиск диалогов'),tabs=el('div','dm-tabs'),unread=button('●','Непрочитанные',()=>{only=!only;render()});
 let rows=[],filter='',only=false;
 const top=el('div','dm-top');top.append(q,unread);
 tools.append(top,tabs);
 function render(){
   const term=q.value.trim().toLocaleLowerCase();
   list.replaceChildren();tabs.replaceChildren();
   unread.setAttribute('aria-pressed',String(only));
   for(const [key,name] of [['','Все'],['seller','Продавцы'],['buyer','Покупатели'],['support','Техподдержка']]){
     if(key&&role==='staff')continue;
     const b=button(tr(name),name,()=>{filter=key;render();[...tabs.children].find(i=>i.textContent===b.textContent)?.focus()});
     b.setAttribute('aria-pressed',String(key===filter));tabs.append(b)
   }
   for(const row of rows){
     if(only&&!row.unread||filter&&!(filter==='support'?row.support:row.role===filter)||![row.name,row.title,row.excerpt].join(' ').toLocaleLowerCase().includes(term))continue;
     const link=el('a'),copy=el('span'),icon=el('span','dm-avatar'),meta=el('span','dm-time',row.time);
     link.href=({seller:'/messages/module/'+row.module,buyer:'/seller/messages/'+row.id,staff:'/admin/messages/'+row.id})[row.role];
     if(row.id===active()||!active()&&row.module===product)link.setAttribute('aria-current','page');
     avatar(icon,row.name,row.photo);
     const name=el('strong','',row.name);
     if(row.verified){const check=el('b','mc-check',' ✓');check.title=tr('Проверенный продавец');name.append(check)}
     copy.append(name,el('small','',row.title),el('small','',row.excerpt.replace(/\[▣\]\([^)]+\)/g,'▣ '+tr('Модуль'))));
     if(row.unread)meta.append(el('b','',row.unread));
     link.append(icon,copy,meta);list.append(link)
   }
   if(!list.children.length)list.append(el('small','dm-empty',tr('Ничего не найдено')))
 }
 q.oninput=render;
 const mute=button('','Отключить уведомления о диалоге',async()=>{
   if(!active()||mute.disabled)return;
   mute.disabled=true;
   const muted=mute.getAttribute('aria-pressed')!=='true';
   try{
     const res=await fetch('/api/v1/messages/'+active()+'/mute',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({muted,seller:role==='seller'})});
     if(!res.ok)throw Error();
     renderMute(muted)
   }catch{$('#thread-feedback').textContent=tr('Не удалось сохранить настройку')}
   finally{mute.disabled=false}
 });
 mute.hidden=true;mute.className='dm-mute';head.append(mute);
 function renderMute(muted){
   mute.hidden=false;mute.title=tr(muted?'Включить уведомления о диалоге':'Отключить уведомления о диалоге');
   mute.setAttribute('aria-label',mute.title);mute.setAttribute('aria-pressed',String(muted));
   const svg=document.createElementNS('http://www.w3.org/2000/svg','svg'),p=document.createElementNS(svg.namespaceURI,'path');
   svg.setAttribute('viewBox','0 0 24 24');svg.setAttribute('width',19);p.setAttribute('stroke','currentColor');p.setAttribute('fill','none');p.setAttribute('stroke-width',1.7);
   p.setAttribute('d','M6 9a6 6 0 0 1 12 0c0 5 2 6 2 8H4c0-2 2-3 2-8M10 20q2 3 4 0'+(muted?'M2 2L22 22':''));
   svg.append(p);mute.replaceChildren(svg)
 }
 let seq=0;
 async function refresh(){
   const ticket=++seq;
   try{
     const res=await fetch('/api/v1/messages/panel?'+new URLSearchParams({staff:role==='staff',seller:role==='seller'}),{cache:'no-store'});
     if(!res.ok)return;
     const data=await res.json();if(ticket!==seq)return;
     rows=data;
     const current=rows.find(r=>r.id===active());
     if(current&&role!=='staff')renderMute(current.muted);
     if(current)avatar($('.dm-head .dm-avatar'),person.textContent,current.photo);
     else rows.unshift({id:'',role:'seller',name:person.textContent,title:$('#messages').dataset.moduleTitle,module:product,time:'',excerpt:''});
     tools.hidden=rows.length<2;
     render()
   }catch{/* The current conversation stays usable offline. */}
 }
 for(const icon of shell.querySelectorAll('.dm-avatar'))avatar(icon,person.textContent);
 refresh();
 load(product,r=>{
   const banner=$('.dm-product');
   banner.prepend(cover(r));banner.append(cost(r));
   if(role!=='seller'&&r.authorSlug){
     const a=el('a','',tr('Профиль автора')+' ↗');a.href='/authors/'+encodeURIComponent(r.authorSlug);$('.dm-sub').append(' · ',a)
   }
   if(role==='buyer'&&r.minutes)$('.dm-sub').append(' · '+tr('Обычно отвечает за')+' '+r.minutes+' '+tr('мин'));
 });
 const find=search('Поиск в переписке');find.hidden=true;
 const toggle=button('','Поиск в переписке',()=>{find.hidden=!find.hidden;find.value='';find.oninput();if(!find.hidden)find.focus()});
 toggle.className='dm-find';head.append(toggle);head.after(find);
 find.oninput=()=>{for(const li of shell.querySelectorAll('.thread-msg'))li.hidden=!li.textContent.toLowerCase().includes(find.value.toLowerCase().trim())};
 find.onkeydown=e=>{if(e.key==='Escape'){toggle.click();toggle.focus()}};
 let pending;
 document.addEventListener('miro:inbox',()=>{clearTimeout(pending);pending=setTimeout(refresh,400)});
 function screenshots(root){
   for(const a of root.querySelectorAll('[data-message-body] a[href*="/messages/file/"]:not(.dm-screen)')){
     const url=new URL(a.href);
     if(url.origin!==location.origin||!/^\/messages\/file\/[a-f0-9-]{36}$/.test(url.pathname)||!a.textContent.endsWith('Screenshot.avif'))continue;
     const img=el('img');img.alt=tr('Скриншот');img.loading=a.closest('li')?.nextElementSibling?'lazy':'eager';img.decoding='async';img.src=url.pathname;
     a.className='dm-screen';a.target='_blank';a.rel='noopener noreferrer';a.replaceChildren(img)
   }
 }
 function decorate(){
   const stream=$('#thread-messages');if(!stream)return;
   screenshots(stream);
   for(const li of stream.querySelectorAll('.thread-msg:not([data-ready])')){
     li.dataset.ready='1';
     if(!li.classList.contains('ml-auto')){const a=el('span','dm-avatar');avatar(a,li.dataset.messageAuthor||'?');li.prepend(a)}
     const time=li.querySelector(':scope > div:first-of-type > div:last-child > span');
     const match=time?.textContent.match(/^(\d+\.\d+(?:\.\d+)?)\D+(\d+:\d+)/);
     if(match){
       time.title=time.textContent;time.textContent=match[2];li.dataset.day=match[1];
       if(li.previousElementSibling?.dataset.day!==match[1])li.before(el('li','dm-day',match[1]))
     }
   }
   if(find.value)find.oninput()
 }
 decorate();const scroll=()=>{const s=$('#thread-messages');if(s)s.scrollTop=s.scrollHeight};scroll();
 let pinned=true;
 shell.addEventListener('scroll',e=>{const s=e.target;if(s.id==='thread-messages')pinned=s.scrollHeight-s.clientHeight-s.scrollTop<65},true);
 const follow=new ResizeObserver(()=>{if(pinned&&!find.value)scroll()});
 follow.observe($('[data-thread-list]'));
 document.addEventListener('htmx:after:settle',()=>{screenshots($('#messages'))});
 new MutationObserver(changes=>{
   if(changes.some(c=>c.target.closest?.('[data-message-body]')&&
     [...c.addedNodes].some(n=>n.nodeName!=='IMG')))screenshots($('#messages'));
   if(!changes.some(c=>[...c.addedNodes].some(n=>n.matches?.('#thread-messages,.thread-msg,[data-thread-list]'))))return;
   decorate();follow.disconnect();follow.observe($('[data-thread-list]'));if(pinned)scroll();clearTimeout(pending);pending=setTimeout(refresh,400)
 }).observe($('#messages'),{childList:true,subtree:true});
 const send=$('.dm-send'),file=el('input'),payload=el('input'),hint=el('small'),remove=button('×','Удалить вложение',reset);
 file.type='file';file.accept='image/png,image/jpeg,image/webp,.log,.txt';file.hidden=true;
 payload.type='hidden';payload.name='attachment';remove.hidden=true;
 const clip=button('','Прикрепить скриншот или лог',()=>file.click());clip.className='dm-clip';
 const svg=document.createElementNS('http://www.w3.org/2000/svg','svg'),p=document.createElementNS(svg.namespaceURI,'path');
 svg.setAttribute('viewBox','0 0 24 24');svg.setAttribute('width','21');p.setAttribute('d','M19 11 10 20a5 5 0 0 1-7-7L14 2a4 4 0 0 1 6 6L9 19a2 2 0 0 1-3-3L16 6');p.setAttribute('stroke','currentColor');p.setAttribute('stroke-width','1.6');p.setAttribute('fill','none');svg.append(p);clip.append(svg);
 const body=$('#message-body'),screenId=el('input'),context=el('a','dm-context',tr('Помощник учитывает переписку за 30 дней'));
 screenId.type='hidden';screenId.name='screen_id';context.hidden=!form.dataset.assistant;context.href='/legal/privacy';context.target='_blank';context.rel='noopener';
 clip.append(el('span','',tr('Прикрепить')));
 const policy=tr('Изображение до 12 МБ или лог до 128 КБ');
 clip.title+=' · '+policy;
 file.accept='image/png,image/jpeg,image/webp,image/avif,.log,.txt';
 send.prepend(file,payload,screenId,hint,remove,context,el('kbd','','Ctrl + Enter'));
 const move=()=>{const dest=form.querySelector('.mw-bar .mw-actions');if(dest&&!dest.contains(clip))dest.prepend(clip)};
 move();form.addEventListener('miro:ready',move);
 const token=id=>'[[screen-'+id+']]';
 const submit=send.querySelector('button[type=submit]');
 let reader,busy=false,worker,version=0,cancel;
 function stop(){
   version++;cancel?.();reader?.abort();busy=false;
   clip.disabled=false;submit.disabled=false;file.value=''
 }
 function reset(){
   stop();
   file.value='';payload.value='';screenId.value='';hint.textContent='';remove.hidden=true;clip.disabled=false;body.required=true;
   if(body.screenDraft)URL.revokeObjectURL(body.screenDraft.url);
   delete body.screenDraft
 }
 function sync(){
   const draft=body.screenDraft;
   if(!draft)return;
   const present=body.value.includes(token(draft.id));
   if(!present&&draft.state==='pending'){
     stop();draft.state='failed';draft.events.dispatchEvent(new Event('change'))
   }
   payload.value=present?draft.payload:'';
   submit.disabled=present&&draft.state!=='ready';
   screenId.value=present?draft.id:'';
   if(!present)hint.textContent=''
 }
 body.addEventListener('input',sync);
 async function encode(image){
   const f=form.dataset, ticket=version;
   if(self.crossOriginIsolated && typeof SharedArrayBuffer==='function' && navigator.hardwareConcurrency>1 && f.avifMt){
     try{return await attempt(image,{module:f.avifMt,wasm:f.avifMtWasm,worker:f.avifThread})}
     catch(error){if(ticket!==version)throw error}
   }
   return attempt(image)
 }
 function attempt(image,parallel){
   return new Promise((resolve,reject)=>{
     worker=new Worker(form.dataset.avifWorker,{type:'module'});
     const current=worker;
     let ended=false;
     const done=value=>{if(ended)return;ended=true;cancel=null;clearTimeout(timer);current.terminate();if(value?.type==='image/avif'&&value.size&&value.size<=1048576)resolve(value);else reject(Error())};
     let timer=setTimeout(()=>done(),parallel?14000:90000);
     cancel=()=>done();
     worker.onmessage=e=>{
       if(ended)return;
       if(parallel&&e.data?.initialized){clearTimeout(timer);timer=setTimeout(()=>done(),45000);return}
       done(e.data)
     };
     worker.onerror=worker.onmessageerror=()=>done();
     worker.postMessage({file:image,parallel,wasmUrl:form.dataset.avifWasm,privateShot:true,
       quality:Number(form.dataset.avifQuality),speed:Number(form.dataset.avifSpeed),maxSide:Number(form.dataset.avifSide)})
   })
 }
 function read(file){
   return new Promise((resolve,reject)=>{
     reader=new FileReader();reader.onload=()=>resolve(reader.result.split(',')[1]);reader.onerror=reader.onabort=reject;reader.readAsDataURL(file)
   })
 }
 async function prepare(draft){
   if(body.screenDraft!==draft||!body.value.includes(token(draft.id)))return;
   const ticket=++version;
   busy=true;clip.disabled=true;submit.disabled=true;
   draft.state='pending';hint.textContent='';
   draft.events.dispatchEvent(new Event('change'));
   try{
     const avif=await encode(draft.original);
     if(ticket!==version)return;
     const data=await read(avif);
     if(ticket!==version)return;
     const old=draft.url;
     Object.assign(draft,{url:URL.createObjectURL(avif),original:null,size:avif.size,payload:'image,'+data,state:'ready'});
     URL.revokeObjectURL(old)
   }catch{
     if(ticket!==version)return;
     draft.state='failed';hint.textContent=tr('Не удалось подготовить AVIF. Попробуйте уменьшить изображение.')
   }finally{
     if(ticket===version){
       busy=false;clip.disabled=false;file.value='';
       draft.events.dispatchEvent(new Event('change'));sync()
     }
   }
 }
 async function attach(f){
   if(!f||busy)return;
   if(payload.value||screenId.value){hint.textContent=tr('Один скриншот или лог на сообщение');return}
   reset();
   const log=/\.(log|txt)$/i.test(f.name);
   if(!f.size||f.size>(log?131072:12*1024*1024)||!log&&!['image/png','image/webp','image/jpeg','image/avif'].includes(f.type)){
     hint.textContent=tr('Неподходящий файл')+' · '+policy;remove.hidden=false;return
   }
   const ticket=version;
   busy=true;clip.disabled=true;
   try{
     if(!log){
       const {editImage}=await import(form.dataset.editorModule);
       if(ticket!==version)return;
       const result=await editImage(f,false,true);
       if(!result||ticket!==version)return;
       const draft={id:crypto.randomUUID(),url:URL.createObjectURL(result.file),original:result.file,
         state:'pending',events:new EventTarget(),payload:'',retry:()=>prepare(draft)};
       if(!body.miro?.insertScreen(draft)){URL.revokeObjectURL(draft.url);delete body.screenDraft;throw Error()}
       body.miro.focus();
       return prepare(draft)
     }
     const data=await read(f);
     if(ticket!==version)return;
     body.required=false;payload.value='log,'+data;hint.textContent='📎 '+f.name+' · '+Math.ceil(f.size/1024)+' KB';remove.hidden=false
   }catch{
     if(ticket===version){hint.textContent=tr('Не удалось подготовить AVIF. Попробуйте уменьшить изображение.');remove.hidden=false}
   }finally{
     if(ticket===version){busy=false;clip.disabled=false;file.value='';body.miro?.focus()}
   }
 }
 file.onchange=()=>attach(file.files[0]);
 form.addEventListener('reset',reset);
 form.addEventListener('submit',e=>{
   sync();
   const markers=body.value.match(/\[\[screen-[a-f0-9-]{36}\]\]/g)||[];
   if(busy||markers.length&&(!payload.value||!screenId.value||markers.length!==1||markers[0]!==token(screenId.value))){
      e.preventDefault();e.stopImmediatePropagation();
      if(!busy)hint.textContent=tr('Один скриншот или лог на сообщение')
   }
 },true);
 for(const type of ['paste','drop','dragover'])form.addEventListener(type,e=>{
   const dt=e.clipboardData||e.dataTransfer;
   if(!dt?.types.includes('Files'))return;
   e.preventDefault();e.stopPropagation();if(type!=='dragover')attach(dt.files[0])
 },true);
 form.addEventListener('keydown',e=>{
   if(e.key==='Enter'&&(e.ctrlKey||e.metaKey)&&!e.repeat&&!e.isComposing&&e.target.closest('.mw-doc,#message-body')){
     e.preventDefault();e.stopPropagation();if(!form.querySelector('[type=submit]').disabled)form.requestSubmit()
   }
 },true)
});
