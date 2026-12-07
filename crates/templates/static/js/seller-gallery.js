const gallery = document.querySelector('#gallery');
if (gallery) {
  const form = gallery.querySelector('[data-gallery-form]');
  const rows = form.querySelector('[data-gallery-rows]');
  const save = form.querySelector('[data-gallery-save]');

  function button(label, action) {
    const element = document.createElement('button');
    element.type = 'button';
    element.className = 'admin-link';
    element.textContent = label;
    element.addEventListener('click', action);
    return element;
  }

  function setup(row) {
    row.className = 'flex flex-wrap items-center gap-2 py-2';
    const link = document.createElement('a');
    link.href = row.dataset.image;
    link.target = '_blank';
    link.rel = 'noopener';
    link.className = 'admin-link';
    link.setAttribute('aria-label', 'Открыть изображение в новой вкладке');
    const thumbnail = document.createElement('img');
    thumbnail.src = row.dataset.image;
    thumbnail.alt = '';
    thumbnail.width = 64;
    thumbnail.height = 48;
    thumbnail.loading = 'lazy';
    thumbnail.className = 'rounded-sm object-cover';
    link.append(thumbnail);
    const alt = document.createElement('input');
    alt.className = 'field-input min-w-48 flex-1';
    alt.maxLength = 160;
    alt.placeholder = 'Что показано на изображении';
    alt.setAttribute('aria-label', 'Подпись к изображению');
    alt.value = row.dataset.alt || '';
    const up = button('↑', event => {
      row.previousElementSibling?.before(row);
      event.currentTarget.focus();
    });
    up.setAttribute('aria-label', 'Переместить выше');
    const down = button('↓', event => {
      row.nextElementSibling?.after(row);
      event.currentTarget.focus();
    });
    down.setAttribute('aria-label', 'Переместить ниже');
    row.append(link, alt, up, down, button('Убрать', () => row.remove()));
  }

  for (const row of rows.children) setup(row);
  gallery.addEventListener('media-uploaded', event => {
    const url = event.detail.url;
    if (!url.startsWith('/media/images/') || Array.from(rows.children).some(row => row.dataset.image === url)) return;
    if (rows.children.length >= 12) {
      const notice = gallery.querySelector('[data-media-status]');
      requestAnimationFrame(() => { notice.textContent = 'В галерее до 12 изображений. Уберите один кадр и добавьте новый.'; });
      return;
    }
    const row = document.createElement('li');
    row.dataset.image = url;
    setup(row);
    rows.append(row);
  });
  form.addEventListener('submit', () => {
    form.elements.gallery.value = JSON.stringify(Array.from(rows.children, row => ({
      url: row.dataset.image, alt: row.querySelector('input').value.trim(),
    })));
  });
  save.disabled = false;
}
