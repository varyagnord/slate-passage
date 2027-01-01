'use strict';

async function writingRequest(url, value, signal) {
  const response = await fetch(url, {
    method: 'POST', signal, cache: 'no-store',
    headers: {'Content-Type': 'application/json', Accept: 'application/json'},
    body: JSON.stringify(value),
  });
  if (!response.ok) throw new Error('Editor request failed');
  return response.json();
}

for (const form of document.querySelectorAll('[data-writing-editor]')) {
  const field = form.querySelector('[data-writing-input]');
  const previewButton = form.querySelector('[data-preview-toggle]');
  if (previewButton) {
    const preview = form.querySelector('[data-writing-preview]');
    const status = preview.querySelector('[data-preview-status]');
    const content = preview.querySelector('[data-preview-content]');
    const openLabel = previewButton.textContent;
    const back = document.createElement('button');
    back.type = 'button';
    back.className = 'admin-link mt-3';
    back.textContent = 'Вернуться к тексту';
    back.addEventListener('click', () => {
      hidePreview();
      if (field.miro?.focus) field.miro.focus();
      else field.focus();
    });
    preview.append(back);
    let request;
    function hidePreview() {
      request?.abort();
      preview.hidden = true;
      previewButton.setAttribute('aria-expanded', 'false');
      previewButton.textContent = openLabel;
    }
    previewButton.hidden = false;
    field.addEventListener('input', hidePreview);
    previewButton.addEventListener('click', async () => {
      if (!preview.hidden) return hidePreview();
      const controller = new AbortController();
      request = controller;
      preview.hidden = false;
      previewButton.setAttribute('aria-expanded', 'true');
      previewButton.textContent = 'Закрыть предпросмотр';
      content.replaceChildren();
      status.textContent = 'Готовим предпросмотр…';
      try {
        const {html} = await writingRequest(form.dataset.preview, {text: field.value}, controller.signal);
        if (controller.signal.aborted) return;
        // The server renders Markdown and sanitizes the result with the same policy as publication.
        content.innerHTML = html;
        status.textContent = '';
      } catch {
        if (!controller.signal.aborted) status.textContent = 'Предпросмотр недоступен. Текст остался в редакторе.';
      }
    });
  }

  const research = form.querySelector('[data-research]');
  const notes = form.querySelector('[data-research-notes]');
  function updateNotes() {
    if (!notes) return;
    const entries = notes.querySelectorAll('[data-proof]');
    notes.querySelector('[data-proof-count]').textContent = entries.length;
    for (const entry of entries) {
      const excerpt = entry.querySelector('[data-proof-passage]').textContent;
      const jump = entry.querySelector('[data-proof-jump]');
      jump.disabled = !field.value.includes(excerpt);
      jump.textContent = jump.disabled ? 'Текст изменён · нужна сверка' : 'Показать в статье';
    }
  }
  if (notes) {
    updateNotes();
    field.addEventListener('input', updateNotes);
    notes.addEventListener('click', event => {
      const entry = event.target.closest('[data-proof-jump]')?.closest('[data-proof]');
      if (!entry) return;
      const text = entry.querySelector('[data-proof-passage]').textContent;
      const start = field.value.indexOf(text);
      if (start < 0) return;
      if(field.miro) field.miro.focus(); else field.focus();
      field.setSelectionRange(start, start + text.length);
      field.scrollIntoView({block: 'center'});
    });
  }
  function showProofs(container, proofs, active) {
    for (const proof of proofs) {
      const row = document.createElement('article');
      row.className = 'border-t py-3 space-y-2';
      if (active) {
        row.dataset.proof = '';
        const jump = document.createElement('button');
        jump.type = 'button';
        jump.className = 'admin-link';
        jump.dataset.proofJump = '';
        row.append(jump);
      }
      const passage = document.createElement('p');
      passage.dataset.proofPassage = '';
      passage.textContent = proof.passage;
      const quote = document.createElement('blockquote');
      quote.className = 'border-l pl-3 text-sm wrap-anywhere';
      quote.textContent = proof.quote;
      const link = document.createElement('a');
      link.className = 'admin-link wrap-anywhere';
      link.rel = 'noopener noreferrer';
      link.target = '_blank';
      link.href = proof.url;
      link.textContent = proof.title + ' · ' + proof.date + ' ↗';
      row.append(passage, quote, link);
      container.prepend(row);
    }
  }
  const controls = form.querySelector('[data-writing-controls]');
  if (!controls || !form.dataset.assistant) continue;
  const dm=form.hasAttribute('data-thread-compose');
  const tr=k=>window.miroCards?.tr(k)||k;
  controls.hidden = false;
  if(dm){
    const details=controls.querySelector('details');
    const tones=details.querySelector('div');
    tones.className='dm-tones';
    const action=document.createElement('button');action.type='button';action.textContent='✧ '+tr('Переформулировать');action.className='dm-rephrase';
    const group=Array.from(tones.querySelectorAll('button'));
    let tone=group[0];action.dataset.edit=tone.dataset.edit;
    for(const b of group){
      b.dataset.tone=b.dataset.edit;delete b.dataset.edit;
      b.textContent=tr(b.textContent);b.setAttribute('aria-pressed',String(tone===b));
      b.addEventListener('click',e=>{
       tone=b;action.dataset.edit=b.dataset.tone;for(const choice of group)choice.setAttribute('aria-pressed',String(choice===tone))
      })
    }

    details.replaceWith(action,tones);
    const proof=controls.querySelector('[data-edit=proofread]');proof.textContent=tr(proof.textContent);
    controls.querySelector('label').lastChild.textContent=' '+tr('Подсказки при наборе');
    controls.querySelector(':scope > p').hidden=true
  }
  const toggle = controls.querySelector('[data-writing-complete]');
  const status = controls.querySelector('[data-writing-status]');
  const hint = controls.querySelector('[data-writing-suggestion]');
  const dialog = controls.querySelector('[data-writing-dialog]');
  let timer, pending, suggestion, edit, completionRequest;
  const seller = dm && form.hasAttribute('data-seller-assist');
  const stream = seller && document.getElementById('thread-messages');
  const quote = () => seller ? form.querySelector('[data-quote-excerpt-input]')?.value || '' : '';
  const revision = () => seller ? JSON.stringify([
    stream?.querySelector('li[data-message-id]:last-of-type')?.dataset.messageId,
    form.querySelector('[data-quote-id-input]')?.value, quote()
  ]) : '';
  if (stream) {
    const observer = new MutationObserver(() => {
      if (suggestion || completionRequest) clearSuggestion();
    });
    observer.observe(stream, {childList:true});
    const bar = form.querySelector('[data-quote-bar]');
    if (bar) observer.observe(bar, {attributes:true, attributeFilter:['hidden'], childList:true, subtree:true});
  }

  function clearSuggestion() {
    clearTimeout(timer);
    pending?.abort();
    if (research) research.querySelector('[data-edit-stop]').hidden = true;
    pending = completionRequest = undefined;
    if(dm&&suggestion)field.miro?.ghost('');
    suggestion = undefined;
    hint.hidden = true;
  }

  if (research) {
    research.hidden = false;
    const range = research.querySelector('[data-edit-range]');
    const refresh = () => {
      const size = field.selectionEnd - field.selectionStart;
      range.textContent = size ? 'Выделено символов · ' + size : 'Весь текст';
    };
    for (const event of ['select','input','keyup','pointerup','selectionchange']) field.addEventListener(event, refresh);
    research.querySelector('[data-edit-stop]').onclick = () => {
      clearSuggestion();
      research.querySelector('[data-edit-stop]').hidden = true;
      status.textContent = 'Запрос остановлен в редакторе.';
    };
  }
  function replace(result) {
    if (!result || field.value !== result.value) return;
    if (result === suggestion && result.revision !== revision()) return clearSuggestion();
    if(result.range){
      clearSuggestion();
      status.textContent=result.range.apply(result.parts)?'':'Правка не применена. Проверьте длину и текущее содержимое сообщения.';
      return
    }
    if (result.value.length - (result.end - result.start) + result.text.length > field.maxLength) {
      status.textContent = 'С этим изменением текст превысит допустимую длину.';
      return;
    }
    if(dm&&result.inline){
      if(result.inline&&!field.miro?.atEnd())return clearSuggestion();
      clearSuggestion();
      field.miro.insertText(result.text);
      status.textContent='';return
    }
    field.setRangeText(result.text, result.start, result.end, 'end');
    if(field.miro) field.miro.focus(); else field.focus();
    field.dispatchEvent(new Event('input', {bubbles: true}));
    clearSuggestion();
    if (notes && result.proofs?.length) {
      const ids = form.querySelector('[data-proof-ids]');
      ids.value = [ids.value, ...result.proofs.map(item => item.id)].filter(Boolean).join(',');
      showProofs(notes.querySelector('[data-proof-list]'), result.proofs, true);
      updateNotes();
      notes.open = true;
    }
    status.textContent = 'Текст обновлён. Сохраните изменения.';
  }

  function completionOffset() { return dm&&field.miro?.atEnd()?field.value.length:field.selectionStart; }

  async function complete() {
    const value = field.value;
    const start = completionOffset();
    if(dm&&field.hidden&&!field.miro?.atEnd())return;
    if ((field !== document.activeElement && !field.miro?.atEnd()) || field.selectionEnd !== start || start !== value.length ||
        start < 12 || !toggle.checked) return;
    const clean=dm?value.replace(/\[\[screen-[a-f0-9-]+\]\]/g,'').trimStart():value;
    if(clean.length<12)return;
    const request = new AbortController();
    const context = revision();
    pending = completionRequest = request;
    try {
      const {text} = await writingRequest(form.dataset.assistant,
        {operation: 'complete', text: clean.slice(-1200), before: clean.slice(-3500, -1200), ...(seller ? {quote:quote()} : {})}, request.signal);
      if (request.signal.aborted || pending !== request || field.value !== value ||
          completionOffset() !== start || (document.activeElement !== field && !field.miro?.atEnd())) return;
      if (context !== revision() || !text?.trim()) return;
      const suffix=dm&&/\s$/.test(value)?text.trimStart():text;
      if (field.maxLength > 0 && value.length + suffix.length > field.maxLength) return;
      suggestion = {value, start, end: start, text:suffix, revision:context};
      if(dm&&field.miro?.ghost(suffix)){
        suggestion.inline=true;
        status.textContent='';
        return
      }
      hint.querySelector('[data-suggestion-text]').textContent = text;
      hint.hidden = false;
      status.textContent = 'Подсказка готова. Нажмите Tab, чтобы вставить.';
    } catch (error) {
      if (!request.signal.aborted) status.textContent = 'Подсказки временно недоступны.';
    } finally {
      if (completionRequest === request) completionRequest = undefined;
      if (pending === request) pending = undefined;
    }
  }

  let composing=false;
  function schedule() {
    clearSuggestion();
    status.textContent = '';
    if (!composing && toggle.checked && !dialog.open) timer = setTimeout(complete, 850);
  }
  field.addEventListener('input', (event) => {
    if (!event.isComposing) schedule();
  });
  field.addEventListener('compositionstart', clearSuggestion);
  field.addEventListener('compositionend', schedule);
  field.addEventListener('keydown', (event) => {
    if (event.isComposing) return;
    if (event.key === 'Tab' && !event.shiftKey && suggestion && completionOffset() === suggestion.start) {
      event.preventDefault();
      replace(suggestion);
    } else if (event.key === 'Escape' && suggestion) {
      event.preventDefault();
      clearSuggestion();
      status.textContent = '';
    }
  });
  if(dm){
    field.addEventListener('miro:accept',()=>{if(suggestion)replace(suggestion)});
    field.addEventListener('miro:reject',clearSuggestion);
    field.addEventListener('miro:caret',()=>{if(suggestion||pending)clearSuggestion()});
    field.addEventListener('miro:blur',()=>{if(!dialog.open)clearSuggestion()});
    form.addEventListener('reset',clearSuggestion);
    form.addEventListener('compositionstart',()=>{composing=true;clearSuggestion()});
    form.addEventListener('compositionend',()=>{composing=false;schedule()})
  }
  field.addEventListener('click', clearSuggestion);
  form.addEventListener('submit', clearSuggestion);
  toggle.addEventListener('change', () => {
    if (!toggle.checked) return clearSuggestion();
    if(field.miro) field.miro.focus(); else field.focus();
    schedule();
  });
  controls.querySelector('[data-accept-suggestion]').addEventListener('click', () => replace(suggestion));
  controls.querySelector('[data-dismiss-suggestion]').addEventListener('click', () => {
    clearSuggestion();
    status.textContent = '';
    if(field.miro) field.miro.focus(); else field.focus();
  });
  controls.querySelector('[data-apply-edit]').addEventListener('click', () => {
    dialog.close();
    replace(edit);
    edit = undefined;
  });
  controls.querySelector('[data-cancel-edit]').addEventListener('click', () => dialog.close());

  function showChanges(element, text, prefix, suffix) {
    const changed = document.createElement('mark');
    changed.className = 'rounded bg-amber-100';
    changed.textContent = text.slice(prefix, text.length - suffix);
    element.replaceChildren(text.slice(0, prefix), changed, text.slice(text.length - suffix));
  }

  const review = document.createElement('div');
  dialog.querySelector('[data-apply-edit]').parentElement.before(review);
  for (const button of form.querySelectorAll('[data-edit]')) {
    button.addEventListener('click', async () => {
      clearSuggestion();
      const value = field.value;
      const range=dm?field.miro?.editableRange():null;
      if(dm&&!range){status.textContent=tr('Добавьте текст сообщения');return}
      const partial = field.selectionStart !== field.selectionEnd;
      const start = partial ? field.selectionStart : 0;
      const end = partial ? field.selectionEnd : value.length;
      const original = range?.text??value.slice(start, end);
      const custom = button.dataset.edit === 'instruct';
      const instruction = custom ? research.querySelector('#edit-instruction').value.trim() : '';
      const query = custom ? research.querySelector('#edit-search').value.trim() : '';
      if (custom && !instruction) {
        status.textContent = 'Опишите желаемую правку.';
        research.querySelector('#edit-instruction').focus();
        return;
      }
      if ((!original.trim() && !query) || Array.from(original).length > 12000) {
        status.textContent = 'Введите текст или выделите фрагмент до 12 000 символов.';
        return;
      }
      const request = new AbortController();
      pending = request;
      status.textContent = 'Готовим вариант…';
      try {
        if (custom) research.querySelector('[data-edit-stop]').hidden = false;
        const {text, proofs, parts} = custom ? await writingRequest('/admin/blog/revise', {
          instruction, query, text: original, draft: form.dataset.blogDraft || null, post: form.dataset.blogPost || null
        }, request.signal) : await writingRequest(form.dataset.assistant, {
          operation: button.dataset.edit, text: range?.parts.length>1?undefined:original, before: range?'':value.slice(Math.max(0, start - 1200), start),
          parts:range?.parts.length>1?range.parts:undefined,
        }, request.signal);
        if (request.signal.aborted || pending !== request || field.value !== value) return;
        if(range){
          if(!range.valid())return;
          const revised=range.parts.length===1?[text]:parts;
          if(!Array.isArray(revised)||revised.length!==range.parts.length||
             revised.some(t=>typeof t!=='string'||!t.trim()||/[\r\n\0]|\[\[screen-/.test(t.trim())))throw Error();
          const next=revised.map(t=>t.trim());
          if(next.every((t,i)=>t===range.parts[i])){
            status.textContent='Помощник не предложил изменений.';return
          }
          edit={value,range,parts:next};
          const left=dialog.querySelector('[data-writing-original]'),right=dialog.querySelector('[data-writing-revised]');
          left.replaceChildren();right.replaceChildren();
          let anchor=0;
          function showAnchors(index){
            while(range.anchors[anchor]?.index===index){
              const {label}=range.anchors[anchor++];
              for(const column of [left,right]){
                const caption=document.createElement('span');
                caption.className='mw-review-anchor';
                caption.textContent=label;column.append(caption)
              }
            }
          }
          for(const [i,old] of range.parts.entries()){
            showAnchors(i);
            const replacement=next[i],prefix=range.prefixes[i];
            if(range.anchors[anchor-1]?.index!==i){left.append(prefix);right.append(prefix)}
            if(old===replacement){left.append(old);right.append(old);continue}
            let a=0,b=0;
            const size=Math.min(old.length,replacement.length);
            while(a<size&&old[a]===replacement[a])a++;
            while(b<size-a&&old.at(-1-b)===replacement.at(-1-b))b++;
            for(const [column,content] of [[left,old],[right,replacement]]){
              const span=document.createElement('span');
              showChanges(span,content,a,b);column.append(span)
            }
          }
          showAnchors(next.length);
          status.textContent='';dialog.showModal();return
        }
        if (text.trim() === original.trim()) {
          status.textContent = 'Помощник не предложил изменений.';
          return;
        }
        review.replaceChildren();
        if (proofs?.length) showProofs(review, proofs, false);
        edit = {value, start, end, text, proofs};
        let prefix = 0, suffix = 0;
        const max = Math.min(original.length, text.length);
        while (prefix < max && original[prefix] === text[prefix]) prefix++;
        while (suffix < max - prefix && original.at(-1 - suffix) === text.at(-1 - suffix)) suffix++;
        showChanges(dialog.querySelector('[data-writing-original]'), original, prefix, suffix);
        showChanges(dialog.querySelector('[data-writing-revised]'), text, prefix, suffix);
        status.textContent = '';
        dialog.showModal();
      } catch {
        if (!request.signal.aborted) status.textContent = custom ? 'Правка не получена. Проверьте задание, источник и доступность модели. Исходный текст сохранён.' : 'Помощник недоступен. Текст остался в редакторе.';
      } finally {
        if (custom && (!pending || pending === request)) research.querySelector('[data-edit-stop]').hidden = true;
        if (pending === request) pending = undefined;
      }
    });
  }
}
