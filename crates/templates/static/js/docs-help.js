const mountedPanels = new WeakMap();
const mountingPanels = new WeakSet();
let cachedVoiceUrl = '';
let cachedVoiceModule;

function loadVoiceModule(url) {
  if (cachedVoiceModule && cachedVoiceUrl === url) return cachedVoiceModule;
  cachedVoiceUrl = url;
  cachedVoiceModule = import(url).catch(error => {
    if (cachedVoiceUrl === url) cachedVoiceModule = undefined;
    throw error;
  });
  return cachedVoiceModule;
}

export async function mountDocsHelp() {
  const panel = document.querySelector('[data-docs-help]');
  if (!panel) return;
  const existing = mountedPanels.get(panel);
  if (existing) {
    existing.sync();
    return;
  }
  if (mountingPanels.has(panel)) return;
  mountingPanels.add(panel);
  try {
    const {mountVoiceComposer} = await loadVoiceModule(panel.dataset.voiceModule);
    if (!panel.isConnected) return;
    const raced = mountedPanels.get(panel);
    if (raced) {
      raced.sync();
      return;
    }
    const getProgress = () => panel.querySelector('[data-progress]');
    const getAnswer = () => panel.querySelector('[data-answer]');
    const getRecognized = () => panel.querySelector('[data-transcript]');
    const getSources = () => panel.querySelector('[data-sources]');
    const getForm = () => panel.querySelector('form');

    function showAnswer(html, links) {
      const answer = getAnswer();
      const sources = getSources();
      const sourceList = sources?.querySelector('ol');
      if (!answer || !sources || !sourceList) return;
      const ids = links.map((source, index) => {
        const url = new URL(source.url, location.href);
        if (!['http:', 'https:'].includes(url.protocol)) return null;
        const item = document.createElement('li');
        item.id = 'docs-source-' + (index + 1);
        item.value = index + 1;
        const link = document.createElement('a');
        link.href = url.href;
        link.className = 'text-(--accent) hover:underline';
        link.textContent = source.title;
        item.append(link);
        sourceList.append(item);
        return item.id;
      });
      if (typeof html === 'string') {
        // The rendered event comes only from the same-origin Rust Markdown sanitizer.
        answer.innerHTML = html;
        answer.classList.remove('whitespace-pre-wrap');
        const walker = document.createTreeWalker(answer, NodeFilter.SHOW_TEXT);
        const citationNodes = [];
        while (walker.nextNode()) {
          const node = walker.currentNode;
          if (!node.parentElement.closest('a, pre, code') && /\[\d+\]/.test(node.data)) citationNodes.push(node);
        }
        for (const node of citationNodes) {
          const result = document.createDocumentFragment();
          let start = 0;
          for (const match of node.data.matchAll(/\[(\d+)\]/g)) {
            const id = ids[Number(match[1]) - 1];
            if (!id) continue;
            result.append(node.data.slice(start, match.index));
            const link = document.createElement('a');
            link.href = '#' + id;
            link.textContent = match[0];
            result.append(link);
            start = match.index + match[0].length;
          }
          result.append(node.data.slice(start));
          node.replaceWith(result);
        }
      }
      sources.hidden = sourceList.children.length === 0;
    }

    async function ask(body, type, signal, composer) {
      const labels = panel.dataset;
      const progress = getProgress();
      const answer = getAnswer();
      const recognized = getRecognized();
      const sources = getSources();
      const sourceList = sources?.querySelector('ol');
      let transcript = '';
      let rendered;
      if (progress) progress.textContent = '';
      if (recognized) recognized.textContent = '';
      try {
        const response = await fetch(labels.endpoint, {
          method: 'POST',
          headers: {'Content-Type': type, Accept: 'text/event-stream', 'Content-Language': labels.language},
          signal,
          body,
        });
        if (!response.ok || !response.body) {
          throw new Error(response.status === 413 ? labels.tooLarge : labels.failed);
        }
        let pending = '';
        let started = false;
        const reader = response.body.pipeThrough(new TextDecoderStream()).getReader();
        try {
          for (;;) {
            const {value, done} = await reader.read();
            if (done) break;
            pending += value;
            const events = pending.split(/\r?\n\r?\n/);
            pending = events.pop();
            for (const event of events) {
              const label = event.match(/^event:\s*(.+)$/m)?.[1]?.trim();
              const data = event.match(/^data:\s*(.+)$/m)?.[1];
              if (!label || !data) continue;
              const result = JSON.parse(data);
              if (label === 'progress') composer.setMessage(result);
              if (label === 'transcript_delta') {
                transcript += result;
                if (recognized) recognized.textContent = transcript;
              }
              if (label === 'transcript') {
                transcript = result;
                if (recognized) recognized.textContent = result;
              }
              if (label === 'dictated') {
                composer.setDraft(transcript, true);
                if (recognized) recognized.textContent = '';
                if (progress) progress.textContent = labels.dictated;
                return;
              }
              if (label === 'delta') {
                if (!started) {
                  started = true;
                  if (answer) {
                    answer.textContent = '';
                    answer.classList.add('whitespace-pre-wrap');
                  }
                  if (sources) sources.hidden = true;
                  sourceList?.replaceChildren();
                  composer.setMessage(labels.answering);
                }
                answer?.append(document.createTextNode(result));
              }
              if (label === 'problem') throw new Error(result);
              if (label === 'rendered') rendered = result;
              if (label === 'done') {
                if (progress) progress.textContent = labels.ready;
                showAnswer(rendered, result);
                return;
              }
            }
          }
        } finally {
          await reader.cancel().catch(() => {});
        }
        throw new Error(labels.interrupted);
      } catch (error) {
        if (progress) {
          progress.textContent = signal.aborted ? getForm()?.dataset.cancelled || '' : error.message;
        }
      }
    }

    const sync = () => {
      const form = getForm();
      if (!form) return;
      const labels = panel.dataset;
      mountVoiceComposer(form, ask, {
        streamEndpoint: labels.voiceStream || '',
        dictate: labels.dictate === 'true',
        onDictated() {
          const recognized = getRecognized();
          const progress = getProgress();
          if (recognized) recognized.textContent = '';
          if (progress) progress.textContent = panel.dataset.dictated || '';
        },
        onInstantTranscript(text) {
          const recognized = getRecognized();
          if (recognized) recognized.textContent = text;
        },
      });
    };

    mountedPanels.set(panel, {sync});
    sync();
  } finally {
    mountingPanels.delete(panel);
  }
}

if (typeof window !== 'undefined' && typeof document !== 'undefined') {
  if (!window.__miroDocsHelpBound) {
    window.__miroDocsHelpBound = true;
    const resync = () => { void mountDocsHelp(); };
    document.addEventListener('htmx:after:swap', resync);
    document.addEventListener('htmx:after:settle', resync);
    document.addEventListener('htmx:history:restore', resync);
    window.addEventListener('pageshow', resync);
  }
  void mountDocsHelp();
}
