(() => {
  const sizeLimit = 20 * 1024 * 1024;

  function smallerAvif(file, urls) {
    if (!window.Worker || !window.OffscreenCanvas || file.type === 'image/avif') return Promise.resolve(null);
    return new Promise(resolve => {
      let worker;
      let timeout;
      function finish(result) {
        clearTimeout(timeout);
        worker?.terminate();
        resolve(result instanceof Blob && result.type === 'image/avif' ? result : null);
      }
      try {
        worker = new Worker(urls.avifWorker, { type: 'module' });
        worker.onmessage = ({ data }) => finish(data);
        worker.onerror = () => finish(null);
        timeout = setTimeout(() => finish(null), 2000);
        worker.postMessage({ file, wasmUrl: urls.avifWasm });
      } catch {
        finish(null);
      }
    });
  }

  function htmlEscape(value) {
    return value.replace(/[&"<>]/g, character => ({
      '&': '&amp;', '"': '&quot;', '<': '&lt;', '>': '&gt;',
    })[character]);
  }

  for (const panel of document.querySelectorAll('[data-media-upload]:not([data-media-ready])')) {
    panel.dataset.mediaReady = '';
    const button = panel.querySelector('[data-media-start]');
    const input = panel.querySelector('input[type=file]');
    const status = panel.querySelector('[data-media-status]');
    const url = panel.querySelector('[data-media-url]');
    const target = document.getElementById(panel.dataset.mediaTarget);
    let active = false;

    async function add(file) {
      if (active) return;
      if (!file?.size || file.size > sizeLimit) {
        status.textContent = 'Выберите изображение до 20 МиБ.';
        return;
      }
      active = true;
      button.disabled = true;
      url.hidden = true;
      const selection = target ? {
        start: target.selectionStart, end: target.selectionEnd, value: target.value,
      } : undefined;
      try {
        status.textContent = 'Открываем предпросмотр…';
        const { editImage } = await import(panel.dataset.editorModule);
        const edited = await editImage(file, !!target);
        if (!edited) {
          status.textContent = '';
          return;
        }
        status.textContent = 'Обрабатываем изображение…';
        const candidate = edited.encode ? await smallerAvif(edited.file, panel.dataset) : null;
        const photo = panel.querySelector('[data-media-photo]').checked;
        const response = await fetch(panel.dataset.mediaUpload + '?photo=' + photo, {
          method: 'POST', headers: {'Content-Type': 'application/octet-stream'}, body: candidate || edited.file,
        });
        const image = await response.json().catch(() => null);
        if (!response.ok || response.redirected || !image?.url) {
          throw new Error(image?.error || 'Файл не прошёл обработку или истёк сеанс.');
        }
        url.value = image.url;
        panel.dispatchEvent(new CustomEvent('media-uploaded', {bubbles: true, detail: image}));
        url.hidden = false;
        status.textContent = image.width + '×' + image.height + ' · ' + (image.frames > 1 ? 'кадров ' + image.frames : 'изображение готово');
        if (target) {
          const alt = edited.alt.replace(/\s+/g, ' ');
          if (target.miro?.insertImage(image.url,alt)) return;
          const markdown = alt.replace(/([\\\[\]])/g, '\\$1');
          const markup = target.dataset.editorKind === 'html'
            ? '<img src="' + htmlEscape(image.url) + '" alt="' + htmlEscape(alt) + '">'
            : '![' + markdown + '](' + image.url + ')';
          const start = target.value === selection.value ? selection.start : target.selectionStart;
          const end = target.value === selection.value ? selection.end : target.selectionEnd;
          target.setRangeText('\n' + markup + '\n', start, end, 'end');
          target.dispatchEvent(new Event('input', { bubbles: true }));
          target.focus();
        }
      } catch (error) {
        status.textContent = error.message || 'Не удалось обработать файл.';
      } finally {
        active = false;
        button.disabled = false;
      }
    }

    button.addEventListener('click', () => input.click());
    panel.addEventListener("miro-image",event=>add(event.detail));
    input.addEventListener('change', () => {
      const file = input.files[0];
      input.value = '';
      if (file) add(file);
    });
    target?.addEventListener('paste', event => {
      if (event.defaultPrevented) return;
      const clipboard = event.clipboardData;
      const image = Array.from(clipboard?.files ?? []).find(file => file.type.startsWith('image/'))
        ?? Array.from(clipboard?.items ?? [])
          .find(item => item.kind === 'file' && item.type.startsWith('image/'))?.getAsFile();
      if (!image) return;
      event.preventDefault();
      add(image);
    });
  }
})();
