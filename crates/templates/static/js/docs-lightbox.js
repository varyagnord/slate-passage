(() => {
  if (window.__miroDocLightboxBound) return;
  window.__miroDocLightboxBound = true;

  const CONTAINER_SELECTOR = '[data-doc-content], .article-prose, [data-post-body]';
  const MIN_DIMENSION = 120;
  const MIN_SCALE = 1;
  const MAX_SCALE = 3;
  const TOGGLE_SCALE = 2;
  const ZOOM_STEPS = [1, 1.5, 2, 3];
  const SAFE_RASTER_DATA_RE = /^data:image\/(?:png|jpeg|jpg|webp|avif|gif);base64,[a-z0-9+/=\s]+$/i;
  const IMAGE_EXT_RE = /\.(?:avif|webp|png|jpe?g|gif)(?:[?#].*)?$/i;
  const NON_IMAGE_EXT_RE = /\.(?:html?|php|pdf|zip|docx?)(?:[?#].*)?$/i;
  const IMAGE_PATH_HINT_RE = /(?:^|\/)(?:products|media|uploads|screenshots|images|static\/img)\/[^?#]+$/i;

  function isSafeUrl(raw) {
    if (!raw || typeof raw !== 'string') return false;
    const s = raw.trim();
    if (!s || s.startsWith('//') || /[\u0000-\u001F\u007F]/.test(s)) return false;
    if (s.startsWith('/') || s.startsWith('./') || s.startsWith('../')) return true;
    const lower = s.toLowerCase();
    if (lower.startsWith('https://') || lower.startsWith('http://') || lower.startsWith('blob:')) {
      return true;
    }
    if (lower.startsWith('data:')) {
      return SAFE_RASTER_DATA_RE.test(s);
    }
    return false;
  }

  function isLikelyImageHref(href) {
    if (!isSafeUrl(href)) return false;
    const s = href.trim();
    if (SAFE_RASTER_DATA_RE.test(s) || s.toLowerCase().startsWith('blob:')) return true;
    if (IMAGE_EXT_RE.test(s)) return true;
    if (NON_IMAGE_EXT_RE.test(s)) return false;
    return IMAGE_PATH_HINT_RE.test(s);
  }

  function shouldBypassClick(ev) {
    return Boolean(
      (typeof ev.button === 'number' && ev.button !== 0) ||
      ev.ctrlKey ||
      ev.metaKey ||
      ev.shiftKey ||
      ev.altKey
    );
  }

  function getImageSource(img) {
    return (img.currentSrc || img.getAttribute('src') || '').trim();
  }

  function getWrappingLink(img) {
    const link = img.closest('a[href]');
    if (!link) return null;
    const container = img.closest(CONTAINER_SELECTOR);
    if (container && !container.contains(link)) return null;
    return link;
  }

  function isEligibleImage(img) {
    if (!(img instanceof HTMLImageElement)) return false;
    if (img.hasAttribute('data-no-zoom') || img.closest('[data-no-zoom]')) return false;
    const src = getImageSource(img);
    if (!isSafeUrl(src)) return false;

    const width = img.naturalWidth || img.clientWidth || Number(img.getAttribute('width')) || 0;
    const height = img.naturalHeight || img.clientHeight || Number(img.getAttribute('height')) || 0;
    if (img.complete && width > 0 && height > 0) {
      if (width < MIN_DIMENSION || height < MIN_DIMENSION) return false;
    } else if (width > 0 && height > 0 && (width < MIN_DIMENSION || height < MIN_DIMENSION)) {
      return false;
    }

    const link = getWrappingLink(img);
    if (link) {
      const href = (link.getAttribute('href') || '').trim();
      if (href && href !== src && href !== img.getAttribute('src') && !isLikelyImageHref(href)) {
        return false;
      }
    }
    return true;
  }

  function resolveFullSrc(img) {
    const src = getImageSource(img);
    const link = getWrappingLink(img);
    const href = link ? (link.getAttribute('href') || '').trim() : '';
    if (href && isSafeUrl(href) && isLikelyImageHref(href)) {
      return href;
    }
    return isSafeUrl(src) ? src : '';
  }

  function resolveCaption(img) {
    const figure = img.closest('figure');
    const figcaption = figure ? figure.querySelector('figcaption') : null;
    const captionText = figcaption?.textContent?.trim();
    if (captionText) return captionText;
    return (img.getAttribute('alt') || img.getAttribute('title') || '').trim();
  }

  function clampScale(scale) {
    if (!Number.isFinite(scale)) return MIN_SCALE;
    return Math.round(Math.min(MAX_SCALE, Math.max(MIN_SCALE, scale)) * 100) / 100;
  }

  function stepScale(current, direction) {
    const safe = clampScale(current);
    if (direction === 'in') {
      for (const s of ZOOM_STEPS) {
        if (s > safe + 0.01) return s;
      }
      return MAX_SCALE;
    }
    for (let i = ZOOM_STEPS.length - 1; i >= 0; i -= 1) {
      if (ZOOM_STEPS[i] < safe - 0.01) return ZOOM_STEPS[i];
    }
    return MIN_SCALE;
  }

  // Singleton native <dialog> mounted outside #doc-page-shell so HTMX 4 swaps never destroy it
  let ui = null;
  let state = {
    items: [],
    index: 0,
    scale: MIN_SCALE,
    panX: 0,
    panY: 0,
    returnFocusEl: null,
    drag: null,
    touchStart: null,
  };

  function createSvgIcon(pathD) {
    const ns = 'http://www.w3.org/2000/svg';
    const svg = document.createElementNS(ns, 'svg');
    svg.setAttribute('viewBox', '0 0 24 24');
    svg.setAttribute('width', '18');
    svg.setAttribute('height', '18');
    svg.setAttribute('fill', 'none');
    svg.setAttribute('stroke', 'currentColor');
    svg.setAttribute('stroke-width', '2');
    svg.setAttribute('stroke-linecap', 'round');
    svg.setAttribute('stroke-linejoin', 'round');
    svg.setAttribute('aria-hidden', 'true');
    const path = document.createElementNS(ns, 'path');
    path.setAttribute('d', pathD);
    svg.append(path);
    return svg;
  }

  function buildDialog() {
    if (ui && document.body.contains(ui.dialog)) return ui;

    const dialog = document.createElement('dialog');
    dialog.className = 'doc-lightbox';
    dialog.setAttribute('aria-label', 'Просмотр изображения');
    dialog.dataset.zoomed = 'false';

    const shell = document.createElement('div');
    shell.className = 'doc-lightbox-shell';

    // Header toolbar
    const header = document.createElement('header');
    header.className = 'doc-lightbox-bar';

    const meta = document.createElement('div');
    meta.className = 'doc-lightbox-meta';
    const counter = document.createElement('span');
    counter.className = 'doc-lightbox-counter tabular-nums';
    const title = document.createElement('span');
    title.className = 'doc-lightbox-title';
    meta.append(counter, title);

    const actions = document.createElement('div');
    actions.className = 'doc-lightbox-actions';

    const btnZoomOut = document.createElement('button');
    btnZoomOut.type = 'button';
    btnZoomOut.className = 'doc-lightbox-btn';
    btnZoomOut.setAttribute('aria-label', 'Уменьшить масштаб');
    btnZoomOut.append(createSvgIcon('M21 21l-4.35-4.35M11 19a8 8 0 1 0 0-16 8 8 0 0 0 0 16zM8 11h6'));

    const btnZoomPct = document.createElement('button');
    btnZoomPct.type = 'button';
    btnZoomPct.className = 'doc-lightbox-btn doc-lightbox-zoom-pct tabular-nums';
    btnZoomPct.setAttribute('aria-label', 'Переключить масштаб');
    btnZoomPct.textContent = '100%';

    const btnZoomIn = document.createElement('button');
    btnZoomIn.type = 'button';
    btnZoomIn.className = 'doc-lightbox-btn';
    btnZoomIn.setAttribute('aria-label', 'Увеличить масштаб');
    btnZoomIn.append(createSvgIcon('M21 21l-4.35-4.35M11 19a8 8 0 1 0 0-16 8 8 0 0 0 0 16zM11 8v6M8 11h6'));

    const openOrig = document.createElement('a');
    openOrig.className = 'doc-lightbox-btn doc-lightbox-original';
    openOrig.target = '_blank';
    openOrig.rel = 'noopener noreferrer';
    openOrig.setAttribute('aria-label', 'Открыть оригинал в новой вкладке');
    openOrig.append(createSvgIcon('M15 3h6v6M10 14L21 3M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6'));
    const origLabel = document.createElement('span');
    origLabel.className = 'doc-lightbox-original-label';
    origLabel.textContent = 'Открыть оригинал';
    openOrig.append(origLabel);

    const btnClose = document.createElement('button');
    btnClose.type = 'button';
    btnClose.className = 'doc-lightbox-btn doc-lightbox-close';
    btnClose.setAttribute('aria-label', 'Закрыть просмотр изображения');
    btnClose.append(createSvgIcon('M18 6L6 18M6 6l12 12'));

    actions.append(btnZoomOut, btnZoomPct, btnZoomIn, openOrig, btnClose);
    header.append(meta, actions);

    // Stage
    const stage = document.createElement('div');
    stage.className = 'doc-lightbox-stage';

    const btnPrev = document.createElement('button');
    btnPrev.type = 'button';
    btnPrev.className = 'doc-lightbox-nav doc-lightbox-prev';
    btnPrev.setAttribute('aria-label', 'Предыдущее изображение');
    btnPrev.append(createSvgIcon('M15 18l-6-6 6-6'));

    const img = document.createElement('img');
    img.className = 'doc-lightbox-img';
    img.draggable = false;
    img.alt = '';

    const btnNext = document.createElement('button');
    btnNext.type = 'button';
    btnNext.className = 'doc-lightbox-nav doc-lightbox-next';
    btnNext.setAttribute('aria-label', 'Следующее изображение');
    btnNext.append(createSvgIcon('M9 18l6-6-6-6'));

    stage.append(btnPrev, img, btnNext);

    // Footer caption
    const footer = document.createElement('footer');
    footer.className = 'doc-lightbox-footer';
    const caption = document.createElement('p');
    caption.className = 'doc-lightbox-caption';
    const hint = document.createElement('p');
    hint.className = 'doc-lightbox-hint';
    hint.textContent = 'Клик — 200% · ← → — галерея · Esc — закрыть';
    footer.append(caption, hint);

    shell.append(header, stage, footer);
    dialog.append(shell);
    document.body.append(dialog);

    ui = {
      dialog, shell, stage, img, counter, title, caption, hint,
      btnZoomOut, btnZoomPct, btnZoomIn, openOrig, btnClose, btnPrev, btnNext,
    };

    function applyTransform() {
      const zoomed = state.scale > 1.05;
      ui.dialog.dataset.zoomed = zoomed ? 'true' : 'false';
      ui.img.style.setProperty('--lb-scale', String(state.scale));
      ui.img.style.setProperty('--lb-x', `${state.panX}px`);
      ui.img.style.setProperty('--lb-y', `${state.panY}px`);
      ui.btnZoomPct.textContent = `${Math.round(state.scale * 100)}%`;
      ui.btnZoomOut.disabled = state.scale <= MIN_SCALE + 0.01;
      ui.btnZoomIn.disabled = state.scale >= MAX_SCALE - 0.01;
      ui.hint.textContent = zoomed
        ? 'Тяните для панорамирования · 0 — сброс · Esc — закрыть'
        : 'Клик — 200% · ← → — галерея · Esc — закрыть';
    }

    function clampPan(nextX, nextY) {
      if (state.scale <= 1.01) return { x: 0, y: 0 };
      const stageRect = ui.stage.getBoundingClientRect();
      const imgRect = ui.img.getBoundingClientRect();
      const baseW = imgRect.width / Math.max(1, state.scale);
      const baseH = imgRect.height / Math.max(1, state.scale);
      const maxX = Math.max(0, (baseW * state.scale - stageRect.width) / 2 + 48);
      const maxY = Math.max(0, (baseH * state.scale - stageRect.height) / 2 + 48);
      return {
        x: Math.round(Math.min(maxX, Math.max(-maxX, nextX))),
        y: Math.round(Math.min(maxY, Math.max(-maxY, nextY))),
      };
    }

    function setZoom(nextScale) {
      state.scale = clampScale(nextScale);
      if (state.scale <= 1.01) {
        state.panX = 0;
        state.panY = 0;
      } else {
        const clamped = clampPan(state.panX, state.panY);
        state.panX = clamped.x;
        state.panY = clamped.y;
      }
      applyTransform();
    }

    function renderCurrent() {
      const item = state.items[state.index];
      if (!item) return;
      state.scale = MIN_SCALE;
      state.panX = 0;
      state.panY = 0;
      state.drag = null;
      ui.img.dataset.dragging = 'false';
      ui.img.src = item.fullSrc;
      ui.img.alt = item.alt;
      ui.title.textContent = item.alt;
      ui.caption.textContent = item.caption || item.alt;
      ui.counter.textContent = `${state.index + 1} / ${state.items.length}`;
      ui.openOrig.href = item.fullSrc;
      const multi = state.items.length > 1;
      ui.btnPrev.hidden = !multi;
      ui.btnNext.hidden = !multi;
      applyTransform();
    }

    function stepSlide(delta) {
      if (state.items.length <= 1) return;
      const total = state.items.length;
      state.index = (((state.index + delta) % total) + total) % total;
      renderCurrent();
    }

    function closeLightbox() {
      if (ui.dialog.open) ui.dialog.close();
    }

    dialog.addEventListener('close', () => {
      state.scale = MIN_SCALE;
      state.panX = 0;
      state.panY = 0;
      state.drag = null;
      ui.img.dataset.dragging = 'false';
      const target = state.returnFocusEl;
      state.returnFocusEl = null;
      if (target && document.contains(target)) {
        requestAnimationFrame(() => target.focus());
      }
    });

    btnClose.addEventListener('click', closeLightbox);
    btnZoomOut.addEventListener('click', () => setZoom(stepScale(state.scale, 'out')));
    btnZoomIn.addEventListener('click', () => setZoom(stepScale(state.scale, 'in')));
    btnZoomPct.addEventListener('click', () =>
      setZoom(state.scale > 1.05 ? MIN_SCALE : TOGGLE_SCALE)
    );
    btnPrev.addEventListener('click', (e) => {
      e.stopPropagation();
      stepSlide(-1);
    });
    btnNext.addEventListener('click', (e) => {
      e.stopPropagation();
      stepSlide(1);
    });

    // Backdrop click outside image closes dialog
    stage.addEventListener('click', (e) => {
      if (e.target === stage) closeLightbox();
    });

    // Ctrl/Cmd + wheel zooms smoothly
    shell.addEventListener(
      'wheel',
      (e) => {
        if (!e.ctrlKey && !e.metaKey) return;
        e.preventDefault();
        setZoom(state.scale + (e.deltaY < 0 ? 0.25 : -0.25));
      },
      { passive: false }
    );

    // Click toggles 100% <-> 200%; drag pans when zoomed
    img.addEventListener('pointerdown', (e) => {
      if (e.button !== 0) return;
      e.stopPropagation();
      state.drag = {
        pointerId: e.pointerId,
        startX: e.clientX,
        startY: e.clientY,
        originX: state.panX,
        originY: state.panY,
        moved: false,
      };
      if (state.scale > 1.05) {
        ui.img.dataset.dragging = 'true';
        img.setPointerCapture(e.pointerId);
      }
    });

    img.addEventListener('pointermove', (e) => {
      const drag = state.drag;
      if (!drag || state.scale <= 1.05) return;
      const dx = e.clientX - drag.startX;
      const dy = e.clientY - drag.startY;
      if (Math.hypot(dx, dy) > 6) drag.moved = true;
      const clamped = clampPan(drag.originX + dx, drag.originY + dy);
      state.panX = clamped.x;
      state.panY = clamped.y;
      applyTransform();
    });

    function finishPointer(e) {
      const drag = state.drag;
      state.drag = null;
      ui.img.dataset.dragging = 'false';
      if (img.hasPointerCapture(e.pointerId)) {
        img.releasePointerCapture(e.pointerId);
      }
      if (drag && !drag.moved) {
        setZoom(state.scale > 1.05 ? MIN_SCALE : TOGGLE_SCALE);
      }
    }

    img.addEventListener('pointerup', finishPointer);
    img.addEventListener('pointercancel', () => {
      state.drag = null;
      ui.img.dataset.dragging = 'false';
    });

    // Mobile touch swipe-down to close & swipe left/right to navigate (when fit 1x)
    shell.addEventListener(
      'touchstart',
      (e) => {
        if (e.touches.length !== 1) {
          state.touchStart = null;
          return;
        }
        state.touchStart = { x: e.touches[0].clientX, y: e.touches[0].clientY };
      },
      { passive: true }
    );

    shell.addEventListener(
      'touchend',
      (e) => {
        const start = state.touchStart;
        state.touchStart = null;
        if (!start || e.changedTouches.length !== 1 || state.scale > 1.05) return;
        const dx = e.changedTouches[0].clientX - start.x;
        const dy = e.changedTouches[0].clientY - start.y;
        const absX = Math.abs(dx);
        const absY = Math.abs(dy);
        if (dy > 80 && absY > absX * 1.4) {
          closeLightbox();
        } else if (absX > 60 && absX > absY * 1.3 && state.items.length > 1) {
          stepSlide(dx < 0 ? 1 : -1);
        }
      },
      { passive: true }
    );

    // Keyboard shortcuts while open
    dialog.addEventListener('keydown', (e) => {
      if (e.key === 'ArrowRight' && state.items.length > 1) {
        e.preventDefault();
        stepSlide(1);
      } else if (e.key === 'ArrowLeft' && state.items.length > 1) {
        e.preventDefault();
        stepSlide(-1);
      } else if (e.key === '+' || e.key === '=') {
        e.preventDefault();
        setZoom(stepScale(state.scale, 'in'));
      } else if (e.key === '-' || e.key === '_') {
        e.preventDefault();
        setZoom(stepScale(state.scale, 'out'));
      } else if (e.key === '0') {
        e.preventDefault();
        setZoom(MIN_SCALE);
      }
    });

    ui.renderCurrent = renderCurrent;
    return ui;
  }

  function openForImage(clickedImg, triggerEl) {
    const container = clickedImg.closest(CONTAINER_SELECTOR);
    if (!container) return;

    const candidates = [...container.querySelectorAll('img')].filter(isEligibleImage);
    const items = candidates
      .map((img) => ({
        img,
        fullSrc: resolveFullSrc(img),
        alt: (img.getAttribute('alt') || 'Изображение документации').trim(),
        caption: resolveCaption(img),
      }))
      .filter((item) => item.fullSrc !== '');

    if (!items.length) return;
    const idx = Math.max(0, items.findIndex((item) => item.img === clickedImg));

    const modal = buildDialog();
    state.items = items;
    state.index = idx;
    state.returnFocusEl = triggerEl || clickedImg;
    modal.renderCurrent();
    if (!modal.dialog.open) {
      modal.dialog.showModal();
    }
  }

  function markImage(img) {
    if (!isEligibleImage(img)) {
      img.removeAttribute('data-doc-zoomable');
      return;
    }
    img.dataset.docZoomable = '1';
    const link = getWrappingLink(img);
    if (!link) {
      if (!img.hasAttribute('tabindex')) img.tabIndex = 0;
      if (!img.hasAttribute('role')) img.setAttribute('role', 'button');
      if (!img.hasAttribute('aria-label')) {
        const alt = (img.getAttribute('alt') || '').trim();
        img.setAttribute('aria-label', alt ? `Увеличить изображение: ${alt}` : 'Увеличить изображение');
      }
    }
  }

  function enhance(root = document) {
    if (!root || typeof root.querySelectorAll !== 'function') return;
    const containers = root.matches?.(CONTAINER_SELECTOR)
      ? [root]
      : [...root.querySelectorAll(CONTAINER_SELECTOR)];

    for (const container of containers) {
      for (const img of container.querySelectorAll('img')) {
        if (img.complete) {
          markImage(img);
        } else if (!img.dataset.docZoomBound) {
          img.dataset.docZoomBound = '1';
          img.addEventListener('load', () => markImage(img), { once: true });
        }
      }
    }
  }

  // Event delegation survives HTMX 4 outerMorph swaps with zero listener leaks
  document.addEventListener('click', (ev) => {
    if (shouldBypassClick(ev)) return;
    const target = ev.target;
    if (!(target instanceof Element)) return;
    const img = target.closest("img");
    if (!img || !img.closest(CONTAINER_SELECTOR) || !isEligibleImage(img)) return;
    const link = getWrappingLink(img);
    ev.preventDefault();
    openForImage(img, link || img);
  });

  document.addEventListener('keydown', (ev) => {
    if (ev.key !== 'Enter' && ev.key !== ' ') return;
    const target = ev.target;
    if (!(target instanceof HTMLImageElement)) return;
    if (target.dataset.docZoomable !== '1') return;
    if (getWrappingLink(target)) return;
    ev.preventDefault();
    openForImage(target, target);
  });

  document.addEventListener('htmx:after:swap', (ev) => enhance(ev.detail?.target || document));
  document.addEventListener('htmx:after:settle', () => enhance(document));
  document.addEventListener('htmx:history:restore', () => enhance(document));
  window.addEventListener('pageshow', () => enhance(document));

  window.__miroDocLightbox = { enhance };
  enhance(document);
})();
