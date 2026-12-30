// A product can show the same film in three places. Only the selected stage owns a player.
const reviews = [...document.querySelectorAll('[data-video-review]')];
const gallery = document.querySelector('[data-module-gallery]');
const movie = gallery?.querySelector('[data-gallery-movie]');
const photo = gallery?.querySelector('[data-gallery-photo], [data-gallery-intro]');
let active;

function stop(failed = false) {
  if (!active) return;
  const {iframe, timer, expiry: previousExpiry, stage, opener, review} = active;
  active = undefined;
  clearTimeout(timer);
  clearTimeout(previousExpiry);
  iframe.remove();
  if (opener) opener.hidden = false;
  if (stage.hasAttribute('data-gallery-player')) {
    if (failed) {
      stage.replaceChildren(review.querySelector('[data-video-open]').cloneNode(true));
      stage.firstElementChild.hidden = false;
      stage.firstElementChild.dataset.retry = review.id;
    } else {
      movie.hidden = true;
      if (photo) photo.hidden = false;
      restorePhotoSelection();
    }
  }
  const status = stage.parentElement.querySelector('[data-video-status]');
  if (status) status.hidden = !failed;
}
function restorePhotoSelection() {
  const source = gallery?.querySelector('[data-gallery-open]')?.href;
  gallery?.querySelectorAll('[data-gallery-item], [data-gallery-video]').forEach(item => {
    item.setAttribute('aria-current', String(item.hasAttribute('data-gallery-item') && item.href === source));
  });
}
function mount(review, stage, opener, play) {
  if (active?.stage === stage && active.review === review) return;
  stop();
  const url = new URL(review.dataset.embed);
  if (play && !review.hasAttribute('data-rutube')) url.searchParams.set('autoplay','1');
  const iframe = document.createElement('iframe');
  iframe.title = review.querySelector('h1, h2')?.textContent.trim() || review.dataset.provider;
  iframe.className = 'native-video-frame';
  stage.style.setProperty('--video-ratio', review.dataset.ratio);
  iframe.referrerPolicy = 'strict-origin-when-cross-origin';
  iframe.allow = 'autoplay; fullscreen; picture-in-picture; encrypted-media';
  iframe.allowFullscreen = true;
  iframe.src = url.href;
  const timer = review.hasAttribute('data-rutube') ? setTimeout(() => stop(!active?.parked), 15000) : null;
  active = {iframe, timer, stage, opener, review, play};
  iframe.onerror = () => { if (iframe === active?.iframe) stop(!active.parked); };
  if (opener) opener.hidden = true;
  const status = stage.parentElement.querySelector('[data-video-status]');
  if (status) status.hidden = true;
  stage.append(iframe);
}

function showGallery(review) {
  if (!review || !movie) return;
  const stage = movie.querySelector('[data-gallery-player]');
  if (active?.stage === stage && active.review === review) {
    clearTimeout(active.expiry);
    active.parked = false;
  } else {
    stop();
    stage.replaceChildren();
    mount(review, stage, null, false);
  }
  if (photo) photo.hidden = true;
  movie.hidden = false;
  movie.querySelector('[data-gallery-video-title]').textContent = review.querySelector('h2').textContent;
  gallery.querySelectorAll('[data-gallery-video], [data-gallery-item]').forEach(item => {
    item.setAttribute('aria-current', String(item.dataset.galleryVideo === review.id));
  });
}

function pauseGallery() {
  if (!active?.stage.hasAttribute('data-gallery-player') || !active.review.hasAttribute('data-rutube')) {
    stop();
    return;
  }
  if (active.parked) return;
  active.parked = true;
  active.play = false;
  if (active.ready) pauseFrame(active.iframe);
  active.expiry = setTimeout(stop, 120_000);
}

function pauseFrame(frame) {
  frame.contentWindow.postMessage(JSON.stringify({type:'player:pause',data:{}}), new URL(frame.src).origin);
}

function showTab() {
  const review = document.getElementById(location.hash.slice(1));
  if (review?.matches('[data-video-review]')) mount(review, review.querySelector('[data-video-stage]'), review.querySelector('[data-video-open]'), false);
  else stop();
}

function hideBrokenPoster(image) {
  if (image.matches?.('.video-thumb img, [data-video-open] img') && image.complete && !image.naturalWidth) image.hidden = true;
}
document.addEventListener('error', event => hideBrokenPoster(event.target), true);
document.querySelectorAll('.video-thumb img, [data-video-open] img').forEach(hideBrokenPoster);

for (const link of document.querySelectorAll('#section-overview a[title="module-video"]')) {
  const review = reviews.find(item => item.dataset.original === link.href);
  if (!review) continue;
  const wrapper = document.createElement('span');
  wrapper.className = 'inline-video';
  wrapper.dataset.inlineReview = review.id;
  const stage = review.querySelector('[data-video-stage]').cloneNode(true);
  const caption = document.createElement('span');
  caption.textContent = review.querySelector('h2').textContent;
  const notice = review.querySelector('[data-video-status]').cloneNode(true);
  wrapper.append(stage,notice,caption);
  link.replaceWith(wrapper);
}

document.addEventListener('click', event => {
  if (event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
  const target = event.target;
  const thumb = target.closest('[data-gallery-video], [data-retry]');
  if (thumb) {
    event.preventDefault();
    showGallery(document.getElementById(thumb.dataset.galleryVideo || thumb.dataset.retry));
    return;
  }
  if (target.closest('[data-gallery-item]')) {
    pauseGallery();
    if (movie) movie.hidden = true;
    if (photo) photo.hidden = false;
    restorePhotoSelection();
    return;
  }
  const open = target.closest('[data-video-open]');
  if (open) {
    const review = open.closest('[data-video-review]') || document.getElementById(open.closest('[data-inline-review]')?.dataset.inlineReview);
    if (!review) return;
    event.preventDefault();
    mount(review, open.closest('[data-video-stage]'), open, true);
    active?.iframe.focus({preventScroll:true});
  }
  const tab = target.closest('[data-module-tab]');
  if (tab && tab.dataset.moduleTab !== 'videos') stop();
  if (tab?.dataset.moduleTab === 'videos' && tab.hash === location.hash) showTab();
});
window.addEventListener('message', event => {
  if (!active || event.source !== active.iframe.contentWindow || event.origin !== new URL(active.iframe.src).origin) return;
  let message = event.data;
  if (typeof message === 'string') { try { message = JSON.parse(message); } catch { return; } }
  if (message?.type === 'player:error') { stop(!active.parked); return; }
  if (active.parked && message?.type === 'player:changeState' && message.data?.state === 'playing') pauseFrame(active.iframe);
  if (message?.type === 'player:ready') {
    clearTimeout(active.timer);
    active.ready = true;
    if (active.parked) pauseFrame(active.iframe);
    else if (active.play) event.source.postMessage(JSON.stringify({type:'player:play',data:{}}), event.origin);
  }
});
window.addEventListener('hashchange', showTab);
window.addEventListener('pagehide', () => stop());
if (location.hash) showTab();
