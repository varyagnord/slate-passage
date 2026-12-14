(() => {
  function emitToast(message, tone = 'info') {
    document.dispatchEvent(new CustomEvent('miro:toast', { detail: { message, tone } }));
  }

  function wsOrigin() {
    const proto = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
    return `${proto}//${window.location.host}`;
  }

  function bindCopyButtons(root = document) {
    for (const btn of root.querySelectorAll('[data-copy-text]')) {
      if (btn.dataset.copyBound === '1') continue;
      btn.dataset.copyBound = '1';
      btn.addEventListener('click', async () => {
        const text = btn.dataset.copyText || '';
        if (!text) return;
        try {
          await navigator.clipboard.writeText(text);
          emitToast('Ссылка скопирована в буфер обмена', 'success');
        } catch {
          emitToast('Скопируйте ссылку вручную из поля', 'info');
        }
      });
    }
  }

  bindCopyButtons();
  document.addEventListener('htmx:after:swap', (ev) => {
    bindCopyButtons(ev.target instanceof Element ? ev.target : document);
  });

  function openManagedSocket(path, onMessage, onState) {
    if (typeof WebSocket !== 'function' || !path) return;
    let ws = null;
    let backoff = 1500;
    let timer = null;

    const connect = () => {
      if (document.hidden) return;
      if (ws && (ws.readyState === WebSocket.OPEN || ws.readyState === WebSocket.CONNECTING)) return;
      try {
        ws = new WebSocket(`${wsOrigin()}${path}`);
      } catch {
        return;
      }
      onState('Подключение…');
      ws.onopen = () => {
        backoff = 1500;
        onState('Live · активно');
      };
      ws.onmessage = (event) => {
        let frame;
        try { frame = JSON.parse(event.data); } catch { return; }
        if (frame && typeof frame.type === 'string') onMessage(frame);
      };
      ws.onclose = () => {
        ws = null;
        if (document.hidden) return;
        onState('Переподключение…');
        const delay = Math.min(20000, backoff) + Math.floor(Math.random() * 400);
        backoff = Math.min(20000, backoff * 2);
        timer = window.setTimeout(() => {
          timer = null;
          connect();
        }, delay);
      };
    };

    const close = () => {
      if (timer !== null) {
        clearTimeout(timer);
        timer = null;
      }
      if (ws) {
        const old = ws;
        ws = null;
        old.onopen = old.onmessage = old.onclose = old.onerror = null;
        try { old.close(1000); } catch {}
      }
    };

    document.addEventListener('visibilitychange', () => (document.hidden ? close() : connect()));
    window.addEventListener('online', () => { if (!document.hidden) connect(); });
    window.addEventListener('pagehide', close);
    connect();
  }

  // 1. Admin Autopublisher Live Console
  const apRoot = document.querySelector('[data-autopublish-console]');
  if (apRoot) {
    const wsState = apRoot.querySelector('[data-ap-ws-state]');
    const outboxUrl = apRoot.dataset.outboxUrl || '/admin/autopublish/outbox';
    let refreshTimer = null;

    const refreshOutbox = () => {
      if (refreshTimer !== null) return;
      refreshTimer = window.setTimeout(() => {
        refreshTimer = null;
        if (typeof window.htmx?.ajax === 'function') {
          window.htmx.ajax('GET', outboxUrl, {
            target: '#autopublish-outbox-rows',
            swap: 'outerMorph',
          });
        }
      }, 350);
    };

    // Live template preview + character counter (including 950-char TG photo caption hint)
    const sampleData = {
      title: 'Вышел релиз модуля оплаты СБП 2.4 для OpenCart 4',
      excerpt: 'Добавили мгновенную сверку платежей, поддержку мультимагазина и ускоренный чекаут.',
      url: 'https://miropencart.ru/news/sbp-2-4?utm_source=telegram&utm_medium=autopublish',
      tags: '#opencart #модули #обновление',
    };
    for (const form of apRoot.querySelectorAll('[data-ap-template-form]')) {
      const input = form.querySelector('[data-ap-template-input]');
      const preview = form.querySelector('[data-ap-template-preview]');
      const counter = form.querySelector('[data-ap-template-counter]');
      const coverBox = form.querySelector('[data-ap-attach-cover]');
      if (!input || !preview || !counter) continue;
      const renderPreview = () => {
        const rendered = (input.value || '')
          .replaceAll('{{title}}', sampleData.title)
          .replaceAll('{{excerpt}}', sampleData.excerpt)
          .replaceAll('{{url}}', sampleData.url)
          .replaceAll('{{tags}}', sampleData.tags)
          .trim();
        preview.textContent = rendered || 'Введите шаблон поста…';
        const len = rendered.length;
        const withCover = !coverBox || coverBox.checked;
        if (withCover && len > 950) {
          counter.textContent = `${len} симв. · > 950 (в Telegram уйдёт текстом без подписи к фото)`;
          counter.className = 'tabular-nums text-amber-700 font-medium';
        } else {
          counter.textContent = `${len} симв.`;
          counter.className = 'tabular-nums text-slate-500';
        }
      };
      input.addEventListener('input', renderPreview);
      if (coverBox) coverBox.addEventListener('change', renderPreview);
      renderPreview();
    }

    // Two-step safe delete button without native window.confirm
    for (const btn of apRoot.querySelectorAll('[data-confirm-delete]')) {
      btn.addEventListener('click', (ev) => {
        if (btn.dataset.armed !== '1') {
          ev.preventDefault();
          btn.dataset.armed = '1';
          btn.textContent = 'Нажмите ещё раз для удаления';
          emitToast(btn.dataset.confirmDelete || 'Нажмите ещё раз для подтверждения удаления', 'info');
          window.setTimeout(() => {
            if (btn.dataset.armed === '1') {
              btn.dataset.armed = '0';
              btn.textContent = 'Удалить канал';
            }
          }, 5000);
        }
      });
    }

    openManagedSocket(
      apRoot.dataset.wsUrl || '/admin/autopublish/ws',
      (frame) => {
        if (frame.type === 'outbox_updated') {
          refreshOutbox();
          if (frame.status === 'published') {
            emitToast(`Опубликовано в «${frame.channel_label || frame.provider}»`, 'success');
          } else if (frame.status === 'failed') {
            emitToast(`Ошибка публикации в «${frame.channel_label || frame.provider}»`, 'error');
          }
        } else if (frame.type === 'dzen_feed_fetched') {
          const tsEl = apRoot.querySelector('[data-dzen-last-fetch]');
          const uaEl = apRoot.querySelector('[data-dzen-ua]');
          const cntEl = apRoot.querySelector('[data-dzen-count]');
          if (tsEl && frame.fetched_at) tsEl.textContent = `${frame.fetched_at} МСК`;
          if (uaEl && frame.user_agent) uaEl.textContent = `UA: ${frame.user_agent}`;
          if (cntEl && typeof frame.items_count === 'number') cntEl.textContent = String(frame.items_count);
        }
      },
      (label) => {
        if (wsState) wsState.textContent = label;
      }
    );
  }

  // 2. Admin Video Gateway Moderation Live Console
  const vgAdmin = document.querySelector('[data-video-gateway-admin]');
  if (vgAdmin) {
    const wsState = vgAdmin.querySelector('[data-vg-admin-ws-state]');
    const pendingBadge = vgAdmin.querySelector('[data-vg-pending-count]');
    const queueUrl = vgAdmin.dataset.queueUrl || '/admin/video-gateway/queue';
    let queueTimer = null;

    const refreshQueue = () => {
      if (queueTimer !== null) return;
      queueTimer = window.setTimeout(() => {
        queueTimer = null;
        if (typeof window.htmx?.ajax === 'function') {
          window.htmx.ajax('GET', queueUrl, {
            target: '#vg-moderation-queue',
            swap: 'outerMorph',
          });
        }
      }, 350);
    };

    openManagedSocket(
      vgAdmin.dataset.wsUrl || '/admin/video-gateway/ws',
      (frame) => {
        if (frame.type === 'moderation_queue_changed') {
          if (pendingBadge) pendingBadge.textContent = String(frame.pending_count ?? 0);
          refreshQueue();
        } else if (frame.type === 'job_progress' && frame.status === 'awaiting_moderation') {
          emitToast('Новое видео поступило в карантин на премодерацию', 'info');
          refreshQueue();
        }
      },
      (label) => {
        if (wsState) wsState.textContent = label;
      }
    );
  }

  function validateVideoFile(file, maxMb) {
    if (!file) return 'Выберите видеофайл MP4, MOV или WebM';
    const name = (file.name || '').toLowerCase();
    const okExt = name.endsWith('.mp4') || name.endsWith('.mov') || name.endsWith('.webm');
    if (!okExt) return 'Поддерживаются только видеофайлы MP4, MOV или WebM';
    if (maxMb > 0 && file.size > maxMb * 1024 * 1024) {
      return `Файл превышает лимит ${maxMb} МиБ`;
    }
    return '';
  }

  // 3. Seller Video Cabinet (/seller/videos)
  const sellerRoot = document.querySelector('[data-seller-video-console]');
  if (sellerRoot) {
    const wsState = sellerRoot.querySelector('[data-vg-user-ws-state]');
    const jobsUrl = sellerRoot.dataset.jobsUrl || '/seller/videos/jobs';
    const uploadForm = sellerRoot.querySelector('[data-vg-upload-form]');
    const pWrap = sellerRoot.querySelector('[data-vg-form-progress-wrap]');
    const pBar = sellerRoot.querySelector('[data-vg-form-progress-bar]');
    const pLabel = sellerRoot.querySelector('[data-vg-form-progress-label]');

    if (uploadForm && pWrap && pBar && pLabel) {
      const submitBtn = uploadForm.querySelector('button[type="submit"]');
      const fileInput = uploadForm.querySelector('input[type="file"]');
      const maxMb = Number(uploadForm.dataset.maxFileMb || 0);

      const guardFile = (ev) => {
        const err = validateVideoFile(fileInput?.files?.[0], maxMb);
        if (err) {
          ev.preventDefault();
          emitToast(err, 'error');
        }
      };
      uploadForm.addEventListener('submit', guardFile);
      uploadForm.addEventListener('htmx:before:request', (ev) => {
        const err = validateVideoFile(fileInput?.files?.[0], maxMb);
        if (err) {
          ev.preventDefault();
          emitToast(err, 'error');
          return;
        }
        if (submitBtn) submitBtn.disabled = true;
      });
      uploadForm.addEventListener('htmx:xhr:progress', (ev) => {
        const loaded = ev.detail?.loaded || 0;
        const total = ev.detail?.total || 0;
        if (total > 0) {
          const pct = Math.min(100, Math.round((loaded / total) * 100));
          pWrap.classList.remove('hidden');
          pBar.style.width = `${pct}%`;
          pLabel.textContent = `Передача файла на видеошлюз: ${pct}%`;
        }
      });
      uploadForm.addEventListener('htmx:after:request', (ev) => {
        if (submitBtn) submitBtn.disabled = false;
        pWrap.classList.add('hidden');
        pBar.style.width = '0%';
        const status = ev.detail?.ctx?.response?.status ?? ev.detail?.xhr?.status;
        const ok =
          ev.detail?.successful === true ||
          ev.detail?.ctx?.response?.ok === true ||
          (typeof status === 'number' && status >= 200 && status < 300);
        if (ok) {
          uploadForm.reset();
        } else {
          emitToast('Не удалось загрузить видео — проверьте квоту и формат файла', 'error');
        }
      });
    }

    let refreshTimer = null;
    const refreshJobs = () => {
      if (refreshTimer !== null) return;
      refreshTimer = window.setTimeout(() => {
        refreshTimer = null;
        if (typeof window.htmx?.ajax === 'function') {
          window.htmx.ajax('GET', jobsUrl, {
            target: '#seller-video-jobs',
            swap: 'outerMorph',
          });
        }
      }, 300);
    };

    const statusLabels = {
      queued: 'В очереди',
      uploading: 'Загрузка на хостинг',
      processing: 'Транскодинг на хостинге',
      awaiting_moderation: 'В карантине · на проверке',
      approved: 'Опубликован в каталоге',
      rejected: 'Отклонён модератором',
      failed: 'Ошибка загрузки',
    };

    openManagedSocket(
      sellerRoot.dataset.wsUrl || '/ws/video-jobs',
      (frame) => {
        if (frame.type !== 'job_progress') return;
        const card = sellerRoot.querySelector(`[data-video-job-id="${CSS.escape(frame.job_id || '')}"]`);
        if (card) {
          const label = card.querySelector('[data-job-status-label]');
          const bar = card.querySelector('[data-job-progress-bar]');
          const pct = Number(frame.progress_pct || 0);
          if (label) label.textContent = `${statusLabels[frame.status] || frame.status} (${pct}%)`;
          if (bar) bar.style.width = `${pct}%`;
        }
        if (['awaiting_moderation', 'approved', 'rejected', 'failed'].includes(frame.status)) {
          refreshJobs();
          if (frame.status === 'approved') {
            emitToast('Видеоролик одобрен и готов для карточки модуля', 'success');
          } else if (frame.status === 'awaiting_moderation') {
            emitToast('Видео загружено и ожидает проверки модератора', 'info');
          } else if (frame.status === 'failed') {
            emitToast(frame.last_error || 'Ошибка загрузки видео', 'error');
          }
        }
      },
      (label) => {
        if (wsState) wsState.textContent = label;
      }
    );
  }

  // 4. Inline Product Editor Video Upload Widget (seller_product.html)
  const inlineWidget = document.querySelector('[data-product-video-gateway]');
  if (inlineWidget) {
    const moduleId = inlineWidget.dataset.moduleId || '';
    const titleInput = inlineWidget.querySelector('[data-vg-title]');
    const providerSelect = inlineWidget.querySelector('[data-vg-provider]');
    const fileInput = inlineWidget.querySelector('[data-vg-file]');
    const uploadBtn = inlineWidget.querySelector('[data-vg-upload-btn]');
    const pWrap = inlineWidget.querySelector('[data-vg-progress-wrap]');
    const pBar = inlineWidget.querySelector('[data-vg-progress-bar]');
    const statusText = inlineWidget.querySelector('[data-vg-status]');
    const readyBox = inlineWidget.querySelector('[data-vg-ready-box]');
    const readyText = inlineWidget.querySelector('[data-vg-ready-text]');
    const insertBtn = inlineWidget.querySelector('[data-vg-insert-ready]');
    let readyUrl = '';

    if (insertBtn) {
      insertBtn.addEventListener('click', () => {
        if (!readyUrl) return;
        const inlineUrl = document.querySelector('[data-insert-video] [data-inline-url]');
        if (inlineUrl) {
          inlineUrl.value = readyUrl;
          inlineUrl.dispatchEvent(new Event('change', { bubbles: true }));
          document.querySelector('[data-insert-video] [data-insert-at-cursor]')?.click();
          emitToast('Ссылка на видео вставлена в описание модуля', 'success');
        }
      });
    }

    openManagedSocket(
      '/ws/video-jobs',
      (frame) => {
        if (frame.type !== 'job_progress') return;
        if (moduleId && frame.module_id && frame.module_id !== moduleId) return;
        if (pWrap && pBar && statusText) {
          pWrap.classList.remove('hidden');
          pBar.style.width = `${Number(frame.progress_pct || 0)}%`;
          if (frame.status === 'approved' && frame.public_url) {
            readyUrl = frame.public_url;
            statusText.textContent = 'Готово! Ролик опубликован на видеохостинге.';
            if (readyBox && readyText) {
              readyText.textContent = `Готово: ${frame.public_url}`;
              readyBox.classList.remove('hidden');
            }
          } else if (frame.status === 'awaiting_moderation') {
            statusText.textContent = 'Видео загружено на хостинг в карантин и ожидает одобрения модератора.';
          } else if (frame.status === 'failed') {
            statusText.textContent = frame.last_error || 'Не удалось загрузить видео.';
          } else {
            statusText.textContent = `Обработка видеошлюзом (${frame.progress_pct || 0}%)…`;
          }
        }
      },
      () => {}
    );

    if (uploadBtn && fileInput) {
      uploadBtn.addEventListener('click', () => {
        const file = fileInput.files?.[0];
        const validationError = validateVideoFile(file, Number(inlineWidget.dataset.maxFileMb || 1024));
        if (validationError) {
          emitToast(validationError, 'error');
          return;
        }
        const formData = new FormData();
        formData.append('module_id', moduleId);
        formData.append('title', (titleInput?.value || file.name).trim().slice(0, 160));
        formData.append('provider', providerSelect?.value || 'auto');
        formData.append('purpose', 'module_review');
        formData.append('file', file);

        const xhr = new XMLHttpRequest();
        xhr.open('POST', '/seller/videos/upload', true);
        xhr.setRequestHeader('HX-Request', 'true');
        if (pWrap && pBar && statusText) {
          pWrap.classList.remove('hidden');
          pBar.style.width = '0%';
          statusText.textContent = 'Передача файла на видеошлюз…';
        }
        uploadBtn.disabled = true;

        xhr.upload.onprogress = (ev) => {
          if (ev.lengthComputable && pBar && statusText) {
            const pct = Math.min(100, Math.round((ev.loaded / ev.total) * 100));
            pBar.style.width = `${pct}%`;
            statusText.textContent = `Загрузка на видеошлюз: ${pct}%`;
          }
        };
        xhr.onload = () => {
          uploadBtn.disabled = false;
          if (xhr.status >= 200 && xhr.status < 300) {
            if (statusText) statusText.textContent = 'Файл принят в очередь видеошлюза. Ожидаем ссылку от хостинга…';
            fileInput.value = '';
            emitToast('Видео передано в очередь видеошлюза', 'success');
          } else {
            const msg = (xhr.responseText || '').slice(0, 180) || `Ошибка загрузки (HTTP ${xhr.status})`;
            if (statusText) statusText.textContent = msg;
            emitToast('Не удалось загрузить видео', 'error');
          }
        };
        xhr.onerror = () => {
          uploadBtn.disabled = false;
          if (statusText) statusText.textContent = 'Сетевой сбой при передаче видеофайла.';
          emitToast('Сетевой сбой при передаче видео', 'error');
        };
        xhr.send(formData);
      });
    }
  }
})();
