const FORMATS = ['audio/webm;codecs=opus', 'audio/ogg;codecs=opus', 'audio/mp4'];
const HOLD_MS = 300;
const MAX_MS = 59_800;
const TARGET_RATE = 24_000;
const CHUNK_SAMPLES = 3840; // ~160ms at 24 kHz mono PCM16 LE (7,680 bytes)

const PCM_WORKLET_CODE = `
class PcmStreamProcessor extends AudioWorkletProcessor {
  process(inputs) {
    const channel = inputs[0]?.[0];
    if (channel && channel.length) {
      this.port.postMessage(channel.slice(0));
    }
    return true;
  }
}
registerProcessor('miro-pcm-stream', PcmStreamProcessor);
`;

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

function downsampleToInt16(input, inputRate, targetRate) {
  if (!input.length) return new Int16Array(0);
  if (inputRate === targetRate) {
    const out = new Int16Array(input.length);
    for (let i = 0; i < input.length; i++) {
      const s = Math.max(-1, Math.min(1, input[i]));
      out[i] = s < 0 ? s * 0x8000 : s * 0x7fff;
    }
    return out;
  }
  const ratio = inputRate / targetRate;
  const length = Math.max(1, Math.floor(input.length / ratio));
  const out = new Int16Array(length);
  for (let i = 0; i < length; i++) {
    const pos = i * ratio;
    const idx = Math.floor(pos);
    const frac = pos - idx;
    const a = input[idx] ?? 0;
    const b = input[Math.min(idx + 1, input.length - 1)] ?? a;
    const s = Math.max(-1, Math.min(1, a + (b - a) * frac));
    out[i] = s < 0 ? s * 0x8000 : s * 0x7fff;
  }
  return out;
}

function streamWsUrl(endpoint) {
  const url = new URL(endpoint, location.href);
  url.protocol = url.protocol === 'https:' ? 'wss:' : 'ws:';
  return url.href;
}

const mountedForms = new WeakMap();
const boundElements = new WeakSet();

