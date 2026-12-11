(() => {
  const form = document.querySelector('#brand-editor');
  if (!form) return;
  const field = name => form.elements.namedItem(name);
  const proof = form.querySelector('[data-proof]');
  const feedback = form.querySelector('[data-feedback]');
  const publish = form.querySelector('[type=submit]');
  const picture = proof.querySelector('[data-picture]');
  let saved = JSON.parse(form.dataset.theme);
  let draft;
  let busy = false;

  function rgb(hex) { return hex.slice(1).match(/../g).map(v => parseInt(v, 16)); }
  function light(rgb) {
    return rgb.reduce((sum, value, i) => {
      const n = value / 255;
      return sum + [0.2126, 0.7152, 0.0722][i] * (n <= .04045 ? n / 12.92 : ((n + .055) / 1.055) ** 2.4);
    }, 0);
  }
  function preview() {
    const {colors} = draft;
    for (const [key,val] of Object.entries(colors)) proof.style.setProperty('--' + key.replaceAll('_','-'),val);
    proof.style.setProperty('--brand-mark-size', draft.logo_size + 'px');
    proof.style.setProperty('--brand-radius', draft.radius + 'px');
    proof.style.setProperty('--brand-ocean', colors.accent);
    const bg = Math.min(light(rgb(colors.canvas)), light(rgb(colors.surface_warm)));
    const fg = rgb(colors.accent);
    const against = () => (bg + .05) / (light(fg) + .05);
    while (against() < 4.5 && fg.some(v => v > 0)) fg.forEach((v,i) => {fg[i] = Math.max(0,v-1);});
    const action = '#' + fg.map(v => v.toString(16).padStart(2,'0')).join('');
    proof.style.setProperty('--accent',action);
    const readable = (bg + .05) / (light([92,92,92]) + .05) >= 4.5;
    form.querySelector('[data-contrast]').textContent = readable
      ? 'Контраст акцента ' + against().toFixed(2) + ':1.' + (action.toLowerCase() === colors.accent.toLowerCase() ? '' : ' Для кнопок и ссылок применим ' + action + '.')
      : 'Осветлите холст или тёплый фон, чтобы подписи оставались читаемыми.';
    publish.disabled = busy || !readable || (draft.logo === 'custom' && !draft.custom_url);
    form.querySelector('[data-calendar]').hidden = !draft.seasonal;
    form.querySelector('.brand-upload').hidden = draft.logo !== 'custom';
    field('tint').disabled = draft.logo !== 'planet';
    const src = draft.logo === 'custom' ? draft.custom_url : field('logo').selectedOptions[0].dataset.src;
    if (src && picture.getAttribute('src') !== src) picture.src = src;
    picture.hidden = !src;
    proof.querySelector('[data-vector]').hidden = Boolean(src);
    proof.querySelector('.brand-mark').classList.toggle('brand-tint',draft.tint);
  }
  function sync() {
    field('preset').value = draft.preset;
    for (const [key,val] of Object.entries(draft.colors)) field(key).value = val;
    for (const key of ['radius','logo_size','logo','winter_from','winter_to','spring_from','spring_to']) field(key).value = draft[key];
    for (const key of ['tint','docs_logo','seasonal']) field(key).checked = draft[key];
    for (const button of form.querySelectorAll('[data-favorite]')) button.setAttribute('aria-pressed',String(draft.favorites.includes(button.dataset.favorite)));
    preview();
  }
  function restore() {draft=structuredClone(saved);field('file').value='';sync();}
  restore();

  form.addEventListener('input', ({target}) => {
    const key = target.name;
    feedback.textContent = '';
    if (key === 'preset') {
      draft.preset = target.value;
      draft.colors = JSON.parse(target.dataset.colors);
      sync();
    } else if (Object.hasOwn(draft.colors,key)) draft.colors[key] = target.value;
    else if (key === 'radius' || key === 'logo_size') draft[key] = Number(target.value);
    else if (Object.hasOwn(draft,key)) draft[key] = target.type === 'checkbox' ? target.checked : target.value;
    preview();
  });
  form.addEventListener('click', event => {
    const favorite = event.target.closest('[data-favorite]');
    if (favorite) {
      const id = favorite.dataset.favorite;
      draft.favorites = draft.favorites.includes(id) ? draft.favorites.filter(v=>v!==id) : [...draft.favorites,id];
      sync();
    } else if (event.target.closest('[data-discard]')) {restore();feedback.textContent='Восстановлена опубликованная тема.';}
  });
  async function rasterLogo(file) {
    if (file.size > 4*1024*1024) throw Error('Выберите логотип размером до 4 МБ.');
    if (!file.name.toLowerCase().endsWith('.svg') && file.type !== 'image/svg+xml') return file;
    const url = URL.createObjectURL(new Blob([file],{type:'image/svg+xml'}));
    try {
      const img = new Image();img.src = url;await img.decode();
      const canvas = document.createElement('canvas');
      const scale = 384 / Math.max(img.naturalWidth,img.naturalHeight,1);
      canvas.width = Math.max(1,Math.round(img.naturalWidth*scale));
      canvas.height = Math.max(1,Math.round(img.naturalHeight*scale));
      canvas.getContext('2d').drawImage(img,0,0,canvas.width,canvas.height);
      return await new Promise((resolve,reject)=>canvas.toBlob(blob=>blob?resolve(blob):reject(Error('Не удалось прочитать SVG.')),'image/png'));
    } finally {URL.revokeObjectURL(url);}
  }
  field('file').addEventListener('change',async () => {
    const file=field('file').files[0];if (!file) return;
    busy=true;form.inert=true;preview();feedback.textContent='Готовим логотип…';
    try {
      const response=await fetch('/admin/media/upload',{method:'POST',body:await rasterLogo(file)});
      if (!response.ok) throw Error('Загрузка не удалась. Проверьте формат изображения.');
      draft.custom_url=(await response.json()).url;feedback.textContent='Логотип готов к публикации.';
    } catch (error) { feedback.textContent=error.message; }
    finally {busy=false;form.inert=false;preview();}
  });
  form.addEventListener('submit',async e => {
    e.preventDefault();if (publish.disabled) return;
    busy=true;form.inert=true;preview();
    try {
      const response=await fetch('/admin/brand',{method:'POST',headers:{'Content-Type':'application/json'},
        body:JSON.stringify({revision:Number(form.dataset.revision),theme:draft})});
      if (!response.ok) throw Error(response.status===409?'Тему изменили в другой вкладке. Обновите редактор.':'Не удалось сохранить тему. Проверьте даты и логотип.');
      form.dataset.revision=(await response.json()).revision;saved=structuredClone(draft);
      feedback.textContent='Тема опубликована на витрине и портале документации.';
    } catch (error) { feedback.textContent=error.message; }
    finally { busy=false;form.inert=false;preview(); }
  });
})();
