(() => {
  // One dialog per page, independent albums per article, forum post or product.
  const dialog = document.querySelector('dialog[data-gallery-dialog]');
  if (!dialog?.showModal || dialog.dataset.bound) return;
  dialog.dataset.bound = '1';
  const find = name => dialog.querySelector('[data-gallery-' + name + ']');
  const full = find('full');
  const original = find('original');
  const zoom = find('zoom');
  const enlarge = zoom.title;
  const viewport = dialog.querySelector('.gallery-viewport');
  const reel = dialog.querySelector('.gallery-reel');
  const position = dialog.querySelector('.gallery-position');
  const loading = find('loading');
  const retry = find('retry');
  let album, current, baseWidth, scale = 1;

  function modified(event) {
    return event.ctrlKey || event.metaKey || event.shiftKey || event.altKey || Boolean(event.button);
  }

  function navigate(event, index, length, select) {
    if (length < 2 || event.defaultPrevented || modified(event)) return;
    switch (event.key) {
      case 'ArrowLeft': index = (index + length - 1) % length; break;
      case 'ArrowRight': index = (index + 1) % length; break;
      case 'Home': index = 0; break;
      case 'End': index = length - 1; break;
      default: return;
    }
    event.preventDefault();
    select(index);
  }

  // Move just the strip. scrollIntoView would also scroll the page behind the dialog.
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

  function show(next, index) {
    album?.watch?.disconnect();
    album = next;
    const single = album.items.length < 2;
    position.hidden = reel.hidden = find('prev').hidden = find('next').hidden = single;
    find('total').textContent = album.items.length;
    const focused = reel.contains(document.activeElement);
    const buttons = single ? [] : album.items.map((item, i) => {
      const button = document.createElement('button');
      button.type = 'button';
      button.tabIndex = -1;
      button.className = 'gallery-thumb';
      button.setAttribute('aria-label', (i + 1) + ' · ' + (item.caption || enlarge));
      button.title = item.caption;
      // Never clone untrusted attributes, ids, or the full-size link into the filmstrip.
      const image = new Image(108, 68);
      image.alt = '';
      image.decoding = 'async';
      image.loading = 'lazy';
      image.fetchPriority = 'low';
      image.referrerPolicy = 'no-referrer';
      image.src = item.thumbnail;
      button.append(image);
      button.addEventListener('click', () => select(i));
      return button;
    });
    reel.replaceChildren(...buttons);
    if (!dialog.open) dialog.showModal();
    select(index, focused);
  }

  function select(index, focus = false) {
    const previous = reel.children[current];
    if (previous) {
      previous.tabIndex = -1;
      previous.removeAttribute('aria-current');
    }
    current = index;
    const item = album.items[index];
    album.change?.(index);
    const thumb = reel.children[index];
    if (thumb) {
      thumb.setAttribute('aria-current', 'true');
      thumb.tabIndex = 0;
      reveal(thumb);
    }
    if (focus) (thumb?.offsetHeight ? thumb : find('close')).focus({preventScroll: true});
    find('number').textContent = index + 1;
    full.alt = item.caption;
    find('full-caption').textContent = item.caption;
    find('full-caption').scrollTop = 0;
    showImage(item.url);
  }

  function step(direction) {
    const count = album.items.length;
    if (count > 1) select((current + direction + count) % count);
  }

  function setZoom(next, event) {
    if (next !== 1 && (zoom.disabled || !full.naturalWidth)) return;
    const active = next > 1;
    const rect = active && full.getBoundingClientRect();
    const area = active && viewport.getBoundingClientRect();
    if (active && scale === 1) baseWidth = rect.width;
    const x = active && ((event?.clientX ?? area.left + area.width / 2) - rect.left) / rect.width;
    const y = active && ((event?.clientY ?? area.top + area.height / 2) - rect.top) / rect.height;
    scale = next;
    dialog.classList.toggle('is-zoomed', active);
    zoom.title = active ? zoom.dataset.fit : enlarge;
    zoom.setAttribute('aria-label', zoom.title);
    if (!active) {
      viewport.removeAttribute('tabindex');
      full.removeAttribute('width');
      viewport.scrollTo(0, 0);
      return;
    }
    full.width = Math.max(1, Math.round(baseWidth * scale));
    viewport.tabIndex = 0;
    if (!event) viewport.focus({preventScroll: true});
    viewport.scrollTo(full.width * x - viewport.clientWidth / 2, full.height * y - viewport.clientHeight / 2);
  }

  function toggleZoom(event) {
    if (scale > 1) return setZoom(1);
    const ratio = full.naturalWidth / full.getBoundingClientRect().width;
    setZoom(Math.max(2, Math.min(4, ratio)), event);
  }

  const scales = [1, 1.5, 2, 3, 4];
  function stepZoom(increase, event) {
    const next = increase ? scales.find(n => n > scale) : scales.findLast(n => n < scale);
    if (next) setZoom(next, event);
  }

  // A previous decode can complete after another selection in Firefox.
  function loaded() {
    if (!dialog.open || !full.complete || !full.naturalWidth || full.currentSrc !== original.href) return;
    loading.hidden = retry.hidden = true;
    zoom.disabled = full.hidden = false;
  }
  full.addEventListener('load', loaded);
  full.addEventListener('error', () => {
    if (!dialog.open || !full.complete || full.naturalWidth || full.src !== original.href) return;
    loading.hidden = true;
    retry.hidden = false;
  });

  function showImage(url) {
    setZoom(1);
    original.href = url;
    if (full.complete && full.naturalWidth && full.currentSrc === url) return loaded();
    zoom.disabled = full.hidden = retry.hidden = true;
    loading.hidden = false;
    full.src = url;
  }

  dialog.addEventListener('close', () => {
    if (dialog.open || !album) return;
    const {trigger, finish, watch} = album;
    watch?.disconnect();
    album = null;
    setZoom(1);
    reel.replaceChildren();
    // Discard references to removed posts and attachments.
    full.removeAttribute('src');
    full.alt = find('full-caption').textContent = '';
    if (finish) finish();
    else original.removeAttribute('href');
    if (trigger.isConnected) trigger.focus({preventScroll: true});
  });
  dialog.addEventListener('keydown', event => {
    if (!dialog.open || modified(event) || event.defaultPrevented) return;
    if (['+', '=', '-', '_', '0'].includes(event.key)) {
      event.preventDefault();
      if (event.key === '0') setZoom(1);
      else stepZoom(event.key === '+' || event.key === '=');
      if (scale === 1 && !zoom.disabled) zoom.focus({preventScroll: true});
      return;
    }
    if (scale > 1 && event.target === viewport) {
      // The focused scroll area owns the arrow keys while zoomed.
      if (event.key === 'Enter' || event.key === ' ') {
        event.preventDefault();
        setZoom(1);
        zoom.focus({preventScroll: true});
      }
      return;
    }
    navigate(event, current, album.items.length, i => select(i, reel.contains(event.target)));
  });
  viewport.addEventListener('wheel', event => {
    if (!(event.ctrlKey || event.metaKey) || !event.deltaY) return;
    event.preventDefault();
    stepZoom(event.deltaY < 0, event);
  }, {passive:false});
  find('close').addEventListener('click', () => dialog.close());
  find('prev').addEventListener('click', () => step(-1));
  find('next').addEventListener('click', () => step(1));
  retry.addEventListener('click', () => showImage(original.href));
  zoom.addEventListener('click', () => toggleZoom());
  full.addEventListener('click', event => toggleZoom(event));
  dialog.addEventListener('click', event => {
    if (event.target === dialog || event.target === viewport) dialog.close();
  });
  // Preserve page scrolling and native pinch zoom. While enlarged, touch pans natively.
  function gestures(surface, move) {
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
      if (drag.pan) {
        dialog.classList.remove('is-dragging');
      } else if (Math.abs(dx) > 40 && Math.abs(dx) > Math.abs(dy) * 1.5) {
        suppressClick = true;
        move(dx < 0 ? 1 : -1);
      } else if (surface === viewport && dy > 80 && dy > Math.abs(dx) * 1.5) {
        suppressClick = true;
        dialog.close();
      }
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
  gestures(viewport, step);

  // The product stage owns its selection, even when a separate description album opens.
  for (const gallery of document.querySelectorAll('[data-module-gallery]')) {
    const open = gallery.querySelector('[data-gallery-open]');
    if (!open) continue;
    const frames = [...gallery.querySelectorAll('[data-gallery-item]')];
    const stage = gallery.querySelector('[data-gallery-image]');
    const caption = gallery.querySelector('[data-gallery-caption]');
    let selected = 0;

    function preview() {
      const frame = frames[selected];
      if (!frame) return;
      if (frame.dataset.stageSrcset) {
        if (stage.srcset !== frame.dataset.stageSrcset) stage.srcset = frame.dataset.stageSrcset;
      } else stage.removeAttribute('srcset');
      if (stage.getAttribute('src') !== frame.dataset.preview) stage.src = frame.dataset.preview;
      stage.alt = frame.dataset.caption;
      reveal(frame);
    }

    function change(index) {
      frames[selected]?.removeAttribute('aria-current');
      selected = index;
      const frame = frames[selected];
      if (!frame) return;
      frame.setAttribute('aria-current', 'true');
      // Escape restores focus before close. Update the name and destination now,
      // but defer downloading the new stage image until the viewer closes.
      open.href = frame.href;
      if (caption.textContent !== frame.dataset.caption) caption.textContent = frame.dataset.caption;
    }

    function display() {
      const items = frames.length ? frames.map(frame => {
        const thumb = frame.querySelector('img');
        return {url:frame.href, caption:frame.dataset.caption, thumbnail:thumb.currentSrc || thumb.src};
      }) : [{url:open.href, caption:caption.textContent}];
      show({items, trigger:open, change, finish:preview}, selected);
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
      change(selected < frames.length ? selected : 0);
      if (dialog.open && album?.trigger === open) display();
      else preview();
      if (open.hidden) frames[selected].removeAttribute('aria-current');
    });

    gallery.addEventListener('click', event => {
      if (event.defaultPrevented || modified(event)) return;
      const frame = event.target.closest('[data-gallery-item]');
      if (frame) {
        event.preventDefault();
        change(frames.indexOf(frame));
        preview();
      } else if (open.contains(event.target)) {
        event.preventDefault();
        display();
      }
    });
    gallery.addEventListener('keydown', event => {
      const onThumb = event.target.matches('[data-gallery-item]');
      if (!onThumb && event.target !== open) return;
      navigate(event, onThumb ? frames.indexOf(event.target) : selected, frames.length, index => {
        change(index);
        preview();
        if (onThumb) frames[selected].focus({preventScroll: true});
      });
    });
    gestures(open, direction => {
      if (frames.length < 2) return;
      change((selected + direction + frames.length) % frames.length);
      preview();
    });
  }
  // Only public reading areas opt in. Each forum reply remains its own album.
  const scope = '[data-gallery-content]';
  const MIN_DIMENSION = 120;
  const marked = new WeakMap();

  function imageURL(raw) {
    if (!raw || /[\\\u0000-\u001f\u007f]/.test(raw) || raw.trim().startsWith('//')) return null;
    let url;
    try { url = new URL(raw, document.baseURI); } catch { return null; }
    if (url.username || url.password) return null;
    if (url.protocol !== 'https:' && !(url.protocol === 'http:' && url.origin === location.origin)) return null;
    return url;
  }

  function readImage(img) {
    const group = img.closest(scope);
    if (!group || img.closest('[data-no-zoom], button, [contenteditable], [download], .profile-thumb, .profile-icon, .forum-avatar')) return;
    // A whole product tab may be hidden on initial load. Only exclude hidden
    // decorations inside this album so the tab works when opened later.
    const hidden = img.closest('[hidden], [aria-hidden=true]');
    if (hidden && group.contains(hidden)) return;
    const width = img.naturalWidth || Number(img.getAttribute('width'));
    const height = img.naturalHeight || Number(img.getAttribute('height'));
    if ((width && width < MIN_DIMENSION) || (height && height < MIN_DIMENSION)) return;
    const src = imageURL(img.currentSrc || img.getAttribute('src'));
    if (!src || /\.svgz?$/i.test(src.pathname)) return;
    const link = img.closest('a[href]');
    const url = link ? imageURL(link.getAttribute('href')) : src;
    if (!url || (link && !group.contains(link))) return;
    // A linked preview cannot introduce an unrelated remote image request.
    if (url.origin !== location.origin && url.origin !== src.origin) return;
    // Match only the pathname. A page URL mentioning a screenshot in its query is still a page.
    if (url.href !== src.href && !/\.(?:avif|png|jpe?g|gif|webp)$/i.test(url.pathname)) return;
    const caption = img.closest('figure')?.querySelector('figcaption')?.textContent.trim()
      || img.alt.trim() || img.title.trim();
    return {img, url:url.href, thumbnail:src.href, caption, trigger:link || img};
  }

  function mark(img) {
    const item = readImage(img);
    const previous = marked.get(img);
    if (previous && (!item || previous.trigger !== item.trigger)) {
      for (const [name, value] of previous.attrs) {
        if (value === null) previous.trigger.removeAttribute(name);
        else previous.trigger.setAttribute(name, value);
      }
      marked.delete(img);
      img.removeAttribute('data-zoomable');
    }
    if (!item) return;
    const {trigger, caption} = item;
    if (!marked.has(img)) {
      const names = trigger === img ? ['tabindex', 'role', 'aria-label', 'aria-haspopup'] : ['aria-haspopup'];
      marked.set(img, {trigger, attrs:names.map(name => [name, trigger.getAttribute(name)])});
      trigger.setAttribute('aria-haspopup', 'dialog');
      img.dataset.zoomable = '';
    }
    if (trigger === img) {
      img.tabIndex = 0;
      img.setAttribute('role', 'button');
      img.setAttribute('aria-label', caption ? caption + ' · ' + enlarge : enlarge);
    }
  }

  function enhance(root) {
    if (!root?.isConnected) root = document;
    if (root instanceof HTMLImageElement && root.closest(scope)) mark(root);
    for (const img of root.querySelectorAll(scope + ' img')) mark(img);
  }

  function openContent(event, img) {
    if (!img || event.defaultPrevented || modified(event) || dialog.open) return;
    const group = img.closest(scope);
    if (!group) return;
    const items = [];
    let index = -1;
    for (const candidate of group.querySelectorAll('img')) {
      if (candidate.closest(scope) !== group) continue;
      const item = readImage(candidate);
      if (!item) continue;
      if (candidate === img) index = items.length;
      items.push(item);
    }
    if (index < 0) return;
    event.preventDefault();
    const {trigger} = items[index];
    const next = {items, trigger};
    const messages = group.closest('#chat-messages');
    if (messages) {
      // The chat rebuilds rows on new messages. Keep the same attachment only while
      // still present; a moderator hiding it must also dismiss the open viewer.
      const id = group.closest('[data-message-id]')?.dataset.messageId;
      next.watch = new MutationObserver(() => {
        if (next.trigger.isConnected || !dialog.open) return;
        const row = Array.from(messages.children).find(row => row.dataset.messageId === id);
        const replacement = row?.querySelector('a[data-gallery-content]');
        if (replacement?.href === items[index].url) next.trigger = replacement;
        else dialog.close();
      });
      next.watch.observe(messages, {childList:true});
    }
    show(next, index);
  }

  // Capture lazy loads, including images appended by chat and HTMX after the first paint.
  document.addEventListener('load', event => {
    if (event.target instanceof HTMLImageElement && event.target.closest(scope)) mark(event.target);
  }, true);
  document.addEventListener('click', event => {
    if (!(event.target instanceof Element)) return;
    const target = event.target;
    if (target instanceof HTMLImageElement) openContent(event, target);
    else if (target.matches('a[href]') && target.closest(scope)) openContent(event, target.querySelector('img:only-child'));
  });
  document.addEventListener('keydown', event => {
    if (event.key !== 'Enter' && event.key !== ' ') return;
    const target = event.target;
    if (target instanceof HTMLImageElement && !target.closest('a[href]')) openContent(event, target);
    else if (target.matches('a[href]') && target.closest(scope)) openContent(event, target.querySelector('img:only-child'));
  });
  function refresh(root) {
    if (dialog.open && album && (!album.trigger.isConnected ||
        album.items.some(item => item.img && (!item.img.isConnected || readImage(item.img)?.url !== item.url)))) {
      dialog.close();
    }
    enhance(root);
  }
  document.addEventListener('htmx:after:swap', event => refresh(event.detail?.target));
  document.addEventListener('htmx:history:restore', () => refresh(document));
  window.addEventListener('pageshow', event => { if (event.persisted) refresh(document); });
  enhance(document);
})();
