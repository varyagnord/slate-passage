for (const form of document.querySelectorAll('[data-doc-editor]')) {
  const format = form.elements.format;
  const source = form.elements.content_html;
  const button = form.querySelector('[data-doc-preview]');
  const preview = form.querySelector('[data-doc-rendered]');
  format.addEventListener('change', () => { if(source.miro) source.miro.format(format.value); else source.dataset.editorKind = format.value; });
  button.addEventListener('click', async () => {
    button.disabled = true;
    try {
      const body = new URLSearchParams({format: format.value, content_html: source.value});
      const response = await fetch(form.action + '/preview', {method: 'POST', body});
      if (!response.ok || response.redirected) throw new Error();
      preview.innerHTML = await response.text();
    } catch {
      preview.textContent = 'Предпросмотр недоступен. Проверьте текст или обновите страницу.';
    } finally {
      preview.hidden = false;
      button.disabled = false;
    }
  });
}
