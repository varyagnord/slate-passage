const check = document.querySelector('#ai-test');
check?.addEventListener('click', async () => {
  const result = document.querySelector('#ai-test-result');
  const list = document.querySelector('#ai-models');
  check.disabled = true;
  try {
    const response = await fetch('/admin/ai/test', {method: 'POST'});
    const data = await response.json();
    if (!response.ok) throw new Error(data.error);
    list.replaceChildren(...data.models.map(model => new Option(model, model)));
    result.textContent = data.models.length ? 'Доступные модели: ' + data.models.join(', ') : 'Ключ принят. Список моделей пуст.';
  } catch (error) {
    result.textContent = error.message || 'Не удалось проверить подключение.';
  } finally { check.disabled = false; }
});
