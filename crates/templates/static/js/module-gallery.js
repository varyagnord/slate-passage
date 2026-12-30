for (const gallery of document.querySelectorAll('[data-module-gallery]')) {
  const find = name => gallery.querySelector('[data-gallery-' + name + ']');
  const open = find('open');
  const dialog = find('dialog');
  if (!open || !dialog || typeof dialog.showModal !== 'function') continue;

  const frames = [...gallery.querySelectorAll('[data-gallery-item]')];
  const stage = find('image');
  const caption = find('caption');
  const full = find('full');
  const original = find('original');
  const zoom = find('zoom');
  const enlarge = zoom.title;
  const viewport = dialog.querySelector('.gallery-viewport');
  const reel = dialog.querySelector('.gallery-reel');
  const position = dialog.querySelector('.gallery-position');
  const loading = find('loading');
  const retry = find('retry');
  let current = 0;

  // Move just the strip. scrollIntoView would also move the product page behind the dialog.
  function reveal(item) {
    if (!item) return;
    const strip = item.parentElement;
    if (strip.scrollWidth <= strip.clientWidth) return;
    const bounds = strip.getBoundingClientRect();
    const rect = item.getBoundingClientRect();
    if (rect.left < bounds.left + 4 || rect.right > bounds.right - 4) {
      strip.scrollLeft += rect.left - bounds.left + (rect.width - bounds.width) / 2;
    }
  }

  function preview() {
    const frame = frames[current];
    if (!frame) return;
    if (frame.dataset.stageSrcset) {
      if (stage.srcset !== frame.dataset.stageSrcset) stage.srcset = frame.dataset.stageSrcset;
    } else stage.removeAttribute('srcset');
    if (stage.getAttribute('src') !== frame.dataset.preview) stage.src = frame.dataset.preview;
    stage.alt = frame.dataset.caption;
    reveal(frame);
  }

  // Reuse thumbnail sources, never fetch adjacent originals just to build navigation.
  function buildReel() {
    const single = frames.length < 2;
    position.hidden = reel.hidden = find('prev').hidden = find('next').hidden = single;
    find('total').textContent = frames.length;
    const buttons = single ? [] : frames.map((frame, i) => {
      const button = document.createElement('button');
      button.type = 'button';
      button.tabIndex = -1;
      button.className = 'gallery-thumb';
      button.setAttribute('aria-label', (i + 1) + ' · ' + frame.dataset.caption);
      button.title = frame.dataset.caption;
      button.append(frame.querySelector('img').cloneNode());
      button.addEventListener('click', () => select(i));
      return button;
    });
    reel.replaceChildren(...buttons);
  }

  function setZoom(active, event) {
    const rect = active && full.getBoundingClientRect();
    const x = active && event ? (event.clientX - rect.left) / rect.width : .5;
    const y = active && event ? (event.clientY - rect.top) / rect.height : .5;
    dialog.classList.toggle('is-zoomed', active);
    zoom.title = active ? zoom.dataset.fit : enlarge;
    zoom.setAttribute('aria-label', zoom.title);
    if (!active) {
      viewport.removeAttribute('tabindex');
      full.removeAttribute('width');
      viewport.scrollTo(0, 0);
      return;
    }
    // Zoom around the clicked detail. Native scroll keeps the whole image reachable.
    full.width = Math.round(Math.max(rect.width * 2, Math.min(full.naturalWidth, rect.width * 4)));
    viewport.tabIndex = 0;
    if (!event) viewport.focus({preventScroll: true});
    viewport.scrollTo(full.width * x - viewport.clientWidth / 2, full.height * y - viewport.clientHeight / 2);
  }

  // Firefox can resolve decode() for the previous frame while a replacement is pending.
  // Only expose the completed image that belongs to the selected original.
  function loaded() {
    if (!full.complete || !full.naturalWidth || full.currentSrc !== original.href) return;
    loading.hidden = retry.hidden = true;
    zoom.disabled = full.hidden = false;
  }
  full.addEventListener('load', loaded);
  full.addEventListener('error', () => {
    if (!full.complete || full.naturalWidth || full.src !== original.href) return;
    loading.hidden = true;
    retry.hidden = false;
  });

  function showImage(url) {
    setZoom(false);
    original.href = url;
    if (full.complete && full.naturalWidth && full.currentSrc === url) return loaded();
    zoom.disabled = full.hidden = retry.hidden = true;
    loading.hidden = false;
    full.src = url;
  }

  function select(index, focus = false) {
    frames[current]?.removeAttribute('aria-current');
    const previous = reel.children[current];
    if (previous) {
      previous.tabIndex = -1;
      previous.removeAttribute('aria-current');
    }
    current = index;
    const frame = frames[current];
    if (frame) {
      frame.setAttribute('aria-current', 'true');
      // Escape restores focus before the asynchronous close event. Keep the link
      // and its accessible name current, but defer the hidden preview download.
      open.href = frame.href;
      if (caption.textContent !== frame.dataset.caption) caption.textContent = frame.dataset.caption;
    }
    if (!dialog.open) {
      preview();
      if (focus) frame?.focus({preventScroll: true});
      return;
    }
    const thumb = reel.children[current];
    if (thumb) {
      thumb.setAttribute('aria-current', 'true');
      thumb.tabIndex = 0;
      if (focus && !thumb.offsetHeight) find('close').focus();
      else if (focus) thumb.focus({preventScroll: true});
      reveal(thumb);
    }
    find('number').textContent = current + 1;
    full.alt = caption.textContent;
    find('full-caption').textContent = full.alt;
    find('full-caption').scrollTop = 0;
    showImage(open.href);
  }

  function step(direction) {
    if (frames.length > 1) select((current + direction + frames.length) % frames.length);
  }

  // A live catalogue refresh can also switch between a single image and an album.
  gallery.addEventListener('miro:frames', ({detail: items}) => {
    if (!items.length) return;
    let strip = gallery.querySelector('.gallery-filmstrip');
    if (!strip) {
      strip = document.createElement('nav');
      strip.className = 'gallery-filmstrip';
      strip.setAttribute('aria-label', reel.getAttribute('aria-label'));
      open.after(strip);
    }
    const focused = reel.contains(document.activeElement);
    while (frames.length > items.length) frames.pop().remove();
    items.forEach((f, index) => {
      if (!frames[index]) {
        const a = document.createElement('a');
        a.className = 'gallery-thumb';
        a.dataset.galleryItem = '';
        const img = new Image(108, 68);
        img.alt = '';
        img.loading = 'lazy';
        a.append(img);
        strip.append(a);
        frames.push(a);
      }
      const a = frames[index];
      a.href = f.url;
      a.setAttribute('aria-label', f.caption);
      Object.assign(a.dataset, {preview:f.stage, stageSrcset:f.srcset || '', caption:f.caption});
      const thumb = a.querySelector('img');
      thumb.sizes = '108px';
      if (f.thumbset) thumb.srcset = f.thumbset;
      else thumb.removeAttribute('srcset');
      thumb.src = f.thumbnail;
    });
    strip.hidden = strip.children.length < 2;
    stage.sizes = '(min-width: 1280px) 808px, (min-width: 1024px) 65vw, calc(100vw - 2rem)';
    if (dialog.open) buildReel();
    else reel.replaceChildren();
    select(current < frames.length ? current : 0, focused);
    if (dialog.open && frames.length === 1) find('close').focus();
    if (open.hidden) frames[current].removeAttribute('aria-current');
  });

  function modified(event) {
    return event.ctrlKey || event.metaKey || event.shiftKey || event.altKey;
  }
  gallery.addEventListener('click', event => {
    if (event.defaultPrevented || modified(event)) return;
    const frame = event.target.closest('[data-gallery-item]');
    if (frame) {
      event.preventDefault();
      select(frames.indexOf(frame));
    } else if (open.contains(event.target)) {
      event.preventDefault();
      if (!reel.childElementCount) buildReel();
      dialog.showModal();
      select(current);
    }
  });

  dialog.addEventListener('close', () => {
    if (dialog.open) return;
    setZoom(false);
    preview();
    open.focus({preventScroll: true});
  });
  gallery.addEventListener('keydown', event => {
    if (modified(event) || event.defaultPrevented) return;
    const onThumb = event.target.matches('[data-gallery-item]');
    if (!dialog.open && !onThumb && event.target !== open) return;
    if (dialog.classList.contains('is-zoomed') && event.target === viewport) {
      // The focused scroll area owns the arrow keys while zoomed.
      if (event.key === 'Enter' || event.key === ' ') {
        event.preventDefault();
        setZoom(false);
        zoom.focus({preventScroll: true});
      }
      return;
    }
    if (frames.length < 2) return;
    let i = onThumb ? frames.indexOf(event.target) : current;
    switch (event.key) {
      case 'ArrowLeft': i = (i + frames.length - 1) % frames.length; break;
      case 'ArrowRight': i = (i + 1) % frames.length; break;
      case 'Home': i = 0; break;
      case 'End': i = frames.length - 1; break;
      default: return;
    }
    event.preventDefault();
    select(i, onThumb || reel.contains(event.target));
  });
  find('close').addEventListener('click', () => dialog.close());
  find('prev').addEventListener('click', () => step(-1));
  find('next').addEventListener('click', () => step(1));
  retry.addEventListener('click', () => showImage(original.href));
  zoom.addEventListener('click', () => setZoom(!dialog.classList.contains('is-zoomed')));
  full.addEventListener('click', event => {
    const active = dialog.classList.contains('is-zoomed');
    setZoom(!active, active ? null : event);
  });
  dialog.addEventListener('click', event => {
    if (event.target === dialog || event.target === viewport) dialog.close();
  });

  // Preserve page scrolling and native pinch zoom. While enlarged, touch pans natively.
  for (const surface of [open, viewport]) {
    let drag;
    let suppressClick = false;
    surface.addEventListener('pointerdown', event => {
      suppressClick = false;
      drag = null;
      if (!event.isPrimary || event.button || event.target.closest('button')) return;
      const pan = dialog.classList.contains('is-zoomed');
      if (pan && event.pointerType === 'touch') return;
      if (!pan && event.pointerType !== 'touch') return;
      drag = {id:event.pointerId, x:event.clientX, y:event.clientY, pan,
        left:surface.scrollLeft, top:surface.scrollTop};
    });
    surface.addEventListener('pointermove', event => {
      if (event.pointerId !== drag?.id || !drag.pan) return;
      const dx = event.clientX - drag.x, dy = event.clientY - drag.y;
      if (Math.abs(dx) + Math.abs(dy) < 5) return;
      surface.setPointerCapture(event.pointerId);
      dialog.classList.add('is-dragging');
      suppressClick = true;
      surface.scrollTo(drag.left - dx, drag.top - dy);
    });
    surface.addEventListener('pointerup', event => {
      if (event.pointerId !== drag?.id) return;
      const dx = event.clientX - drag.x, dy = event.clientY - drag.y;
      if (!drag.pan && Math.abs(dx) > 40 && Math.abs(dx) > Math.abs(dy) * 1.5) {
        suppressClick = true;
        step(dx < 0 ? 1 : -1);
      }
      dialog.classList.remove('is-dragging');
      drag = null;
    });
    surface.addEventListener('pointercancel', () => {
      dialog.classList.remove('is-dragging');
      drag = null;
    });
    surface.addEventListener('click', event => {
      if (suppressClick && event.detail) {
        event.preventDefault();
        event.stopPropagation();
      }
      suppressClick = false;
    }, true);
  }
}