export function mountVoiceComposer(form, submit, options = {}) {
  if (!form) return null;
  const existing = mountedForms.get(form);
  if (existing) {
    existing.update(submit, options);
    return existing;
  }

  let activeSubmit = submit;
  let activeOptions = options;
  const find = name => form.querySelector('[data-composer-' + name + ']');
  let input;
  let frame;
  let mic;
  let send;
  let cancel;
  let busy;
  let clock;
  let wave;
  let liveText;
  let messages = form.dataset;
  let canRecord = false;
  let canStream = false;
  let current;
  let request;
  let press;
  let suppressClick = false;
  let phase = 'idle';
  let lastMessage = '';
  let micObserver;
  let observedMic;
  let syncing = false;
  const lifecycle = new AbortController();

  function grow() {
    input.style.height = 'auto';
    input.style.height = (input.value ? Math.min(input.scrollHeight, 120) : 44) + 'px';
    send.disabled = !input.value.trim() || phase !== 'idle';
  }

  function insertDraft(text) {
    const start = input.selectionStart;
    const end = input.selectionEnd;
    const before = input.value.slice(0, start);
    const after = input.value.slice(end);
    const prefix = before && /\S$/.test(before) ? ' ' : '';
    const suffix = after && /^\S/.test(after) ? ' ' : '';
    const room = input.maxLength - before.length - after.length - prefix.length - suffix.length;
    if (room > 0) input.setRangeText(prefix + text.slice(0, room) + suffix, start, end, 'end');
    grow();
  }

  function renderLivePreview(text, active) {
    if (!liveText) return;
    if (!text) {
      liveText.textContent = '';
      liveText.hidden = true;
      return;
    }
    liveText.hidden = false;
    liveText.textContent = text;
    if (active) {
      const cursor = document.createElement('span');
      cursor.className = 'voice-stream-cursor';
      cursor.setAttribute('aria-hidden', 'true');
      liveText.append(cursor);
    }
  }

  function state(next, message = '') {
    syncing = true;
    try {
      if (phase === 'idle' && next !== 'idle' && frame) {
        frame.style.minBlockSize = frame.getBoundingClientRect().height + 'px';
      }
      phase = next;
      lastMessage = message;
      form.dataset.state = next;
      const idle = next === 'idle';
      const recording = next === 'recording';
      if (input) input.hidden = !idle;
      if (send) send.hidden = !idle;
      if (busy) busy.hidden = idle;
      if (wave) wave.hidden = !recording;
      if (clock) clock.hidden = !recording;
      if (idle) renderLivePreview('', false);
      if (mic) {
        // Keep the pointer target mounted while a hold is waiting for browser permission.
        mic.hidden = !canRecord || (!idle && !recording && next !== 'permission');
        mic.setAttribute('aria-disabled', String(next === 'permission'));
        const iconMic = find('icon-mic');
        const iconConfirm = find('icon-confirm');
        if (iconMic) iconMic.hidden = recording;
        if (iconConfirm) iconConfirm.hidden = !recording;
        const label = recording ? mic.dataset.stop : mic.dataset.start;
        if (label) {
          mic.setAttribute('aria-label', label);
          mic.title = label;
        }
      }
      const messageEl = find('message');
      const liveEl = find('live');
      if (messageEl) messageEl.textContent = message;
      if (liveEl) liveEl.textContent = message;
      const feedback = find('feedback');
      if (feedback) {
        feedback.textContent = idle ? message : '';
        feedback.hidden = !feedback.textContent;
      }
      if (idle) {
        frame?.style.removeProperty('min-block-size');
        if (input && send) grow();
      }
    } finally {
      syncing = false;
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
      await activeSubmit(body, type, controller.signal, {
        setDraft(text, insert = false) {
          if (insert) insertDraft(text);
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

  function releaseAudio(session) {
    clearInterval(session.clock);
    clearTimeout(session.deadline);
    cancelAnimationFrame(session.animation);
    session.resizeObserver?.disconnect();
    try { session.worklet?.disconnect(); } catch {}
    try { session.processor?.disconnect(); } catch {}
    try { session.sink?.disconnect(); } catch {}
    try { session.source?.disconnect(); } catch {}
    if (session.workletUrl) {
      URL.revokeObjectURL(session.workletUrl);
      session.workletUrl = undefined;
    }
    session.stream?.getTracks().forEach(track => track.stop());
    if (session.audio?.state !== 'closed') session.audio?.close().catch(() => {});
  }

  function release(session) {
    releaseAudio(session);
    if (session.ws && session.ws.readyState < WebSocket.CLOSING) {
      try { session.ws.close(); } catch {}
    }
  }

  function stop(session, discard = false) {
    if (discard) {
      current = undefined;
      if (session.ws && session.ws.readyState === WebSocket.OPEN) {
        try { session.ws.send(JSON.stringify({type: 'cancel'})); } catch {}
      }
      if (session.recorder && session.recorder.state !== 'inactive') session.recorder.stop();
      release(session);
      return;
    }
    if (session.streaming) {
      if (session.committed) return;
      session.committed = true;
      session.flushPcm?.();
      releaseAudio(session);
      state('sending', messages.processing);
      cancel.focus();
      if (session.ws && session.ws.readyState === WebSocket.OPEN) {
        try { session.ws.send(JSON.stringify({type: 'commit'})); } catch {}
      } else {
        session.finishStreaming?.('');
      }
      return;
    }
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
      const source = session.source || session.audio.createMediaStreamSource(session.stream);
      session.source = source;
      source.connect(analyser);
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

  function startRecorderFallback(session, held) {
    if (!window.MediaRecorder) {
      stop(session, true);
      state('idle', messages.noMic);
      focusMic();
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
    beginRecordingUi(session, held);
  }

  function beginRecordingUi(session, held) {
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
  }

  async function attachPcmCapture(session, onChunk) {
    const ctx = session.audio;
    const source = session.source || ctx.createMediaStreamSource(session.stream);
    session.source = source;
    const rate = ctx.sampleRate || 48_000;
    let pending = [];
    let pendingLen = 0;

    const pushFloat = floatChunk => {
      const int16 = downsampleToInt16(floatChunk, rate, TARGET_RATE);
      if (!int16.length) return;
      pending.push(int16);
      pendingLen += int16.length;
      if (pendingLen >= CHUNK_SAMPLES) flush();
    };

    const flush = () => {
      if (!pendingLen) return;
      const merged = new Int16Array(pendingLen);
      let offset = 0;
      for (const piece of pending) {
        merged.set(piece, offset);
        offset += piece.length;
      }
      pending = [];
      pendingLen = 0;
      onChunk(merged.buffer);
    };

    session.flushPcm = flush;

    if (ctx.audioWorklet && typeof Blob !== 'undefined') {
      try {
        const blob = new Blob([PCM_WORKLET_CODE], {type: 'application/javascript'});
        const url = URL.createObjectURL(blob);
        session.workletUrl = url;
        await ctx.audioWorklet.addModule(url);
        const node = new AudioWorkletNode(ctx, 'miro-pcm-stream');
        node.port.onmessage = event => {
          if (event.data instanceof Float32Array) pushFloat(event.data);
        };
        const sink = ctx.createGain();
        sink.gain.value = 0;
        source.connect(node);
        node.connect(sink);
        sink.connect(ctx.destination);
        session.worklet = node;
        session.sink = sink;
        return;
      } catch {
        if (session.workletUrl) {
          URL.revokeObjectURL(session.workletUrl);
          session.workletUrl = undefined;
        }
      }
    }

    // Fallback for browsers without AudioWorklet support.
    const processor = ctx.createScriptProcessor(4096, 1, 1);
    const sink = ctx.createGain();
    sink.gain.value = 0;
    processor.onaudioprocess = event => {
      pushFloat(event.inputBuffer.getChannelData(0));
    };
    source.connect(processor);
    processor.connect(sink);
    sink.connect(ctx.destination);
    session.processor = processor;
    session.sink = sink;
  }

  async function tryRealtimeStream(session, held) {
    return new Promise(resolve => {
      let settled = false;
      let partial = '';
      let doneHandled = false;
      const ws = new WebSocket(streamWsUrl(activeOptions.streamEndpoint));
      ws.binaryType = 'arraybuffer';
      session.ws = ws;

      const handshakeTimer = setTimeout(() => {
        if (!settled) {
          settled = true;
          try { ws.close(); } catch {}
          resolve(false);
        }
      }, 4500);

      const finishStreaming = async finalText => {
        if (doneHandled) return;
        doneHandled = true;
        const transcript = (finalText || partial).trim();
        release(session);
        if (current !== session) return;
        current = undefined;
        if (!transcript) {
          state('idle', messages.empty);
          focusMic();
          return;
        }
        if (activeOptions.dictate) {
          state('idle');
          insertDraft(transcript);
          activeOptions.onDictated?.(transcript);
          input.focus();
          return;
        }
        activeOptions.onInstantTranscript?.(transcript);
        await sendValue(JSON.stringify({question: transcript}), 'application/json');
      };

      session.finishStreaming = finishStreaming;

      ws.onmessage = async event => {
        if (current !== session) return;
        let msg;
        try { msg = JSON.parse(event.data); } catch { return; }
        if (msg.type === 'ready' && !settled) {
          settled = true;
          clearTimeout(handshakeTimer);
          session.streaming = true;
          try {
            await attachPcmCapture(session, buffer => {
              if (current === session && !session.committed && ws.readyState === WebSocket.OPEN) {
                ws.send(buffer);
              }
            });
            beginRecordingUi(session, held);
            resolve(true);
          } catch {
            session.streaming = false;
            try { ws.close(); } catch {}
            resolve(false);
          }
          return;
        }
        if (msg.type === 'delta' && typeof msg.delta === 'string') {
          partial += msg.delta;
          renderLivePreview(partial, !session.committed);
        } else if (msg.type === 'completed') {
          await finishStreaming(typeof msg.transcript === 'string' ? msg.transcript : partial);
        } else if (msg.type === 'error') {
          if (!settled) {
            settled = true;
            clearTimeout(handshakeTimer);
            try { ws.close(); } catch {}
            resolve(false);
          } else {
            doneHandled = true;
            release(session);
            if (current === session) {
              current = undefined;
              state('idle', msg.message || messages.noMic);
              focusMic();
            }
          }
        }
      };

      ws.onerror = () => {
        if (!settled) {
          settled = true;
          clearTimeout(handshakeTimer);
          resolve(false);
        }
      };

      ws.onclose = () => {
        clearTimeout(handshakeTimer);
        if (!settled) {
          settled = true;
          resolve(false);
          return;
        }
        if (current === session && !doneHandled) {
          void finishStreaming(partial);
        }
      };
    });
  }

  async function start(held = false) {
    if (phase !== 'idle') return;
    const session = {held};
    current = session;
    state('permission', messages.opening);
    try {
      const Audio = window.AudioContext || window.webkitAudioContext;
      if (Audio && (canStream || !matchMedia('(prefers-reduced-motion: reduce)').matches)) {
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
      if (canStream && session.audio) {
        const started = await tryRealtimeStream(session, held);
        if (started || current !== session) return;
      }
      startRecorderFallback(session, held);
    } catch (error) {
      if (current !== session) return;
      stop(session, true);
      state('idle', error.name === 'NotAllowedError' ? messages.denied : messages.noMic);
      focusMic();
    }
  }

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

  function bindChildListeners() {
    if (cancel && !boundElements.has(cancel)) {
      boundElements.add(cancel);
      cancel.addEventListener('click', () => abort(true));
    }
    if (input && !boundElements.has(input)) {
      boundElements.add(input);
      input.addEventListener('input', grow);
    }
    if (canRecord && mic && !boundElements.has(mic)) {
      boundElements.add(mic);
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
  }

  function destroy() {
    lifecycle.abort();
    micObserver?.disconnect();
    micObserver = undefined;
    observedMic = undefined;
    if (current) stop(current, true);
    if (request) request.abort();
    mountedForms.delete(form);
  }

  function observeMic() {
    if (observedMic === mic) return;
    micObserver?.disconnect();
    observedMic = mic;
    if (!mic || typeof MutationObserver === 'undefined') return;
    micObserver = new MutationObserver(() => {
      if (syncing) return;
      if (!form.isConnected) {
        destroy();
        return;
      }
      const expectedHidden = !canRecord || (phase !== 'idle' && phase !== 'recording' && phase !== 'permission');
      if (mic.hidden !== expectedHidden || form.dataset.state !== phase) {
        const msg = phase === 'idle' ? (find('feedback')?.textContent || '') : (find('message')?.textContent || lastMessage);
        state(phase, msg);
      }
    });
    micObserver.observe(mic, {attributes: true, attributeFilter: ['hidden']});
  }

  function refreshDom() {
    input = find('input');
    frame = form.querySelector('.voice-composer-frame');
    mic = find('mic');
    send = find('send');
    cancel = find('cancel');
    busy = find('busy');
    clock = find('clock');
    wave = find('wave');
    liveText = find('live-text');
    messages = form.dataset;
    canRecord = Boolean(
      mic &&
      navigator.mediaDevices?.getUserMedia &&
      (window.MediaRecorder || window.AudioContext || window.webkitAudioContext)
    );
    canStream = Boolean(
      activeOptions.streamEndpoint &&
      window.WebSocket &&
      (window.AudioContext || window.webkitAudioContext)
    );
    bindChildListeners();
    observeMic();
  }

  if (!boundElements.has(form)) {
    boundElements.add(form);
    form.addEventListener('submit', event => {
      event.preventDefault();
      const text = input?.value.trim() || '';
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
        if (send && !send.disabled) form.requestSubmit();
      }
    });
  }

  window.addEventListener('resize', () => {
    if (!form.isConnected) {
      destroy();
      return;
    }
    if (input && send) grow();
  }, {signal: lifecycle.signal});
  window.addEventListener('pagehide', () => abort(false), {signal: lifecycle.signal});

  const api = {
    sync() {
      if (!form.isConnected) {
        destroy();
        return;
      }
      refreshDom();
      const msg = phase === 'idle' ? (find('feedback')?.textContent || '') : (find('message')?.textContent || lastMessage);
      state(phase, msg);
    },
    update(nextSubmit, nextOptions = {}) {
      activeSubmit = nextSubmit;
      activeOptions = nextOptions;
      api.sync();
    },
    abort,
    destroy,
  };

  mountedForms.set(form, api);
  refreshDom();
  state('idle');
  return api;
}
