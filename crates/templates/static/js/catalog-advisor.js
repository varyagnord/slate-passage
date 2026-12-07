const form = document.querySelector('#catalog-advisor');
if (form) {
  const results = document.querySelector('#advisor-results');
  const submit = form.querySelector('button:not([type])');
  const cancel = form.querySelector('[data-cancel]');
  let running;
  cancel.addEventListener('click', () => running?.abort());
  function show(payload) {
    const summary = document.createElement('p');
    summary.textContent = payload.summary;
    const list = document.createElement('ul');
    list.className = 'mt-3 space-y-2';
    for (const entry of payload.modules ?? []) {
      const row = document.createElement('li');
      const link = document.createElement('a');
      link.href = '/module/' + encodeURIComponent(entry.slug);
      link.textContent = entry.title;
      link.className = 'font-semibold text-blue-700 underline';
      row.append(link, ' · ' + entry.price + (entry.demo ? ' · Демо' : ''));
      if (entry.docs) {
        const docs = document.createElement('a');
        docs.href = entry.docs;
        docs.textContent = 'Документация';
        docs.className = 'text-blue-700 underline';
        row.append(' · ', docs);
      }
      list.append(row);
    }
    results.replaceChildren(summary, list);
  }
  form.addEventListener('submit', async event => {
    event.preventDefault();
    if (running) return;
    running = new AbortController();
    submit.disabled = true;
    cancel.hidden = false;
    results.textContent = 'Подбираем модули…';
    try {
      const response = await fetch('/catalog/ask', {
        method: 'POST',
        headers: {'Content-Type': 'application/json', Accept: 'text/event-stream'},
        body: JSON.stringify(Object.fromEntries(new FormData(form))),
        signal: running.signal
      });
      if (!response.ok || !response.body) throw new Error('Временно недоступно');
      const reader = response.body.pipeThrough(new TextDecoderStream()).getReader();
      let pending = '';
      let completed = false;
      while (true) {
        const {value, done} = await reader.read();
        if (done) break;
        pending += value;
        const events = pending.split('\n\n');
        pending = events.pop();
        for (const event of events) {
          if (!event.startsWith('event: result\n')) continue;
          const line = event.split('\n').find(line => line.startsWith('data: '));
          if (line) { show(JSON.parse(line.slice(6))); completed = true; }
        }
      }
      if (!completed) throw new Error('Ответ прерван');
    } catch (error) {
      results.textContent = error.name === 'AbortError' ? 'Подбор отменён.' : 'Не удалось получить ответ. Воспользуйтесь поиском в каталоге.';
    } finally { running = undefined; submit.disabled = false; cancel.hidden = true; }
  });
}
