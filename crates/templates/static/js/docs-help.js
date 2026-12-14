const panel = document.querySelector('[data-docs-help]');
if (panel) {
  const {mountVoiceComposer} = await import(panel.dataset.voiceModule);
  const progress = panel.querySelector('[data-progress]');
  const answer = panel.querySelector('[data-answer]');
  const recognized = panel.querySelector('[data-transcript]');
  const sources = panel.querySelector('[data-sources]');
  const sourceList = sources.querySelector('ol');
  const labels = panel.dataset;

  function showAnswer(html, links) {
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
    let transcript = '';
    let rendered;
    progress.textContent = '';
    recognized.textContent = '';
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
              recognized.textContent = transcript;
            }
            if (label === 'transcript') {
              transcript = result;
              recognized.textContent = result;
            }
            if (label === 'dictated') {
              composer.setDraft(transcript, true);
              recognized.textContent = '';
              progress.textContent = labels.dictated;
              return;
            }
            if (label === 'delta') {
              if (!started) {
                started = true;
                answer.textContent = '';
                answer.classList.add('whitespace-pre-wrap');
                sources.hidden = true;
                sourceList.replaceChildren();
                composer.setMessage(labels.answering);
              }
              answer.append(document.createTextNode(result));
            }
            if (label === 'problem') throw new Error(result);
            if (label === 'rendered') rendered = result;
            if (label === 'done') {
              progress.textContent = labels.ready;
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
      progress.textContent = signal.aborted ? panel.querySelector('form').dataset.cancelled : error.message;
    }
  }

  mountVoiceComposer(panel.querySelector('form'), ask, {
    streamEndpoint: labels.voiceStream || '',
    dictate: labels.dictate === 'true',
    onDictated() {
      recognized.textContent = '';
      progress.textContent = labels.dictated;
    },
    onInstantTranscript(text) {
      recognized.textContent = text;
    },
  });
}
