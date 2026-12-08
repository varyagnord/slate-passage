const FORMATS = ['audio/webm;codecs=opus', 'audio/ogg;codecs=opus', 'audio/mp4'];
const HOLD_MS = 300;
const MAX_MS = 59_800;

function recorderFor(stream) {
  for (const mimeType of FORMATS) {
    if (MediaRecorder.isTypeSupported?.(mimeType)) {
      try { return new MediaRecorder(stream, {mimeType}); } catch {}
    }
  }
  return new MediaRecorder(stream);
}

async function recordingType(blob) {
  const view = new Uint8Array(await blob.slice(0, 12).arrayBuffer());
  const tag = start => String.fromCharCode(...view.slice(start, start + 4));
  if (tag(0) === '\x1A\x45\xDF\xA3') return 'audio/webm';
  if (tag(0) === 'OggS') return 'audio/ogg';
  if (tag(4) === 'ftyp') return 'audio/mp4';
  return '';
}

export function mountVoiceComposer(form, submit) {
  const find = name => form.querySelector('[data-composer-' + name + ']');
  const input = find('input');
  const frame = form.querySelector('.voice-composer-frame');
  const mic = find('mic');
  const send = find('send');
  const cancel = find('cancel');
  const busy = find('busy');
  const clock = find('clock');
  const wave = find('wave');
  const messages = form.dataset;
  const canRecord = Boolean(mic && navigator.mediaDevices?.getUserMedia && window.MediaRecorder);
  let current;
  let request;
  let press;
  let suppressClick = false;
  let phase = 'idle';

  function grow() {
    input.style.height = 'auto';
    input.style.height = (input.value ? Math.min(input.scrollHeight, 120) : 44) + 'px';
    send.disabled = !input.value.trim() || phase !== 'idle';
  }

  function state(next, message = '') {
    if (phase === 'idle' && next !== 'idle') frame.style.minBlockSize = frame.getBoundingClientRect().height + 'px';
    phase = next;
    form.dataset.state = next;
    const idle = next === 'idle';
    const recording = next === 'recording';
    input.hidden = send.hidden = !idle;
    busy.hidden = idle;
    wave.hidden = clock.hidden = !recording;
    if (mic) {
      // Keep the pointer target mounted while a hold is waiting for browser permission.
      mic.hidden = !canRecord || (!idle && !recording && next !== 'permission');
      mic.setAttribute('aria-disabled', String(next === 'permission'));
      find('icon-mic').hidden = recording;
      find('icon-confirm').hidden = !recording;
      const label = recording ? mic.dataset.stop : mic.dataset.start;
      mic.setAttribute('aria-label', label);
      mic.title = label;
    }
    find('message').textContent = message;
    find('live').textContent = message;
    const feedback = find('feedback');
    feedback.textContent = idle ? message : '';
    feedback.hidden = !feedback.textContent;
    if (idle) {
      frame.style.removeProperty('min-block-size');
      grow();
    }
  }

  function focusMic() {
    if (canRecord) mic.focus();
  }

  async function sendValue(body, type) {
    const controller = new AbortController();
    request = controller;
    const voice = type !== 'application/json';
    state('sending', voice ? messages.processing : messages.sending);
    cancel.focus();
    try {
      await submit(body, type, controller.signal, {
        setDraft(text, insert = false) {
          if (!insert) return;
          const start = input.selectionStart;
          const end = input.selectionEnd;
          const before = input.value.slice(0, start);
          const after = input.value.slice(end);
          const prefix = before && /\S$/.test(before) ? ' ' : '';
          const suffix = after && /^\S/.test(after) ? ' ' : '';
          const room = input.maxLength - before.length - after.length - prefix.length - suffix.length;
          if (room > 0) input.setRangeText(prefix + text.slice(0, room) + suffix, start, end, 'end');
        },
        setMessage(text) { find('message').textContent = text; },
      });
    } finally {
      if (request === controller) {
        request = undefined;
        const restoreFocus = form.contains(document.activeElement);
        state('idle');
        if (restoreFocus) input.focus();
      }
    }
  }

  function release(session) {
    clearInterval(session.clock);
    clearTimeout(session.deadline);
    cancelAnimationFrame(session.animation);
    session.resizeObserver?.disconnect();
    session.stream?.getTracks().forEach(track => track.stop());
    if (session.audio?.state !== 'closed') session.audio?.close().catch(() => {});
  }

  function stop(session, discard = false) {
    if (discard) current = undefined;
    if (session.recorder && session.recorder.state !== 'inactive') session.recorder.stop();
    release(session);
  }

  function abort(showMessage) {
    clearTimeout(press?.timer);
    press = undefined;
    if (current) stop(current, true);
    if (request) {
      request.abort();
      return;
    }
    state('idle', showMessage ? messages.cancelled : '');
    if (showMessage) focusMic();
  }

  function startMeter(session) {
    const canvas = find('wave-canvas');
    if (!canvas) return;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;

    const BAR_WIDTH = 3;
    const BAR_GAP = 3;
    const STEP = BAR_WIDTH + BAR_GAP;
    const HEIGHT = 28;
    const accentColor = getComputedStyle(wave).color || '#1d4ed8';
    const history = [];
    let capacity = 64;

    const render = () => {
      const cssWidth = Math.max(96, Math.floor(wave.clientWidth));
      const dpr = Math.min(2, window.devicePixelRatio || 1);
      if (canvas.width !== Math.round(cssWidth * dpr) || canvas.height !== Math.round(HEIGHT * dpr)) {
        canvas.width = Math.round(cssWidth * dpr);
        canvas.height = Math.round(HEIGHT * dpr);
      }
      capacity = Math.max(16, Math.min(180, Math.floor(cssWidth / STEP)));
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.clearRect(0, 0, cssWidth, HEIGHT);

      const totalWidth = capacity * STEP - BAR_GAP;
      const startX = Math.max(0, Math.floor((cssWidth - totalWidth) / 2));
      const centerY = HEIGHT / 2;
      const maxBarH = HEIGHT - 4;

      for (let i = 0; i < capacity; i++) {
        const idx = history.length - capacity + i;
        const level = idx >= 0 ? history[idx] : null;
        const x = startX + i * STEP;
        if (level === null) {
          ctx.globalAlpha = 0.16;
          ctx.fillStyle = accentColor;
          ctx.beginPath();
          ctx.roundRect(x, centerY - 1.5, BAR_WIDTH, 3, 1.5);
          ctx.fill();
          continue;
        }
        const barH = Math.max(4, Math.round(level * maxBarH));
        ctx.globalAlpha = level > 0.24 ? 1 : 0.42;
        ctx.fillStyle = accentColor;
        ctx.beginPath();
        ctx.roundRect(x, centerY - barH / 2, BAR_WIDTH, barH, BAR_WIDTH / 2);
        ctx.fill();
      }
      ctx.globalAlpha = 1;
    };

    render();
    if (typeof ResizeObserver !== 'undefined') {
      session.resizeObserver = new ResizeObserver(render);
      session.resizeObserver.observe(wave);
    }

    if (matchMedia('(prefers-reduced-motion: reduce)').matches) return;
    if (!session.audio) return;
    try {
      const analyser = session.audio.createAnalyser();
      analyser.fftSize = 512;
      session.audio.createMediaStreamSource(session.stream).connect(analyser);
      const samples = new Float32Array(analyser.fftSize);
      let last = 0;
      const draw = now => {
        session.animation = requestAnimationFrame(draw);
        if (now - last < 64) return;
        last = now;
        analyser.getFloatTimeDomainData(samples);
        let power = 0;
        for (let j = 0; j < samples.length; j++) power += samples[j] * samples[j];
        const rms = Math.sqrt(power / samples.length);
        const level = Math.max(0.08, Math.min(1, Math.pow(Math.min(1, rms * 5.2), 0.72)));
        history.push(level);
        if (history.length > 200) history.shift();
        render();
      };
      session.animation = requestAnimationFrame(draw);
    } catch {}
  }

  async function start(held = false) {
    if (phase !== 'idle') return;
    const session = {held};
    current = session;
    state('permission', messages.opening);
    try {
      const Audio = window.AudioContext || window.webkitAudioContext;
      if (Audio && !matchMedia('(prefers-reduced-motion: reduce)').matches) {
        try {
          session.audio = new Audio();
          session.audio.resume().catch(() => {});
        } catch {}
      }
      session.stream = await navigator.mediaDevices.getUserMedia({audio: true});
      if (current !== session) {
        release(session);
        return;
      }
      const recorder = recorderFor(session.stream);
      session.recorder = recorder;
      const chunks = [];
      recorder.ondataavailable = ({data}) => { if (data.size) chunks.push(data); };
      recorder.onstop = async () => {
        release(session);
        if (current !== session) return;
        const blob = new Blob(chunks);
        const type = blob.size ? await recordingType(blob).catch(() => '') : '';
        if (current !== session) return;
        current = undefined;
        if (!type) {
          state('idle', messages.empty);
          focusMic();
          return;
        }
        await sendValue(blob, type);
      };
      recorder.onerror = () => {
        if (current !== session) return;
        stop(session, true);
        state('idle', messages.noMic);
        focusMic();
      };
      recorder.start(250);
      const started = performance.now();
      const tick = () => {
        const seconds = Math.min(60, Math.floor((performance.now() - started) / 1000));
        clock.textContent = Math.floor(seconds / 60) + ':' + String(seconds % 60).padStart(2, '0');
      };
      state('recording', messages.recordingLabel);
      if (!held) focusMic();
      tick();
      startMeter(session);
      session.clock = setInterval(tick, 250);
      session.deadline = setTimeout(() => stop(session), MAX_MS);
    } catch (error) {
      if (current !== session) return;
      stop(session, true);
      state('idle', error.name === 'NotAllowedError' ? messages.denied : messages.noMic);
      focusMic();
    }
  }

  form.addEventListener('submit', event => {
    event.preventDefault();
    const text = input.value.trim();
    if (phase === 'idle' && text) sendValue(JSON.stringify({question: text}), 'application/json');
  });
  form.addEventListener('keydown', event => {
    if (event.key === 'Escape' && (phase !== 'idle' || press)) {
      event.preventDefault();
      event.stopPropagation();
      abort(true);
    }
    if (event.isComposing || event.key !== 'Enter' || event.shiftKey) return;
    if (phase === 'recording' && event.target === mic) {
      event.preventDefault();
      if (current) stop(current);
    } else if (phase === 'idle' && event.target === input) {
      event.preventDefault();
      if (!send.disabled) form.requestSubmit();
    }
  });
  cancel.addEventListener('click', () => abort(true));
  input.addEventListener('input', grow);
  window.addEventListener('resize', grow);
  window.addEventListener('pagehide', () => abort(false));
  if (canRecord) {
    mic.addEventListener('pointerdown', event => {
      if (event.button !== 0 || !event.isPrimary || phase !== 'idle') return;
      suppressClick = false;
      const pending = {id: event.pointerId, held: false};
      press = pending;
      mic.setPointerCapture(event.pointerId);
      pending.timer = setTimeout(() => {
        if (press !== pending) return;
        pending.held = true;
        start(true);
      }, HOLD_MS);
    });
    function settlePress(event, discarded) {
      if (press?.id !== event.pointerId) return;
      const held = press.held;
      clearTimeout(press.timer);
      press = undefined;
      if (!held) return;
      suppressClick = true;
      if (current?.held && !discarded && phase === 'recording') stop(current);
      else if (current?.held) abort(true);
    }
    mic.addEventListener('pointerup', event => settlePress(event, false));
    mic.addEventListener('pointercancel', event => settlePress(event, true));
    mic.addEventListener('lostpointercapture', event => settlePress(event, true));
    mic.addEventListener('click', event => {
      if (suppressClick && event.detail) {
        suppressClick = false;
        return;
      }
      if (phase === 'idle') start();
      else if (phase === 'recording' && current) stop(current);
    });
  }
  state('idle');
}
