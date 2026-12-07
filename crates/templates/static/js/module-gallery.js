for (const gallery of document.querySelectorAll('[data-module-gallery]')) {
  const photo = gallery.querySelector('[data-gallery-photo]');
  const video = gallery.querySelector('[data-gallery-video]');
  const open = gallery.querySelector('[data-gallery-open]');
  const dialog = gallery.querySelector('[data-gallery-dialog]');
  if (!photo || !dialog || typeof dialog.showModal !== 'function') continue;

  const items = [...gallery.querySelectorAll('[data-gallery-item]')];
  const frames = items.filter(item => !item.hasAttribute('data-video'));
  const stage = gallery.querySelector('[data-gallery-image]');
  const caption = gallery.querySelector('[data-gallery-caption]');
  const full = gallery.querySelector('[data-gallery-full]');
  const fullCaption = gallery.querySelector('[data-gallery-full-caption]');
  const original = gallery.querySelector('[data-gallery-original]');
  let current = 0;

  function select(index, scroll = false) {
    current = index;
    const frame = frames[current];
    if (!frame) return;
    if (video && !video.hidden) {
      video.dispatchEvent(new Event('gallery:hide'));
      video.hidden = true;
    }
    photo.hidden = false;
    stage.src = frame.dataset.preview;
    stage.alt = frame.dataset.caption;
    caption.textContent = frame.dataset.caption;
    open.href = frame.href;
    for (const item of items) item.setAttribute('aria-current', String(item === frame));
    if (scroll) frame.scrollIntoView({block: 'nearest', inline: 'nearest'});
  }

  function expand() {
    full.src = open.href;
    full.alt = stage.alt;
    fullCaption.textContent = stage.alt;
    original.href = open.href;
  }

  function step(direction) {
    if (frames.length < 2) return;
    select((current + direction + frames.length) % frames.length, true);
    expand();
  }

  for (const item of items) item.addEventListener('click', event => {
    if (event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
    event.preventDefault();
    if (item.hasAttribute('data-video') && video) {
      photo.hidden = true;
      video.hidden = false;
      video.dispatchEvent(new Event('gallery:show'));
      for (const candidate of items) candidate.setAttribute('aria-current', String(candidate === item));
    } else {
      select(frames.indexOf(item));
    }
  });

  open.addEventListener('click', event => {
    if (event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
    event.preventDefault();
    expand();
    dialog.showModal();
  });
  dialog.addEventListener('close', () => open.focus({preventScroll: true}));
  dialog.addEventListener('keydown', event => {
    if (event.key === 'ArrowLeft' || event.key === 'ArrowRight') {
      event.preventDefault();
      step(event.key === 'ArrowLeft' ? -1 : 1);
    }
  });
  dialog.querySelector('[data-gallery-close]').addEventListener('click', () => dialog.close());
  dialog.querySelector('[data-gallery-prev]')?.addEventListener('click', () => step(-1));
  dialog.querySelector('[data-gallery-next]')?.addEventListener('click', () => step(1));
}
