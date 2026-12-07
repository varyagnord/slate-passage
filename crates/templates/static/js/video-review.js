for (const review of document.querySelectorAll('[data-video-review]')) {
  const stage = review.querySelector('[data-video-stage]');
  const open = review.querySelector('[data-video-open]');
  const status = review.querySelector('[data-video-status]');
  const rutube = review.hasAttribute('data-rutube');
  const url = new URL(review.dataset.embed);
  let iframe;
  let timer;

  function fallback() {
    clearTimeout(timer);
    iframe?.remove();
    iframe = undefined;
    open.hidden = false;
    status.textContent = 'Плеер не запустился. Можно повторить попытку или открыть видео по ссылке ниже.';
    status.hidden = false;
    open.focus({ preventScroll: true });
  }

  review.addEventListener('gallery:hide', () => {
    clearTimeout(timer);
    iframe?.remove();
    iframe = undefined;
    open.hidden = false;
    status.hidden = true;
  });

  function showPlayer() {
    if (iframe) return;
    iframe = document.createElement('iframe');
    iframe.title = 'Видеообзор модуля';
    iframe.className = 'absolute inset-0 h-full w-full border-0';
    iframe.referrerPolicy = 'strict-origin-when-cross-origin';
    iframe.allow = 'autoplay; fullscreen; picture-in-picture; encrypted-media';
    iframe.allowFullscreen = true;
    iframe.src = url.href;
    iframe.addEventListener('error', fallback, { once: true });
    open.hidden = true;
    status.hidden = true;
    stage.append(iframe);
    if (rutube) timer = setTimeout(fallback, 12_000);
  }

  open.addEventListener('click', event => {
    if (event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
    event.preventDefault();
    showPlayer();
    iframe?.focus({ preventScroll: true });
  });
  if (rutube) {
    review.addEventListener('gallery:show', showPlayer);
  }

  if (rutube) window.addEventListener('message', event => {
    if (!iframe || event.origin !== url.origin || event.source !== iframe.contentWindow) return;
    let message = event.data;
    if (typeof message === 'string') {
      try { message = JSON.parse(message); } catch { return; }
    }
    if (message?.type === 'player:error') fallback();
    if (message?.type === 'player:ready') clearTimeout(timer);
  });
}
