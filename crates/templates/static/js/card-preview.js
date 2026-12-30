const hover = matchMedia('(hover: hover) and (pointer: fine) and (prefers-reduced-motion: no-preference)');
const enabled = () => hover.matches && !navigator.connection?.saveData && !document.hidden;
const bound = new WeakSet();
let stopActive;
let parked;

function mount(picture) {
  if (bound.has(picture)) return;
  bound.add(picture);
  const card = picture.closest('[data-card-preview]');
  const video = picture.querySelector('[data-card-video]');
  const animation = picture.querySelector('[data-card-animation]');
  const screenshots = [...picture.querySelectorAll('[data-card-frame]')].map(node => ({
    url: node.dataset.cardFrame, srcset: node.dataset.cardSrcset, crop: node.dataset.crop
  }));
  const slots = [null, ...screenshots];
  if (animation) slots.splice(1, 0, {url:animation.dataset.cardAnimation, duration:Number(animation.dataset.duration)});
  slots.length = Math.min(slots.length, video ? 4 : 5);
  if (video) slots.push(video);
  if (slots.length === 1) return;
  const open = card.querySelector('[data-card-open]');
  const stage = video?.querySelector('[data-player-stage]');
  const indicator = document.createElement('span');
  indicator.className = 'card-preview-indicator';
  indicator.setAttribute('aria-hidden', 'true');
  slots.forEach(slot => {
    const part = document.createElement('i');
    if (video && slot === video) part.className = 'video';
    indicator.append(part);
  });
  picture.append(indicator);
  const cache = new Map();
  let selected = -1;
  let generation = 0;
  let timer, deadline, layer, player;
  let expiry;
  let ready = false;
  let listening = false;
  let engaged = false;
  function videoOpen() {
    return video && !video.hidden && !video.hasAttribute('data-preparing');
  }
  function mark(index) {
    [...indicator.children].forEach((part, i) => part.classList.toggle('active', i === index));
  }
  function stopPlayer() {
    clearTimeout(expiry);
    if (parked === reset) parked = undefined;
    if (stopActive === reset) stopActive = undefined;
    clearTimeout(deadline);
    ready = false;
    player?.remove();
    player = undefined;
    engaged = false;
    if (video) {
      video.hidden = true;
      video.inert = true;
      delete video.dataset.preparing;
    }
    stage?.replaceChildren();
    window.removeEventListener('message', onMessage);
  }
  function unavailable() {
    if (!videoOpen()) {
      stopPlayer();
      return;
    }
    clearTimeout(deadline);
    player?.remove();
    player = undefined;
    const message = document.createElement('span');
    message.className = 'card-movie-error';
    message.textContent = video.dataset.unavailable;
    stage.replaceChildren(message);
  }
  function playIfRequested() {
    if (ready && videoOpen() && video.dataset.mode === 'auto' && enabled()) {
      const origin = new URL(player.src).origin;
      for (const type of ['player:mute', 'player:play']) player.contentWindow.postMessage(JSON.stringify({type,data:{}}), origin);
    }
  }
  function onMessage(event) {
    if (!player || event.source !== player.contentWindow || event.origin !== new URL(player.src).origin) return;
    let message = event.data;
    if (typeof message === 'string') { try { message = JSON.parse(message); } catch { return; } }
    if (message?.type === 'player:ready') {
      clearTimeout(deadline);
      ready = true;
      if (parked === reset) pausePlayer();
      else playIfRequested();
    } else if (message?.type === 'player:playStart' || (message?.type === 'player:changeState' && message.data?.state === 'playing')) {
      engaged = videoOpen();
      if (parked === reset) pausePlayer();
    } else if (message?.type === 'player:error') unavailable();
  }
  function pausePlayer() {
    if (ready) player.contentWindow.postMessage(JSON.stringify({type:'player:pause',data:{}}),new URL(player.src).origin);
  }
  function createPlayer() {
    stage.style.setProperty('--video-ratio', video.dataset.ratio);
    if (video.hidden) {
      video.inert = true;
      video.dataset.preparing = '';
      video.hidden = false;
    }
    const poster = new Image();
    if (video.dataset.poster) {
      poster.alt = '';
      poster.className = 'card-movie-poster';
      poster.referrerPolicy = 'no-referrer';
      poster.src = video.dataset.poster;
      stage.replaceChildren(poster);
      poster.decode().catch(() => { poster.remove(); });
    }
    player = document.createElement('iframe');
    player.className = 'native-video-frame';
    player.title = open.textContent.trim();
    player.allow = 'autoplay; fullscreen; picture-in-picture; encrypted-media';
    player.allowFullscreen = true;
    player.referrerPolicy = 'strict-origin-when-cross-origin';
    player.src = video.dataset.cardVideo;
    player.onerror = event => { if (event.currentTarget === player) unavailable(); };
    window.addEventListener('message', onMessage);
    stage.append(player);
    if (video.hasAttribute('data-rutube')) deadline = setTimeout(unavailable, 20000);
  }
  // The screenshot hover has already passed the intent delay. Start both requests
  // before awaiting its image, keeping the native player at its final dimensions.
  function preparePlayer() {
    if (!video || player || (stopActive && stopActive !== parked) || /^(slow-)?2g$/.test(navigator.connection?.effectiveType)) return;
    parked?.();
    stopActive = reset;
    createPlayer();
  }
  function startPlayer(explicit) {
    if (videoOpen()) return;
    if (stopActive && stopActive !== reset) stopActive();
    stopActive = reset;
    parked = undefined;
    clearTimeout(expiry);
    generation++;
    clearTimeout(timer);
    layer?.remove();
    layer = undefined;
    mark(slots.length - 1);
    video.hidden = false;
    video.inert = false;
    delete video.dataset.preparing;
    engaged = explicit;
    if (!player) createPlayer();
    else playIfRequested();
    if (explicit) {
      picture.scrollIntoView({block:'nearest'});
      player.focus({preventScroll:true});
    }
  }
  if (video) {
    open.addEventListener('click', event => {
      if (event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
      event.preventDefault();
      startPlayer(true);
    });
    video.querySelector('[data-card-close]').addEventListener('click', () => {
      reset(true);
      if (enabled() && picture.matches(':hover')) {
        listening = true;
        observer.observe(picture);
      }
      open.focus({preventScroll:true});
    });
  }
  async function load(frame) {
    if (cache.has(frame.url)) return cache.get(frame.url);
    const image = new Image();
    image.alt = '';
    image.decoding = 'async';
    if (frame.srcset) image.srcset = frame.srcset;
    image.src = frame.url;
    let node = image;
    await image.decode();
    if (frame.crop) {
      const [x,y,w,h] = JSON.parse(frame.crop);
      if (w > 0 && h > 0) {
        const canvas = document.createElement('canvas');
        const width = image.naturalWidth * w / 100, height = image.naturalHeight * h / 100;
        canvas.width = Math.max(1, Math.round(width));
        canvas.height = Math.max(1, Math.round(height));
        canvas.getContext('2d').drawImage(image, image.naturalWidth*x/100, image.naturalHeight*y/100, width, height, 0, 0, canvas.width, canvas.height);
        node = canvas;
      }
    }
    node.className = 'card-preview-frame';
    if (!frame.duration) cache.set(frame.url, node);
    return node;
  }
  async function show(index, request) {
    const frame = slots[index];
    if (request !== generation || !enabled() || !picture.isConnected) return;
    card.dataset.previewActive = '';
    if (!frame || frame === video) {
      layer?.remove();
      layer = undefined;
      mark(index);
      if (frame && frame === video) {
        startPlayer(false);
      }
      return;
    }
    if (!frame.duration) preparePlayer();
    try {
      const node = await load(frame);
      if (request !== generation || !enabled() || !picture.isConnected) return;
      layer?.remove();
      layer = node;
      node.classList.remove('visible');
      picture.append(node);
      requestAnimationFrame(() => { if (node === layer) node.classList.add('visible'); });
      mark(index);
      if (frame.duration) timer = setTimeout(() => show(0, request), frame.duration);
    } catch { /* Keep the last successfully displayed frame. */ }
  }
  function select(event) {
    if (!listening || videoOpen() || event.pointerType !== 'mouse') return;
    const rect = picture.getBoundingClientRect();
    const index = slots.length === 2 && !video ? 1 :
      Math.max(0, Math.min(slots.length-1, Math.floor((event.clientX - rect.left) / rect.width * slots.length)));
    if (selected === index) return;
    const delay = video && slots[index] === video ? (player ? 100 : 500) : selected === -1 ? 100 : 75;
    selected = index;
    const request = ++generation;
    clearTimeout(timer);
    timer = setTimeout(() => show(index, request), delay);
  }
  picture.addEventListener('miro:frames', ({detail:items}) => {
    reset();
    slots.splice(1, slots.length - 1, ...items.slice(1, video ? 4 : 5).map(f => ({
      url:f.stage, srcset:f.srcset, crop:'contain'
    })));
    if (video) slots.push(video);
    indicator.replaceChildren(...slots.map(() => document.createElement('i')));
    mark(0);
  });
  function reset(keep = false) {
    generation++;
    listening = false;
    selected = -1;
    clearTimeout(timer);
    if (keep && player && video.hasAttribute('data-rutube') && (videoOpen() || parked === reset)) {
      if (parked !== reset) {
        parked = reset;
        pausePlayer();
        expiry = setTimeout(stopPlayer, 120_000);
      }
      engaged = false;
    } else {
      stopPlayer();
    }
    layer?.remove();
    layer = undefined;
    if (video) video.hidden = true;
    delete card.dataset.previewActive;
    mark(0);
    observer.unobserve(picture);
  }
  picture.addEventListener('pointerenter', event => {
    if (!enabled() || event.pointerType !== 'mouse') return;
    if (videoOpen()) return;
    listening = true;
    observer.observe(picture);
    select(event);
  });
  picture.addEventListener('pointermove', select);
  picture.addEventListener('pointerleave', event => {
    if (player && videoOpen() && (engaged || document.activeElement === player)) return;
    const rect = picture.getBoundingClientRect();
    if (player && videoOpen() && event.clientX >= rect.left && event.clientX < rect.right && event.clientY >= rect.top && event.clientY < rect.bottom) return;
    reset(true);
  });
  picture.addEventListener('pointercancel', () => { if (!engaged && (!player || document.activeElement !== player)) reset(); });
}
const observer = new IntersectionObserver(entries => {
  for (const entry of entries) if (!entry.isIntersecting) entry.target.dispatchEvent(new Event('pointercancel'));
});
function init() {
  document.querySelectorAll('[data-card-preview] [data-card-picture]').forEach(mount);
}
init();
document.addEventListener('htmx:before:swap', event => { if (event.detail?.target?.querySelector('[data-card-preview]')) stopActive?.(); });
document.addEventListener('htmx:after:swap', init);
document.addEventListener('htmx:history:restore', init);
window.addEventListener('pagehide', () => stopActive?.());
document.addEventListener('visibilitychange', () => { if (document.hidden) stopActive?.(); });
hover.addEventListener('change', () => stopActive?.());
navigator.connection?.addEventListener('change', () => { if (!enabled()) stopActive?.(); });
