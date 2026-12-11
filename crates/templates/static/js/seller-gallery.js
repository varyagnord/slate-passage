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

  const videos = form.querySelector('[data-gallery-videos]');
  const cover = form.querySelector('[data-cover-preview]');
  function setCover(url) {
    form.elements.card_cover.value = url;
    if (url || cover.dataset.default) cover.src = url || cover.dataset.default;
    else cover.removeAttribute('src');
  }
  form.querySelector('[data-reset-cover]').onclick = () => setCover('');
  function videoRow(row) {
    row.className = 'my-2 flex flex-wrap items-center gap-2';
    const field = (type, hint, value, max) => {
      const input = document.createElement('input');
      input.className = 'field-input min-w-48 flex-1';
      input.type = type;
      input.placeholder = hint;
      input.setAttribute('aria-label', hint);
      input.value = value || '';
      input.maxLength = max;
      return input;
    };
    const link = field('url', 'Ссылка на ролик', row.dataset.url, 600);
    link.required = true;
    const title = field('text', 'Название обзора', row.dataset.title, 160);
    const label = document.createElement('label');
    const visible = document.createElement('input');
    visible.type = 'checkbox';
    visible.checked = row.dataset.inGallery === 'true';
    label.append(visible, ' Показать в галерее');
    row.append(link, title,label,
      button('Сделать главным', () => { if (!link.reportValidity()) return; visible.checked = true; form.elements.featured_video.value = row.dataset.canonical || link.value; videos.prepend(row); markFeatured(); }),
      button('Выше', () => row.previousElementSibling?.before(row)),
      button('Ниже', () => row.nextElementSibling?.after(row)),
      button('Убрать', () => row.remove()));
    link.addEventListener('input', () => { delete row.dataset.canonical; markFeatured(); });
    visible.addEventListener('change', () => { if (!visible.checked && form.elements.featured_video.value === (row.dataset.canonical || link.value)) form.elements.featured_video.value = ''; markFeatured(); });
    return link;
  }
  function markFeatured() {
    const current = form.elements.featured_video.value;
    for (const row of videos.children) {
      const action = row.querySelector('button');
      if (action) action.textContent = current && current === (row.dataset.canonical || row.querySelector('input').value) ? 'Главный обзор' : 'Сделать главным';
    }
    for (const row of form.querySelectorAll('[data-inline-entry]')) {
      row.querySelector('button').textContent = current === row.dataset.inlineEntry ? 'Главный обзор' : 'Сделать главным';
    }
  }
  for (const row of form.querySelectorAll('[data-inline-entry]')) row.querySelector('button').onclick = () => {
    form.elements.featured_video.value = row.dataset.inlineEntry;
    markFeatured();
  };
  for (const row of videos.children) videoRow(row);
  markFeatured();
  form.querySelector('[data-add-video]').onclick = () => {
    if (videos.children.length >= 12) return;
    const row = document.createElement('li');
    videos.append(row);
    videoRow(row).focus();
  };
  function editCrop(row) {
    const dialog = document.createElement('dialog');
    dialog.className = 'gallery-crop-dialog';
    dialog.setAttribute('aria-label', 'Кадр в каталоге');
    const heading = document.createElement('h3');
    heading.textContent = 'Кадр в каталоге';
    const hint = document.createElement('p');
    hint.textContent = 'Потяните от одного угла нужной области к другому. В галерее останется полный скриншот.';
    const stage = document.createElement('div');
    stage.className = 'gallery-crop-stage';
    const image = new Image();
    image.src = row.dataset.image;
    image.alt = row.dataset.alt || 'Скриншот';
    image.draggable = false;
    const box = document.createElement('span');
    const values = row.dataset.crop ? JSON.parse(row.dataset.crop) : [0,0,100,100];
    let selection = [...values];
    const fields = document.createElement('div');
    fields.className = 'flex flex-wrap gap-2';
    const inputs = ['Слева, %','Сверху, %','Ширина, %','Высота, %'].map((name,i) => {
      const label = document.createElement('label');
      label.textContent = name;
      const input = document.createElement('input');
      input.type = 'number';
      input.className = 'field-input';
      input.min = i < 2 ? 0 : 1;
      input.max = i < 2 ? 99 : 100;
      input.onchange = () => {
        selection[i] = Math.min(+input.max, Math.max(+input.min, Math.round(Number(input.value) || 0)));
        selection[2] = Math.min(selection[2],100-selection[0]);
        selection[3] = Math.min(selection[3],100-selection[1]);
        draw();
      };
      label.append(input);
      fields.append(label);
      return input;
    });
    function draw() {
      const [x,y,w,h] = selection;
      Object.assign(box.style, {left:x+'%',top:y+'%',width:w+'%',height:h+'%'});
      inputs.forEach((input,i) => { input.value = selection[i]; });
    }
    function position(event) {
      const bounds = stage.getBoundingClientRect();
      return [[event.clientX,bounds.left,bounds.width],[event.clientY,bounds.top,bounds.height]]
        .map(([p,start,length]) => Math.min(100,Math.max(0,Math.round((p-start)/length*100))));
    }
    let origin;
    stage.onpointerdown = event => {
      if (!event.isPrimary || event.button !== 0) return;
      origin = position(event);
      stage.setPointerCapture(event.pointerId);
    };
    stage.onpointermove = event => {
      if (!origin) return;
      const [x,y] = position(event), [a,b] = origin;
      if (x === a || y === b) return;
      selection = [Math.min(a,x), Math.min(b,y), Math.abs(a-x), Math.abs(b-y)];
      draw();
    };
    stage.onlostpointercapture = () => { origin = undefined; };
    stage.append(image, box);
    dialog.append(heading,hint,stage,fields,
      button('Весь скриншот', () => { selection = [0,0,100,100]; draw(); }),
      button('Готово', () => {
        row.dataset.crop = selection[2] === 100 && selection[3] === 100 ? '' : JSON.stringify(selection);
        dialog.close();
      }),button('Отмена', () => dialog.close()));
    dialog.onclose = () => dialog.remove();
    document.body.append(dialog);
    draw();
    dialog.showModal();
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
    thumbnail.className = 'rounded-sm object-contain';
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
    row.append(link, alt, up, down, button('Кадр в каталоге', () => editCrop(row)), button('На обложку', () => setCover(row.dataset.image)), button('Убрать', () => row.remove()));
  }

  for (const row of rows.children) setup(row);
  gallery.addEventListener('media-uploaded', event => {
    const url = event.detail.url;
    if (gallery.querySelector('[data-upload-kind]').value === 'cover') { setCover(url); return; }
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
    form.elements.videos.value = JSON.stringify(Array.from(videos.children, row => ({
      in_gallery:row.querySelector('input[type=checkbox]').checked, url: row.querySelector('input[type=url]').value.trim(), title: row.querySelector('input[type=text]').value.trim(),
    })));
    form.elements.gallery.value = JSON.stringify(Array.from(rows.children, row => ({
      url: row.dataset.image, crop: row.dataset.crop ? JSON.parse(row.dataset.crop) : null, alt: row.querySelector('input').value.trim(),
    })));
  });
  save.disabled = false;
}
