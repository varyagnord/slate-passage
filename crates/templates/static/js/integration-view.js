'use strict';

for (const field of document.querySelectorAll('[data-copy-focus]')) {
  field.addEventListener('focus', () => field.select());
}

for (const button of document.querySelectorAll('[data-copy-target]')) {
  button.addEventListener('click', async () => {
    const target = document.getElementById(button.dataset.copyTarget || '');
    if (!target || !navigator.clipboard?.writeText) return;
    try {
      await navigator.clipboard.writeText(target.value ?? target.textContent ?? '');
      button.textContent = 'Скопировано ✓';
    } catch {
      button.textContent = 'Не удалось скопировать';
    }
  });
}
