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
    let request;
    function hidePreview() {
      request?.abort();
      preview.hidden = true;
      previewButton.setAttribute('aria-expanded', 'false');
    }
    previewButton.hidden = false;
    field.addEventListener('input', hidePreview);
    previewButton.addEventListener('click', async () => {
      if (!preview.hidden) return hidePreview();
      const controller = new AbortController();
      request = controller;
      preview.hidden = false;
      previewButton.setAttribute('aria-expanded', 'true');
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

  const controls = form.querySelector('[data-writing-controls]');
  if (!controls || !form.dataset.assistant) continue;
  controls.hidden = false;
  const toggle = controls.querySelector('[data-writing-complete]');
  const status = controls.querySelector('[data-writing-status]');
  const hint = controls.querySelector('[data-writing-suggestion]');
  const dialog = controls.querySelector('[data-writing-dialog]');
  let timer, pending, suggestion, edit;

  function clearSuggestion() {
    clearTimeout(timer);
    pending?.abort();
    pending = undefined;
    suggestion = undefined;
    hint.hidden = true;
  }

  function replace(result) {
    if (!result || field.value !== result.value) return;
    if (result.value.length - (result.end - result.start) + result.text.length > field.maxLength) {
      status.textContent = 'С этим изменением текст превысит допустимую длину.';
      return;
    }
    field.setRangeText(result.text, result.start, result.end, 'end');
    field.focus();
    field.dispatchEvent(new Event('input', {bubbles: true}));
    clearSuggestion();
    status.textContent = 'Текст обновлён.';
  }

  function completionOffset() { return field.selectionStart; }

  async function complete() {
    const value = field.value;
    const start = completionOffset();
    if (field !== document.activeElement || field.selectionEnd !== start || start !== value.length ||
        start < 12 || !toggle.checked) return;
    const request = new AbortController();
    pending = request;
    try {
      const {text} = await writingRequest(form.dataset.assistant,
        {operation: 'complete', text: value.slice(-1200), before: value.slice(-3500, -1200)}, request.signal);
      if (request.signal.aborted || pending !== request || field.value !== value ||
          completionOffset() !== start || document.activeElement !== field) return;
      suggestion = {value, start, end: start, text};
      hint.querySelector('[data-suggestion-text]').textContent = text;
      hint.hidden = false;
      status.textContent = 'Подсказка готова. Нажмите Tab, чтобы вставить.';
    } catch (error) {
      if (!request.signal.aborted) status.textContent = 'Подсказки временно недоступны.';
    } finally {
      if (pending === request) pending = undefined;
    }
  }

  function schedule() {
    clearSuggestion();
    status.textContent = '';
    if (toggle.checked && !dialog.open) timer = setTimeout(complete, 850);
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
  field.addEventListener('click', clearSuggestion);
  form.addEventListener('submit', clearSuggestion);
  toggle.addEventListener('change', () => {
    if (!toggle.checked) return clearSuggestion();
    field.focus();
    schedule();
  });
  controls.querySelector('[data-accept-suggestion]').addEventListener('click', () => replace(suggestion));
  controls.querySelector('[data-dismiss-suggestion]').addEventListener('click', () => {
    clearSuggestion();
    status.textContent = '';
    field.focus();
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

  for (const button of controls.querySelectorAll('[data-edit]')) {
    button.addEventListener('click', async () => {
      clearSuggestion();
      const value = field.value;
      const partial = field.selectionStart !== field.selectionEnd;
      const start = partial ? field.selectionStart : 0;
      const end = partial ? field.selectionEnd : value.length;
      const original = value.slice(start, end);
      if (!original.trim() || Array.from(original).length > 12000) {
        status.textContent = 'Введите текст или выделите фрагмент до 12 000 символов.';
        return;
      }
      const request = new AbortController();
      pending = request;
      status.textContent = 'Готовим вариант…';
      try {
        const {text} = await writingRequest(form.dataset.assistant, {
          operation: button.dataset.edit, text: original, before: value.slice(Math.max(0, start - 1200), start),
        }, request.signal);
        if (request.signal.aborted || pending !== request || field.value !== value) return;
        if (text.trim() === original.trim()) {
          status.textContent = 'Помощник не предложил изменений.';
          return;
        }
        edit = {value, start, end, text};
        let prefix = 0, suffix = 0;
        const max = Math.min(original.length, text.length);
        while (prefix < max && original[prefix] === text[prefix]) prefix++;
        while (suffix < max - prefix && original.at(-1 - suffix) === text.at(-1 - suffix)) suffix++;
        showChanges(dialog.querySelector('[data-writing-original]'), original, prefix, suffix);
        showChanges(dialog.querySelector('[data-writing-revised]'), text, prefix, suffix);
        status.textContent = '';
        dialog.showModal();
      } catch {
        if (!request.signal.aborted) status.textContent = 'Помощник недоступен. Текст остался в редакторе.';
      } finally {
        if (pending === request) pending = undefined;
      }
    });
  }
}
