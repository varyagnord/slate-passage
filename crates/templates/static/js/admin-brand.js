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

  function applyRemoteThemeUpdate(revision, nextTheme) {
    if (typeof revision === 'number' && Number.isFinite(revision)) {
      form.dataset.revision = String(revision);
    }
    if (nextTheme && typeof nextTheme === 'object') {
      saved = structuredClone(nextTheme);
      draft = structuredClone(nextTheme);
      sync();
    }
  }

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
      updateActiveSavedCards(saved.logo === 'custom' ? saved.custom_url : '');
      feedback.textContent='Тема опубликована на витрине и портале документации.';
    } catch (error) { feedback.textContent=error.message; }
    finally { busy=false;form.inert=false;preview(); }
  });

  // --- AI Holiday Logo Studio ---
  const studio = document.querySelector('#brand-ai-studio');
  if (!studio) return;

  const promptInput = studio.querySelector('#brand-ai-prompt');
  const titleInput = studio.querySelector('#brand-ai-title');
  const genBtn = studio.querySelector('[data-ai-generate]');
  const aiStatus = studio.querySelector('[data-ai-status]');
  const previewBox = studio.querySelector('[data-ai-preview]');
  const draftImg = studio.querySelector('[data-ai-draft-img]');
  const draftLight = studio.querySelector('[data-ai-draft-light]');
  const draftDark = studio.querySelector('[data-ai-draft-dark]');
  const draftPromptLabel = studio.querySelector('[data-ai-draft-prompt]');
  const saveApplyBtn = studio.querySelector('[data-ai-save-apply]');
  const saveFutureBtn = studio.querySelector('[data-ai-save-future]');
  const discardBtn = studio.querySelector('[data-ai-discard]');
  const savedGrid = studio.querySelector('[data-saved-logos]');
  const savedCount = studio.querySelector('[data-saved-count]');
  const savedEmpty = studio.querySelector('[data-saved-empty]');

  let currentDraft = null;
  let aiBusy = false;

  function setAiBusy(state) {
    aiBusy = state;
    genBtn.disabled = state;
    saveApplyBtn.disabled = state || !currentDraft;
    saveFutureBtn.disabled = state || !currentDraft;
    discardBtn.disabled = state || !currentDraft;
  }

  function isSafePreviewDataUrl(url) {
    return typeof url === 'string' && url.startsWith('data:image/png;base64,');
  }

  function isSafeMediaUrl(url) {
    return typeof url === 'string' && url.startsWith('/media/images/') && !url.includes('..');
  }

  function clearDraftPreview() {
    currentDraft = null;
    previewBox.hidden = true;
    draftImg.removeAttribute('src');
    draftLight.removeAttribute('src');
    draftDark.removeAttribute('src');
    draftPromptLabel.textContent = '';
    setAiBusy(false);
  }

  function refreshSavedMeta() {
    const count = savedGrid.querySelectorAll('.brand-saved-card').length;
    savedCount.textContent = count + ' шт.';
    savedEmpty.hidden = count > 0;
  }

  function updateActiveSavedCards(activeUrl) {
    for (const card of savedGrid.querySelectorAll('.brand-saved-card')) {
      const active = Boolean(activeUrl) && card.dataset.savedUrl === activeUrl;
      card.classList.toggle('is-active', active);
      let badge = card.querySelector('[data-active-badge]');
      if (active && !badge) {
        badge = document.createElement('span');
        badge.className = 'brand-saved-badge';
        badge.dataset.activeBadge = '';
        badge.textContent = 'На сайте';
        card.querySelector('.brand-saved-title-row')?.appendChild(badge);
      } else if (!active && badge) {
        badge.remove();
      }
    }
  }

  function createSavedCard(item, isActive) {
    const card = document.createElement('article');
    card.className = 'brand-saved-card' + (isActive ? ' is-active' : '');
    card.dataset.savedId = item.id;
    card.dataset.savedUrl = item.media_url;

    const thumb = document.createElement('div');
    thumb.className = 'brand-saved-thumb';
    const img = document.createElement('img');
    if (isSafeMediaUrl(item.media_url)) {
      img.src = item.media_url;
    }
    img.alt = item.title;
    img.loading = 'lazy';
    thumb.appendChild(img);

    const body = document.createElement('div');
    body.className = 'brand-saved-body';

    const titleRow = document.createElement('div');
    titleRow.className = 'brand-saved-title-row';
    const titleEl = document.createElement('strong');
    titleEl.className = 'brand-saved-title';
    titleEl.textContent = item.title;
    titleRow.appendChild(titleEl);
    if (isActive) {
      const badge = document.createElement('span');
      badge.className = 'brand-saved-badge';
      badge.dataset.activeBadge = '';
      badge.textContent = 'На сайте';
      titleRow.appendChild(badge);
    }

    const promptEl = document.createElement('p');
    promptEl.className = 'brand-saved-prompt';
    promptEl.textContent = item.prompt;

    const dateEl = document.createElement('span');
    dateEl.className = 'brand-saved-date';
    dateEl.textContent = item.created_at;

    const actions = document.createElement('div');
    actions.className = 'brand-saved-actions';

    const applyBtn = document.createElement('button');
    applyBtn.type = 'button';
    applyBtn.className = 'admin-link';
    applyBtn.dataset.savedApply = item.id;
    applyBtn.textContent = 'Установить на сайте';

    const delBtn = document.createElement('button');
    delBtn.type = 'button';
    delBtn.className = 'admin-link brand-ai-danger';
    delBtn.dataset.savedDelete = item.id;
    delBtn.setAttribute('aria-label', 'Удалить логотип ' + item.title);
    delBtn.textContent = 'Удалить';

    actions.append(applyBtn, delBtn);
    body.append(titleRow, promptEl, dateEl, actions);
    card.append(thumb, body);
    return card;
  }

  async function readErrorMessage(response, fallback) {
    try {
      const text = await response.text();
      if (!text) return fallback;
      try {
        const parsed = JSON.parse(text);
        if (parsed && typeof parsed.error === 'string' && parsed.error) return parsed.error;
        if (parsed && typeof parsed.message === 'string' && parsed.message) return parsed.message;
      } catch {
        // plain text error response
      }
      return text.length <= 240 ? text : fallback;
    } catch {
      return fallback;
    }
  }

  async function saveDraft(applyNow) {
    if (!currentDraft || aiBusy) return;
    setAiBusy(true);
    aiStatus.textContent = applyNow
      ? 'Сохраняем логотип в медиатеку и устанавливаем на сайте…'
      : 'Сохраняем логотип на будущее…';
    try {
      const title = titleInput.value.trim() || currentDraft.suggested_title;
      const response = await fetch('/admin/brand/ai/draft/' + encodeURIComponent(currentDraft.draft_id) + '/save', {
        method: 'POST',
        headers: {'Content-Type': 'application/json'},
        body: JSON.stringify({title, apply_now: applyNow}),
      });
      if (!response.ok) {
        throw Error(await readErrorMessage(response, 'Не удалось сохранить логотип. Попробуйте сгенерировать снова.'));
      }
      const data = await response.json();
      if (data.saved_logo && isSafeMediaUrl(data.saved_logo.media_url)) {
        const card = createSavedCard(data.saved_logo, Boolean(data.applied));
        savedGrid.prepend(card);
        refreshSavedMeta();
      }
      if (data.applied) {
        applyRemoteThemeUpdate(data.revision, data.theme);
        updateActiveSavedCards(data.saved_logo?.media_url || '');
        aiStatus.textContent = 'Логотип сохранён в коллекцию и сразу установлен на сайте.';
      } else {
        aiStatus.textContent = 'Логотип сохранён на будущее. Текущий логотип на сайте не изменился.';
      }
      clearDraftPreview();
    } catch (error) {
      aiStatus.textContent = error.message;
      setAiBusy(false);
    }
  }

  studio.addEventListener('click', async event => {
    const chip = event.target.closest('[data-ai-preset-prompt]');
    if (chip) {
      promptInput.value = chip.dataset.aiPresetPrompt || '';
      titleInput.value = chip.dataset.aiPresetTitle || '';
      promptInput.focus();
      return;
    }

    if (event.target.closest('[data-ai-generate]')) {
      if (aiBusy) return;
      const prompt = promptInput.value.trim();
      if (prompt.length < 3) {
        aiStatus.textContent = 'Введите описание праздничного логотипа (минимум 3 символа).';
        promptInput.focus();
        return;
      }
      setAiBusy(true);
      aiStatus.textContent = 'Генерируем праздничный логотип через ИИ… Обычно это занимает 10–25 секунд.';
      try {
        const response = await fetch('/admin/brand/ai/generate', {
          method: 'POST',
          headers: {'Content-Type': 'application/json'},
          body: JSON.stringify({prompt, title: titleInput.value.trim()}),
        });
        if (!response.ok) {
          throw Error(await readErrorMessage(response, 'Не удалось сгенерировать логотип. Проверьте настройки ИИ.'));
        }
        const data = await response.json();
        if (!isSafePreviewDataUrl(data.preview_data_url) || !data.draft_id) {
          throw Error('Получен некорректный предпросмотр изображения.');
        }
        currentDraft = data;
        draftImg.src = data.preview_data_url;
        draftLight.src = data.preview_data_url;
        draftDark.src = data.preview_data_url;
        draftPromptLabel.textContent = 'Промпт: ' + (data.prompt || prompt);
        if (!titleInput.value.trim() && data.suggested_title) {
          titleInput.value = data.suggested_title;
        }
        previewBox.hidden = false;
        aiStatus.textContent = 'Предпросмотр готов. Выберите: установить на сайте, сохранить на будущее или удалить без сохранения.';
      } catch (error) {
        aiStatus.textContent = error.message;
      } finally {
        setAiBusy(false);
      }
      return;
    }

    if (event.target.closest('[data-ai-save-apply]')) {
      await saveDraft(true);
      return;
    }

    if (event.target.closest('[data-ai-save-future]')) {
      await saveDraft(false);
      return;
    }

    if (event.target.closest('[data-ai-discard]')) {
      if (!currentDraft || aiBusy) return;
      setAiBusy(true);
      const id = currentDraft.draft_id;
      try {
        await fetch('/admin/brand/ai/draft/' + encodeURIComponent(id) + '/discard', {method: 'POST'});
      } catch {
        // draft will expire automatically in memory
      }
      clearDraftPreview();
      aiStatus.textContent = 'Черновик удалён без сохранения в медиатеку.';
      return;
    }

    const applyBtn = event.target.closest('[data-saved-apply]');
    if (applyBtn) {
      if (aiBusy) return;
      const id = applyBtn.dataset.savedApply;
      setAiBusy(true);
      aiStatus.textContent = 'Устанавливаем сохранённый логотип на сайте…';
      try {
        const response = await fetch('/admin/brand/saved/' + encodeURIComponent(id) + '/apply', {method: 'POST'});
        if (!response.ok) {
          throw Error(await readErrorMessage(response, 'Не удалось установить сохранённый логотип.'));
        }
        const data = await response.json();
        applyRemoteThemeUpdate(data.revision, data.theme);
        updateActiveSavedCards(data.media_url || '');
        aiStatus.textContent = 'Логотип «' + (data.title || 'Праздничный') + '» установлен на сайте.';
      } catch (error) {
        aiStatus.textContent = error.message;
      } finally {
        setAiBusy(false);
      }
      return;
    }

    const delBtn = event.target.closest('[data-saved-delete]');
    if (delBtn) {
      if (aiBusy) return;
      const id = delBtn.dataset.savedDelete;
      setAiBusy(true);
      aiStatus.textContent = 'Удаляем логотип из коллекции…';
      try {
        const response = await fetch('/admin/brand/saved/' + encodeURIComponent(id) + '/delete', {method: 'POST'});
        if (!response.ok) {
          throw Error(await readErrorMessage(response, 'Не удалось удалить логотип.'));
        }
        const data = await response.json();
        const card = savedGrid.querySelector('.brand-saved-card[data-saved-id="' + CSS.escape(id) + '"]');
        if (card) card.remove();
        refreshSavedMeta();
        if (data.reset_active) {
          applyRemoteThemeUpdate(data.revision, data.theme);
          updateActiveSavedCards('');
          aiStatus.textContent = 'Логотип удалён; на сайте восстановлена стандартная планетка «Живая Земля».';
        } else {
          aiStatus.textContent = 'Логотип удалён из коллекции.';
        }
      } catch (error) {
        aiStatus.textContent = error.message;
      } finally {
        setAiBusy(false);
      }
    }
  });
})();
