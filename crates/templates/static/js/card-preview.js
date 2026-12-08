const hoverPreview = matchMedia('(hover: hover) and (pointer: fine) and (prefers-reduced-motion: no-preference)');
const boundCards = new WeakSet();
const cleanupCards = new WeakMap();

function initCardPreviews(root) {
  for (const card of root.querySelectorAll('[data-card-preview]')) {
    if (boundCards.has(card)) continue;
    boundCards.add(card);
    const picture = card.querySelector('[data-card-picture]');
    if (!picture?.querySelector('[data-card-cover]')) continue;

    const animation = picture.querySelector('[data-card-animation]');
    const frames = Array.from(picture.querySelectorAll('[data-card-frame]'), frame => ({url: frame.dataset.cardFrame, srcset: frame.dataset.cardSrcset}));
    if (!animation && !frames.length) continue;

    const scrub = !animation && frames.length > 1;
    picture.querySelectorAll('.card-preview-indicator, .card-preview-frame').forEach(element => element.remove());
    card.removeAttribute('data-preview-active');
    const indicator = scrub ? document.createElement('span') : null;
    if (indicator) {
      indicator.className = 'card-preview-indicator';
      indicator.setAttribute('aria-hidden', 'true');
      for (let index = 0; index <= frames.length; index++) indicator.append(document.createElement('i'));
      picture.append(indicator);
    }

    const loaded = new Map();
    let intent;
    let playUntil;
    let switchFrame;
    let current;
    let desired;
    let pointerX;
    let ready = false;
    let generation = 0;

    function mark(index) {
      if (indicator) Array.from(indicator.children).forEach((part, position) => part.classList.toggle('active', position === index));
    }

    function load(url, srcset, animated) {
      if (loaded.has(url)) return loaded.get(url);
      const image = new Image();
      image.alt = '';
      image.className = 'card-preview-frame';
      image.decoding = 'async';
      const result = new Promise((resolve, reject) => {
        image.onload = () => resolve(image);
        image.onerror = reject;
        if (srcset) image.srcset = srcset;
        image.src = url;
      });
      if (!animated) {
        loaded.set(url, result);
        result.catch(() => loaded.delete(url));
      }
      return result;
    }

    async function show(frame, index) {
      const url = frame?.url;
      const request = ++generation;
      if (!url) {
        current?.remove();
        current = undefined;
        mark(0);
        return;
      }
      const animated = url === animation?.dataset.cardAnimation;
      try {
        const layer = await load(url, frame.srcset, animated);
        if (request !== generation || !ready || !hoverPreview.matches) return;
        if (layer !== current) {
          const previous = current;
          layer.classList.remove('visible');
          picture.append(layer);
          current = layer;
          requestAnimationFrame(() => {
            if (current === layer) layer.classList.add('visible');
          });
          if (previous) setTimeout(() => {
            if (previous !== current) previous.remove();
          }, 300);
        }
        mark(index);
        if (animated) playUntil = setTimeout(() => show(), Number(animation.dataset.duration));
      } catch {
        if (request !== generation || !ready) return;
        if (animated && frames.length) show(frames[0], 1);
      }
    }

    function selectFrame(delay) {
      const bounds = picture.getBoundingClientRect();
      const index = Math.max(0, Math.min(frames.length,
        Math.floor((pointerX - bounds.left) / bounds.width * (frames.length + 1))));
      if (index === desired) return;
      desired = index;
      generation++;
      clearTimeout(switchFrame);
      if (delay) switchFrame = setTimeout(() => show(frames[index - 1], index), delay);
      else show(frames[index - 1], index);
    }

    function reset() {
      clearTimeout(intent);
      clearTimeout(playUntil);
      clearTimeout(switchFrame);
      ready = false;
      desired = undefined;
      generation++;
      picture.querySelectorAll('.card-preview-frame').forEach(image => image.remove());
      current = undefined;
      mark(0);
      card.removeAttribute('data-preview-active');
    }

    card.addEventListener('pointerenter', event => {
      if (!hoverPreview.matches || event.pointerType !== 'mouse') return;
      pointerX = event.clientX;
      intent = setTimeout(() => {
        if (!hoverPreview.matches) return;
        ready = true;
        card.dataset.previewActive = '';
        if (animation) show({url: animation.dataset.cardAnimation}, 1);
        else if (scrub) selectFrame(0);
        else show(frames[0], 1);
      }, animation ? 160 : 100);
    });
    if (scrub) card.addEventListener('pointermove', event => {
      pointerX = event.clientX;
      if (ready) selectFrame(75);
    });
    card.addEventListener('pointerleave', reset);
    card.addEventListener('pointercancel', reset);
    cleanupCards.set(card, reset);
  }
}

initCardPreviews(document);
document.addEventListener('htmx:after:swap', () => {
  initCardPreviews(document);
});
document.addEventListener('htmx:history:restore', () => initCardPreviews(document));
hoverPreview.addEventListener('change', () => {
  for (const card of document.querySelectorAll('[data-preview-active]')) cleanupCards.get(card)?.();
});
