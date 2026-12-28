(() => {
  const box = document.querySelector('[data-batch]');
  if (!box) return;
  const get = (q) => box.querySelector(q);
  const el = (tag, text = '', cls = '') => {
    const n = document.createElement(tag);
    n.textContent = text;
    n.className = cls;
    return n;
  };
  const btn = (text, click) => {
    const b = el('button', text, 'admin-link');
    b.type = 'button';
    b.onclick = click;
    return b;
  };
  const MAX_BATCH = 120;
  const CHUNK_MAX_ROWS = 25;
  const CHUNK_MAX_BYTES = 380 * 1024;
  const CHUNK_SINGLE_HARD_BYTES = 1800 * 1024;
  const file = get('[type=file]'),
    status = get('[data-import-status]') || get('[role=status]'),
    claimStatus = get('[data-claim-status]'),
    addressHint = get('[data-address-hint]'),
    addressInput = get('[data-address]'),
    sourcesDetails = get('[data-sources]'),
    category = get('[data-category]'),
    source = get('[data-source]'),
    save = get('[data-start]'),
    startHint = get('[data-start-hint]'),
    fixSlugsBtn = get('[data-fix-slugs]'),
    rights = get('[data-rights]'),
    list = get('[data-rows-list]') || get('ol:not([data-steps])'),
    dropzone = get('[data-dropzone]'),
    bulkToolbar = get('[data-bulk-toolbar]'),
    selectedCountEl = get('[data-selected-count]'),
    bulkCatSelect = get('[data-bulk-cat]'),
    bulkCatApplyBtn = get('[data-bulk-cat-apply]'),
    resetPricesBtn = get('[data-reset-prices]'),
    bulkStatus = get('[data-bulk-status]'),
    filterWrap = get('[data-filter-wrap]'),
    filterInput = get('[data-filter-rows]'),
    filterClearBtn = get('[data-filter-clear]'),
    importMediaToggle = get('[data-import-media]'),
    importBrandedCoverToggle = get('[data-import-branded-cover]'),
    brandedCoverWrap = get('[data-branded-cover-wrap]'),
    brandedCoverHint = get('[data-branded-cover-hint]'),
    importExtraToggle = get('[data-import-extra]'),
    importEnrichToggle = get('[data-import-enrich]'),
    importAiSeoToggle = get('[data-import-ai-seo]'),
    trackerBox = get('[data-import-tracker]'),
    trackerHeadline = get('[data-tracker-headline]'),
    trackerDetail = get('[data-tracker-detail]'),
    trackerPct = get('[data-tracker-pct]'),
    trackerBar = get('[data-tracker-bar]'),
    trackerFill = get('[data-tracker-fill]'),
    trackerMetrics = get('[data-tracker-metrics]'),
    trackerCancel = get('[data-tracker-cancel]'),
    liveStopBtn = get('[data-live-stop]'),
    liveModeWrap = get('[data-live-mode-wrap]'),
    liveModeSelect = get('[data-live-mode]'),
    liveResumeBtn = get('[data-live-resume]'),
    liveCheckpointHint = get('[data-live-checkpoint-hint]'),
    bookmarkletLink = get('[data-bookmarklet-link]'),
    bookmarkletCopy = get('[data-bookmarklet-copy]'),
    browserJsonInput = get('[data-browser-json]'),
    browserJsonApply = get('[data-browser-json-apply]'),
    browserStatus = get('[data-browser-status]'),
    submitBar = get('[data-submit-bar]'),
    emptyReadiness = get('[data-empty-readiness]'),
    verifiedBar = get('[data-verified-bar]'),
    verifiedEmpty = get('[data-verified-empty]'),
    switchFilesBtn = get('[data-switch-files]'),
    tabPlatformCount = get('#tr-tab-platform-count'),
    stepItems = [...box.querySelectorAll('[data-step-item]')];
  let rows = [],
    ownModules = [],
    historyRows = [],
    historyFilter = 'all',
    hadActiveQueue = false,
    verifiedSourceCount = 0,
    streamedPreviewCount = 0,
    lastValidationMsg = '',
    scanTimer = null,
    scanAbort = null,
    historyMorphTimer = null,
    revision = 0,
    busy = false,
    timer,
    tick = 0;
  const transferBc = typeof BroadcastChannel === 'function' ? new BroadcastChannel('miro-transfer') : null;
  const broadcastTransferSync = (reason) => {
    try { transferBc?.postMessage({ type: 'sync', reason }); } catch {}
  };
  const syncStudioState = () => {
    const hasRows = rows.length > 0;
    if (submitBar) submitBar.hidden = !hasRows;
    if (emptyReadiness) emptyReadiness.hidden = hasRows || streamedPreviewCount > 0;
    if (verifiedBar) verifiedBar.hidden = verifiedSourceCount === 0;
    if (verifiedEmpty) verifiedEmpty.hidden = verifiedSourceCount > 0;
    if (tabPlatformCount) {
      tabPlatformCount.textContent = String(verifiedSourceCount);
      tabPlatformCount.hidden = verifiedSourceCount === 0;
    }
    if (stepItems.length) {
      const activeStep = hadActiveQueue ? 3 : hasRows ? 2 : 1;
      for (const item of stepItems) {
        const n = Number(item.dataset.stepItem || 0);
        item.dataset.stepState =
          n < activeStep || (n === 1 && verifiedSourceCount > 0 && activeStep > 1)
            ? 'done'
            : n === activeStep
              ? 'active'
              : 'pending';
      }
    }
  };
  const isBoxOpen = () => box.tagName !== 'DETAILS' || box.open;
  const tabBtns = [...box.querySelectorAll('[data-transfer-tab]')];
  const tabPanels = [...box.querySelectorAll('[data-transfer-panel]')];
  const activateTab = (name, focusTab = false) => {
    if (!tabBtns.length) return;
    const target = tabBtns.some((b) => b.dataset.transferTab === name) ? name : tabBtns[0].dataset.transferTab;
    for (const b of tabBtns) {
      const on = b.dataset.transferTab === target;
      b.setAttribute('aria-selected', String(on));
      b.tabIndex = on ? 0 : -1;
      if (on && focusTab) b.focus();
    }
    for (const p of tabPanels) {
      p.hidden = p.dataset.transferPanel !== target;
    }
    if (target === 'vcs' && typeof refreshVcs === 'function') refreshVcs();
  };
  for (let idx = 0; idx < tabBtns.length; idx += 1) {
    const tb = tabBtns[idx];
    tb.addEventListener('click', () => activateTab(tb.dataset.transferTab));
    tb.addEventListener('keydown', (ev) => {
      if (ev.key !== 'ArrowLeft' && ev.key !== 'ArrowRight' && ev.key !== 'Home' && ev.key !== 'End') return;
      ev.preventDefault();
      const nextIdx =
        ev.key === 'Home'
          ? 0
          : ev.key === 'End'
            ? tabBtns.length - 1
            : (idx + (ev.key === 'ArrowRight' ? 1 : -1) + tabBtns.length) % tabBtns.length;
      activateTab(tabBtns[nextIdx].dataset.transferTab, true);
    });
  }
  if (switchFilesBtn) {
    switchFilesBtn.addEventListener('click', () => activateTab('files', true));
  }
  box.hidden = false;
  syncStudioState();

  const setToneMsg = (node, msg, tone = '') => {
    if (!node) return;
    node.textContent = msg || '';
    if (tone && msg) node.dataset.tone = tone;
    else node.removeAttribute('data-tone');
  };
  const setStatus = (msg, tone = 'info') => setToneMsg(status, msg, tone);
  const setClaimStatus = (msg, tone = 'info') => setToneMsg(claimStatus, msg, tone);
  const setBulkStatus = (msg, tone = 'info') => {
    if (!bulkStatus) return;
    bulkStatus.hidden = !msg;
    setToneMsg(bulkStatus, msg, tone);
  };

  const armConfirmButton = (button, defaultLabel, confirmLabel, onConfirm) => {
    let armed = false;
    let disarmTimer = null;
    button.textContent = defaultLabel;
    button.onclick = (ev) => {
      ev.preventDefault();
      ev.stopPropagation();
      if (!armed) {
        armed = true;
        button.textContent = confirmLabel;
        disarmTimer = setTimeout(() => {
          armed = false;
          button.textContent = defaultLabel;
        }, 5000);
        return;
      }
      clearTimeout(disarmTimer);
      armed = false;
      button.textContent = defaultLabel;
      onConfirm();
    };
  };

  const copyTextWithFallback = async (
    text,
    buttonEl,
    defaultLabel,
    statusEl = claimStatus,
    successMsg = 'Код подтверждения скопирован в буфер обмена.',
  ) => {
    let copied = false;
    try {
      if (navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(text);
        copied = true;
      }
    } catch {
      copied = false;
    }
    if (!copied) {
      try {
        const ta = document.createElement('textarea');
        ta.value = text;
        ta.setAttribute('readonly', '');
        ta.style.position = 'fixed';
        ta.style.opacity = '0';
        document.body.append(ta);
        ta.select();
        copied = document.execCommand('copy');
        ta.remove();
      } catch {
        copied = false;
      }
    }
    if (copied) {
      if (buttonEl) {
        buttonEl.textContent = 'Скопировано ✓';
        setTimeout(() => {
          if (buttonEl.isConnected) buttonEl.textContent = defaultLabel;
        }, 2000);
      }
      setToneMsg(statusEl, successMsg, 'success');
    } else {
      setToneMsg(statusEl, 'Не удалось скопировать автоматически — выделите текст вручную.', 'warn');
    }
  };

  const brandedDefaultHint = brandedCoverHint?.textContent || '';
  const syncBrandedCoverToggle = () => {
    if (!importMediaToggle || !importBrandedCoverToggle) return;
    const on = importMediaToggle.checked;
    importBrandedCoverToggle.disabled = !on;
    if (brandedCoverWrap) brandedCoverWrap.style.opacity = on ? '' : '0.58';
    if (brandedCoverHint) {
      brandedCoverHint.textContent = on
        ? brandedDefaultHint
        : 'Для генерации фирменной обложки включите «Обложки и скриншоты в AVIF».';
    }
  };
  importMediaToggle?.addEventListener('change', syncBrandedCoverToggle);
  syncBrandedCoverToggle();

  const formatEtaRu = (sec) => {
    if (sec == null || !Number.isFinite(sec) || sec < 0) return '';
    if (sec === 0) return 'завершено';
    if (sec < 5) return 'почти готово';
    if (sec < 60) {
      const r = sec <= 15 ? Math.round(sec) : Math.round(sec / 5) * 5;
      return '~' + r + ' сек';
    }
    const mins = Math.floor(sec / 60);
    const rem = Math.round((sec % 60) / 10) * 10;
    if (rem >= 60) return '~' + (mins + 1) + ' мин';
    return rem === 0 || mins >= 5 ? '~' + mins + ' мин' : '~' + mins + ' мин ' + rem + ' сек';
  };

  const STAGE_ORDER = ['scanning', 'submitting', 'processing', 'done'];
  const updateTracker = (cfg) => {
    if (!trackerBox) return;
    if (!cfg || cfg.stage === 'idle') {
      trackerBox.hidden = true;
      return;
    }
    trackerBox.hidden = false;
    trackerBox.dataset.state = cfg.stage;
    trackerBox.dataset.indeterminate = cfg.indeterminate ? '1' : '0';
    if (trackerHeadline) trackerHeadline.textContent = cfg.headline || '';
    if (trackerDetail) trackerDetail.textContent = cfg.detail || '';
    const pct = Math.max(0, Math.min(100, Math.round(cfg.percent || 0)));
    if (trackerPct) trackerPct.textContent = cfg.indeterminate ? '…' : pct + '%';
    if (trackerBar) trackerBar.setAttribute('aria-valuenow', String(pct));
    if (trackerFill) {
      trackerFill.style.transform = cfg.indeterminate ? '' : 'scaleX(' + (pct / 100).toFixed(3) + ')';
    }
    const activeIdx =
      cfg.stage === 'cancelled'
        ? 2
        : STAGE_ORDER.indexOf(cfg.stage);
    for (const li of trackerBox.querySelectorAll('[data-tracker-stage]')) {
      const idx = STAGE_ORDER.indexOf(li.dataset.trackerStage);
      if (cfg.stage === 'done' || (activeIdx >= 0 && idx < activeIdx)) {
        li.dataset.status = 'done';
      } else if (idx === activeIdx) {
        li.dataset.status = 'active';
      } else {
        li.dataset.status = 'pending';
      }
    }
    if (trackerMetrics) {
      trackerMetrics.replaceChildren();
      for (const m of cfg.metrics || []) {
        trackerMetrics.append(el('span', m));
      }
    }
    if (trackerCancel) {
      trackerCancel.hidden = !cfg.cancelBatch;
      if (cfg.cancelBatch) {
        if (trackerCancel.dataset.boundBatch !== cfg.cancelBatch) {
          trackerCancel.dataset.boundBatch = cfg.cancelBatch;
          armConfirmButton(trackerCancel, 'Отменить остаток', 'Точно отменить?', () => {
            delete trackerCancel.dataset.boundBatch;
            send({ action: 'cancel', batch: cfg.cancelBatch });
          });
        }
      } else {
        delete trackerCancel.dataset.boundBatch;
        trackerCancel.onclick = null;
      }
    }
  };

  const isWarnHistoryRow = (r) => Boolean((r.notice || '').trim()) && r.phase !== 'cancelled';

  const groupHistoryBatches = (items) => {
    const map = new Map();
    for (const r of items) {
      const key = String(r.batch || 'default');
      if (!map.has(key)) map.set(key, []);
      map.get(key).push(r);
    }
    const groups = [];
    const nowSec = Math.floor(Date.now() / 1000);
    for (const [batch, listItems] of map.entries()) {
      let saved = 0, queued = 0, cancelled = 0, warnings = 0, mediaImported = 0, mediaTotal = 0;
      let startedAt = Infinity;
      for (const r of listItems) {
        if (r.phase === 'queued') queued += 1;
        else if (r.phase === 'cancelled') cancelled += 1;
        else saved += 1;
        if (isWarnHistoryRow(r)) warnings += 1;
        const mi = Number(r.media_imported || 0);
        const mt = Math.max(mi, Number(r.media_total || 0));
        mediaImported += mi;
        mediaTotal += mt;
        if (r.accepted_at && Number(r.accepted_at) < startedAt) startedAt = Number(r.accepted_at);
      }
      const total = listItems.length;
      const processed = saved + cancelled;
      const rowRatio = processed / Math.max(1, total);
      const mediaRatio = mediaTotal > 0 ? Math.min(1, mediaImported / mediaTotal) : rowRatio;
      const percent =
        queued > 0
          ? Math.min(98, Math.max(15, Math.round(15 + (rowRatio * 0.85 + mediaRatio * 0.15) * 83)))
          : 100;
      let etaSec = 0;
      if (queued > 0) {
        const elapsed = Number.isFinite(startedAt) ? Math.max(1, nowSec - startedAt) : 1;
        const perItem = processed >= 2 ? Math.min(25, Math.max(0.35, elapsed / processed)) : 1.4;
        const mediaRem = Math.max(0, mediaTotal - mediaImported);
        etaSec = Math.max(1, Math.round(queued * perItem + Math.min(mediaRem * 0.25, queued * 1.2)));
      }
      const stage = queued > 0 ? 'processing' : cancelled > 0 && saved === 0 ? 'cancelled' : 'done';
      groups.push({
        batch,
        startedAt: Number.isFinite(startedAt) ? startedAt : nowSec,
        total,
        saved,
        queued,
        cancelled,
        warnings,
        processed,
        percent,
        mediaImported,
        mediaTotal,
        etaSec,
        stage,
        rows: listItems,
      });
    }
    groups.sort((a, b) => b.startedAt - a.startedAt);
    return groups;
  };

  const renderGroupedHistory = () => {
    const history = get('[data-history]');
    if (!history) return;
    history.hidden = !historyRows.length;
    const container = history.querySelector('[data-history-batches]');
    if (!container) return;
    container.replaceChildren();
    const groups = groupHistoryBatches(historyRows);
    const totalWarnings = historyRows.filter(isWarnHistoryRow).length;
    const totalQueued = historyRows.filter((r) => r.phase === 'queued').length;
    for (const fbtn of history.querySelectorAll('[data-history-filter]')) {
      const mode = fbtn.dataset.historyFilter;
      fbtn.setAttribute('aria-pressed', String(mode === historyFilter));
      if (mode === 'warnings') {
        fbtn.textContent = totalWarnings > 0 ? 'С предупреждениями (' + totalWarnings + ')' : 'С предупреждениями';
      } else if (mode === 'queued') {
        fbtn.textContent = totalQueued > 0 ? 'В очереди (' + totalQueued + ')' : 'В очереди';
      }
    }
    groups.forEach((g, idx) => {
      const filteredRows = g.rows.filter((r) => {
        if (historyFilter === 'warnings') return isWarnHistoryRow(r);
        if (historyFilter === 'queued') return r.phase === 'queued';
        if (historyFilter === 'saved') return r.phase === 'saved' && !isWarnHistoryRow(r);
        return true;
      });
      if (historyFilter !== 'all' && !filteredRows.length) return;
      const card = el('details', '', 'import-batch-card');
      card.dataset.state = g.stage;
      if (idx === 0 || g.queued > 0 || historyFilter !== 'all') card.open = true;
      const summary = el('summary', '', 'import-batch-summary');
      const timeStr = new Date(g.startedAt * 1000).toLocaleTimeString('ru-RU', {
        hour: '2-digit',
        minute: '2-digit',
      });
      const left = el('div', '', 'min-w-0 flex-1');
      const headLine = el(
        'strong',
        'Партия от ' +
          timeStr +
          ' · ' +
          (g.queued > 0
            ? 'обработано ' + g.processed + ' из ' + g.total + ' (' + g.percent + '%)'
            : g.stage === 'cancelled'
              ? 'отменена (' + g.cancelled + ' из ' + g.total + ')'
              : 'готово ' + g.saved + ' из ' + g.total),
      );
      const metaParts = [];
      if (g.queued > 0) metaParts.push('в очереди: ' + g.queued);
      if (g.warnings > 0) metaParts.push('предупреждений: ' + g.warnings);
      if (g.mediaTotal > 0) metaParts.push('AVIF: ' + g.mediaImported + '/' + g.mediaTotal);
      if (g.queued > 0 && g.etaSec > 0) metaParts.push('осталось ' + formatEtaRu(g.etaSec));
      const metaEl = el('div', metaParts.join(' · ') || 'Все строки обработаны без замечаний', 'import-batch-meta');
      const miniTrack = el('div', '', 'import-batch-mini-track');
      const miniFill = el('div', '', 'import-batch-mini-fill');
      miniFill.style.transform = 'scaleX(' + (g.percent / 100).toFixed(3) + ')';
      miniTrack.append(miniFill);
      left.append(headLine, metaEl, miniTrack);
      summary.append(left);
      if (g.queued > 0) {
        const cBtn = el('button', 'Отменить остаток', 'import-tracker-cancel');
        cBtn.type = 'button';
        armConfirmButton(cBtn, 'Отменить остаток', 'Точно отменить?', () =>
          send({ action: 'cancel', batch: g.batch }),
        );
        summary.append(cBtn);
      }
      card.append(summary);

      const ul = el('ul', '', 'import-batch-rows');
      for (const r of filteredRows) {
        const li = el('li', '', 'import-batch-row');
        const info = el('div', '', 'min-w-0 flex-1');
        info.append(el('span', r.title, 'font-medium wrap-anywhere'));
        const statusText =
          r.notice ||
          { queued: 'В очереди', saved: 'Черновик создан', cancelled: 'Отменено' }[r.phase] ||
          r.phase;
        const mi = Number(r.media_imported || 0);
        const mt = Number(r.media_total || 0);
        const mediaText =
          (mi > 0 ? ' · AVIF: ' + mi + (mt > mi ? '/' + mt : '') : mt > 0 && r.phase === 'queued' ? ' · AVIF в очереди: ' + mt : '')
          + (r.branded_cover ? ' · Обложка 1280×720' : '')
          + (r.enrich_factual && r.phase === 'saved' ? ' · Факты + FAQ' : '')
          + (r.ai_seo_status === 'applied' ? ' · SEO-ИИ ✓' : r.ai_seo_status === 'needs_review' ? ' · SEO-ИИ: проверить' : r.ai_seo_status === 'queued' && r.phase === 'saved' ? ' · SEO-ИИ в очереди' : '');
        const tone = isWarnHistoryRow(r)
          ? 'warn'
          : r.phase === 'queued'
            ? 'queued'
            : r.phase === 'cancelled'
              ? 'cancelled'
              : 'saved';
        const stEl = el('div', statusText + mediaText, 'import-row-status');
        stEl.dataset.tone = tone;
        info.append(stEl);
        li.append(info);
        if (r.module) {
          const actions = el('div', '', 'flex flex-wrap items-center gap-2 shrink-0');
          if (vcsBox && vcsModule) {
            const ghBtn = btn('GitHub', () => {
              if (tabBtns.length) activateTab('vcs'); else if (vcsBox.tagName === 'DETAILS') vcsBox.open = true;
              vcsModule.value = r.module;
              if (vcsModulePick) vcsModulePick.value = r.module;
              vcsBox.scrollIntoView({ behavior: 'smooth', block: 'nearest' });
              vcsRepo?.focus();
            });
            ghBtn.title = 'Подключить синхронизацию релизов и docs/ с GitHub / GitLab';
            actions.append(ghBtn);
          }
          const a = el('a', 'Открыть →', 'admin-link shrink-0');
          a.href = '/seller/modules/' + encodeURIComponent(r.module);
          actions.append(a);
          li.append(actions);
        }
        ul.append(li);
      }
      card.append(ul);
      container.append(card);
    });
    if (!container.children.length && historyRows.length) {
      container.append(el('p', 'По выбранному фильтру строк нет.', 'text-sm text-(--muted) py-2'));
    }
  };

  const syncHistoryFilterButtons = (fragEl) => {
    const history = get('[data-history]');
    if (!history) return;
    const totalRows = Number(fragEl?.dataset?.totalRows || historyRows.length || 0);
    const totalWarnings = Number(fragEl?.dataset?.totalWarnings || 0);
    const totalQueued = Number(fragEl?.dataset?.totalQueued || 0);
    const activeMode = fragEl?.dataset?.historyFilter || historyFilter;
    historyFilter = activeMode;
    history.hidden = totalRows <= 0;
    for (const fbtn of history.querySelectorAll('[data-history-filter]')) {
      const mode = fbtn.dataset.historyFilter;
      fbtn.setAttribute('aria-pressed', String(mode === activeMode));
      if (mode === 'warnings') {
        fbtn.textContent = totalWarnings > 0 ? 'С предупреждениями (' + totalWarnings + ')' : 'С предупреждениями';
      } else if (mode === 'queued') {
        fbtn.textContent = totalQueued > 0 ? 'В очереди (' + totalQueued + ')' : 'В очереди';
      }
    }
  };

  const syncVcsPickFromHistoryDom = () => {
    if (!vcsModulePick) return;
    const nodes = box.querySelectorAll('[data-history-module-id]');
    if (!nodes.length) return;
    const prevPick = vcsModulePick.value;
    const seenMod = new Set();
    vcsModulePick.length = 1;
    for (const node of nodes) {
      const mid = node.dataset.historyModuleId;
      if (!mid || seenMod.has(mid)) continue;
      seenMod.add(mid);
      vcsModulePick.add(new Option(node.dataset.historyModuleTitle || mid, mid));
    }
    if (prevPick) vcsModulePick.value = prevPick;
  };

  const refreshHistoryFragment = () => {
    const target = document.getElementById('import-history-fragment');
    if (!target || typeof window.htmx?.ajax !== 'function') {
      return false;
    }
    window.htmx.ajax(
      'GET',
      '/seller/imports/history-fragment?filter=' + encodeURIComponent(historyFilter || 'all'),
      {
        target: '#import-history-fragment',
        swap: 'outerMorph transition:true',
      },
    );
    return true;
  };

  const scheduleHistoryMorph = () => {
    if (historyMorphTimer !== null) return;
    historyMorphTimer = window.setTimeout(() => {
      historyMorphTimer = null;
      if (!isBoxOpen() || document.hidden) return;
      if (!refreshHistoryFragment()) refresh();
    }, 650);
  };

  for (const fbtn of box.querySelectorAll('[data-history-filter]')) {
    fbtn.addEventListener('click', () => {
      historyFilter = fbtn.dataset.historyFilter || 'all';
      for (const b of box.querySelectorAll('[data-history-filter]')) {
        b.setAttribute('aria-pressed', String(b === fbtn));
      }
      if (!fbtn.hasAttribute('hx-get') || typeof window.htmx?.ajax !== 'function') {
        renderGroupedHistory();
      }
    });
  }

  document.addEventListener('htmx:after:swap', (ev) => {
    const swapped = ev?.detail?.target || ev?.target;
    const isHistoryTarget =
      swapped?.id === 'import-history-fragment' ||
      Boolean(ev?.detail?.elt?.dataset?.historyFilter);
    if (!isHistoryTarget) return;
    const frag = document.getElementById('import-history-fragment');
    if (frag) {
      syncHistoryFilterButtons(frag);
      syncVcsPickFromHistoryDom();
    }
  });

  box.addEventListener('click', (ev) => {
    const ghBtn = ev.target?.closest?.('[data-vcs-connect-module]');
    if (ghBtn && vcsBox && vcsModule) {
      ev.preventDefault();
      if (tabBtns.length) activateTab('vcs');
      else if (vcsBox.tagName === 'DETAILS') vcsBox.open = true;
      vcsModule.value = ghBtn.dataset.vcsConnectModule || '';
      if (vcsModulePick) vcsModulePick.value = vcsModule.value;
      vcsBox.scrollIntoView({ behavior: 'smooth', block: 'nearest' });
      vcsRepo?.focus();
      return;
    }
    const cancelBtn = ev.target?.closest?.('[data-cancel-batch]');
    if (cancelBtn && cancelBtn.dataset.cancelBatch) {
      ev.preventDefault();
      ev.stopPropagation();
      if (cancelBtn.dataset.armed !== '1') {
        cancelBtn.dataset.armed = '1';
        cancelBtn.dataset.origLabel = cancelBtn.textContent || 'Отменить остаток';
        cancelBtn.textContent = 'Точно отменить?';
        window.setTimeout(() => {
          if (!cancelBtn.isConnected || cancelBtn.dataset.armed !== '1') return;
          cancelBtn.dataset.armed = '0';
          cancelBtn.textContent = cancelBtn.dataset.origLabel || 'Отменить остаток';
        }, 5000);
        return;
      }
      cancelBtn.dataset.armed = '0';
      cancelBtn.disabled = true;
      send({ action: 'cancel', batch: cancelBtn.dataset.cancelBatch });
    }
  });

  const readError = async (res, fallback) => {
    try {
      const data = await res.json();
      const msg = data?.error || data?.message;
      if (typeof msg === 'string' && msg.trim() && msg.length <= 240) return msg.trim();
    } catch {
      // ignore non-JSON body
    }
    return fallback;
  };

  const formatPriceBadge = (raw) => {
    const n = Number(String(raw).replace(',', '.'));
    return n === 0
      ? 'Бесплатно'
      : n.toLocaleString('ru-RU') + '\u00a0₽';
  };

  const download = (csvMode) => {
    const row = {
      slug: 'demo-delivery',
      title: 'Расчёт доставки',
      summary: 'Срок доставки в корзине.',
      content: 'Выберите регион и способ доставки.',
      price: '1200.00',
    };
    const a = el('a');
    a.href = URL.createObjectURL(
      new Blob([
        csvMode
          ? '\uFEFF' +
            Object.keys(row).join(';') +
            '\r\n' +
            Object.values(row).join(';')
          : JSON.stringify([row], null, 2),
      ]),
    );
    a.download = 'modules.' + (csvMode ? 'csv' : 'json');
    a.click();
    setTimeout(() => URL.revokeObjectURL(a.href), 1000);
  };
  get('[data-example]').onclick = () => download(false);
  get('[data-csv]').onclick = () => download(true);

  function csv(text) {
    const cleanText = text.replace(/^\uFEFF/, '');
    const delimiter = cleanText.split(/\r?\n/, 1)[0].includes(';') ? ';' : ',';
    const result = [];
    let row = [],
      value = '',
      quoted = false,
      closed = false;
    for (let i = 0; i < cleanText.length; i++) {
      const c = cleanText[i];
      if (quoted) {
        if (c !== '"') value += c;
        else if (cleanText[i + 1] === '"') {
          value += c;
          i++;
        } else {
          quoted = false;
          closed = true;
        }
      } else if (c === delimiter || c === '\n' || c === '\r') {
        row.push(value);
        value = '';
        closed = false;
        if (row.length > 30) throw Error();
        if (c !== delimiter) {
          if (row.some(Boolean)) result.push(row);
          row = [];
          if (result.length > MAX_BATCH + 1) throw Error();
        }
      } else if (c === '"' && !value && !closed) quoted = true;
      else if (c === '"' || closed) throw Error();
      else value += c;
    }
    if (quoted) throw Error('csv_quote');
    if (value || row.length) result.push([...row, value]);
    if (!result.length) throw Error('csv_empty');
    const keys = result.shift().map((x) => x.trim());
    if (!keys.length || new Set(keys).size !== keys.length) throw Error('csv_headers');
    return result.map((values) => {
      if (values.length !== keys.length) throw Error('csv_columns');
      return Object.fromEntries(keys.map((key, i) => [key, values[i]]));
    });
  }

  function update() {
    const selected = rows.filter((r) => r.check.checked);
    const visibleRows = rows.filter((r) => r.li && !r.li.hidden);
    const slugCounts = new Map();
    for (const r of selected) {
      slugCounts.set(r.item.slug, (slugCounts.get(r.item.slug) || 0) + 1);
    }
    let slugConflictCount = 0;
    let duplicateSlug = '';
    let badTitleCount = 0;
    let missingCatCount = 0;
    let priceModified = false;

    for (const r of rows) {
      const isSelected = r.check.checked;
      const badSlugFormat = !/^[a-z0-9]+(-[a-z0-9]+)*$/.test(r.item.slug);
      const isDupSlug = isSelected && (slugCounts.get(r.item.slug) || 0) > 1;
      const isBadTitle = !r.item.title || r.item.title.trim().length < 3 || r.item.title.trim().length > 160;
      const isMissingCat = !r.cat.value && !category.value;
      if (r.originalPrice != null && r.item.price !== r.originalPrice) priceModified = true;

      if (isSelected && (badSlugFormat || isDupSlug)) {
        slugConflictCount++;
        if (!duplicateSlug) duplicateSlug = r.item.slug;
      }
      if (isSelected && isBadTitle) badTitleCount++;
      if (isSelected && isMissingCat) missingCatCount++;

      if (r.li) {
        if (isSelected && (badSlugFormat || isDupSlug || isBadTitle)) {
          r.li.dataset.rowError = isBadTitle ? 'title' : 'slug';
        } else {
          r.li.removeAttribute('data-row-error');
        }
        if (isSelected && isMissingCat && !r.li.dataset.rowError) {
          r.li.dataset.rowWarn = 'category';
        } else {
          r.li.removeAttribute('data-row-warn');
        }
      }
      if (r.errorChip) {
        if (isSelected && isDupSlug) {
          r.errorChip.hidden = false;
          r.errorChip.textContent = 'Дубликат slug';
          r.errorChip.dataset.tone = 'error';
        } else if (isSelected && badSlugFormat) {
          r.errorChip.hidden = false;
          r.errorChip.textContent = 'Неверный slug';
          r.errorChip.dataset.tone = 'error';
        } else if (isSelected && isBadTitle) {
          r.errorChip.hidden = false;
          r.errorChip.textContent = 'Название < 3 симв.';
          r.errorChip.dataset.tone = 'error';
        } else if (isSelected && isMissingCat) {
          r.errorChip.hidden = false;
          r.errorChip.textContent = 'Нужен раздел';
          r.errorChip.dataset.tone = 'warn';
        } else {
          r.errorChip.hidden = true;
          r.errorChip.textContent = '';
        }
      }
    }

    if (bulkToolbar) bulkToolbar.hidden = rows.length === 0;
    if (filterWrap) filterWrap.hidden = rows.length <= 8;
    if (filterClearBtn) filterClearBtn.hidden = !filterInput?.value?.trim();
    if (resetPricesBtn) resetPricesBtn.hidden = !priceModified;
    if (fixSlugsBtn) fixSlugsBtn.hidden = slugConflictCount === 0;
    if (selectedCountEl) {
      const hiddenCount = rows.length - visibleRows.length;
      selectedCountEl.textContent =
        'Выбрано: ' +
        selected.length +
        ' из ' +
        rows.length +
        (hiddenCount > 0 ? ' (скрыто: ' + hiddenCount + ')' : '');
    }

    save.disabled =
      busy ||
      !rights.checked ||
      !selected.length ||
      slugConflictCount > 0 ||
      badTitleCount > 0 ||
      missingCatCount > 0;
    save.textContent = busy
      ? 'Отправляем…'
      : 'Создать черновики' + (selected.length ? ' · ' + selected.length : '');

    let hint = '';
    if (rows.length > 0 && !busy) {
      if (!selected.length) hint = 'Отметьте хотя бы одну карточку для переноса.';
      else if (slugConflictCount > 0) hint = 'Исправьте дубликаты или ошибки slug (' + slugConflictCount + ').';
      else if (badTitleCount > 0) hint = 'Проверьте названия отмеченных карточек (3–160 символов).';
      else if (missingCatCount > 0) hint = 'Укажите раздел по умолчанию или для каждой отмеченной карточки (' + missingCatCount + ').';
      else if (!rights.checked) hint = 'Отметьте подтверждение прав слева, чтобы запустить импорт.';
    }
    if (startHint) {
      startHint.textContent = hint;
      startHint.dataset.tone = slugConflictCount || badTitleCount ? 'error' : missingCatCount ? 'warn' : '';
    }

    if (slugConflictCount > 0 && selected.length) {
      lastValidationMsg =
        'Проверьте адреса карточек (slug): найдено совпадение или недопустимый адрес «' +
        duplicateSlug +
        '». Нажмите «Автоисправить дубликаты slug» или измените вручную.';
      setStatus(lastValidationMsg, 'error');
    } else if (badTitleCount > 0 && selected.length) {
      lastValidationMsg =
        'Проверьте названия отмеченных карточек (должны быть от 3 до 160 символов).';
      setStatus(lastValidationMsg, 'error');
    } else if (missingCatCount > 0 && selected.length) {
      lastValidationMsg =
        'Выберите «Раздел каталога по умолчанию» или назначьте раздел для ' +
        missingCatCount +
        ' отмеченных карточек.';
      setStatus(lastValidationMsg, 'warn');
    } else if (lastValidationMsg && status.textContent === lastValidationMsg) {
      lastValidationMsg = '';
      setStatus(rows.length ? 'Готово к созданию черновиков: ' + selected.length + ' шт.' : '', 'success');
    }
    syncStudioState();
  }
  box.addEventListener('change', update);
  const applyRowFilter = () => {
    const q = (filterInput?.value || '').trim().toLowerCase();
    for (const r of rows) {
      if (!r.li) continue;
      r.li.hidden =
        Boolean(q) &&
        !r.item.title.toLowerCase().includes(q) &&
        !r.item.slug.toLowerCase().includes(q);
    }
    update();
  };
  if (filterInput) filterInput.oninput = applyRowFilter;
  if (filterClearBtn && filterInput) {
    filterClearBtn.onclick = () => {
      filterInput.value = '';
      applyRowFilter();
      filterInput.focus();
    };
  }

  const live = get('[data-live]');
  const normalizeClaimAddress = (raw) => {
    const trimmed = String(raw || '').trim();
    if (!trimmed) return { ok: false, error: 'Укажите ссылку на профиль автора.' };
    const withScheme = /^https?:\/\//i.test(trimmed) ? trimmed : 'https://' + trimmed;
    let u;
    try {
      u = new URL(withScheme);
    } catch {
      return { ok: false, error: 'Некорректный формат URL. Укажите полную HTTPS-ссылку на профиль автора, например https://example-catalog.ru/author.' };
    }
    const knownHosts = new Set([
      'liveopencart.ru',
      'www.liveopencart.ru',
      'prodelo.biz',
      'www.prodelo.biz',
      'opencartforum.com',
      'www.opencartforum.com',
      'opencart.com',
      'www.opencart.com',
    ]);
    if (u.protocol === 'http:' && knownHosts.has(u.hostname.toLowerCase())) {
      u.protocol = 'https:';
    }
    if (u.protocol !== 'https:') {
      return { ok: false, error: 'Используйте защищённый HTTPS-адрес профиля.' };
    }
    const host = u.hostname.toLowerCase();
    if (host === 'liveopencart.ru' || host === 'www.liveopencart.ru') {
      const cleanPath = u.pathname.replace(/\/+$/, '');
      if (cleanPath.startsWith('/opencart-moduli-shablony')) {
        return {
          ok: false,
          error:
            'Вы вставили ссылку на отдельную карточку модуля, а не на страницу со списком всех ваших разработок. Откройте страницу профиля автора («Все товары автора»).',
        };
      }
      const allowedBrowseParams = new Set(['page', 'sort', 'order', 'limit']);
      const unknownParams = [...u.searchParams.keys()].filter((k) => !allowedBrowseParams.has(k));
      if (unknownParams.length) {
        return { ok: false, error: 'Уберите лишние GET-параметры из ссылки на профиль автора.' };
      }
      return { ok: true, address: 'https://liveopencart.ru' + cleanPath };
    }
    if (host === 'prodelo.biz' || host === 'www.prodelo.biz') {
      const cleanPath = u.pathname.replace(/\/+$/, '');
      if (
        cleanPath === '/moduli-opencart' ||
        cleanPath.startsWith('/moduli-opencart/') ||
        cleanPath === '/shabloni-opencart' ||
        cleanPath.startsWith('/shabloni-opencart/') ||
        cleanPath.startsWith('/uslugi-opencart') ||
        cleanPath.startsWith('/gotoviy-internet-magazin-opencart') ||
        cleanPath === '/terms-dlya-avtorov' ||
        cleanPath === '/warranty' ||
        cleanPath === '/vashi-obzory-na-nashem-kanale'
      ) {
        return {
          ok: false,
          error:
            'Вы вставили ссылку на модуль, раздел или услугу, а не на страницу профиля автора. Кликните по имени автора в карточке модуля и скопируйте адрес страницы профиля.',
        };
      }
      const allowedBrowseParams = new Set(['page', 'sort', 'order', 'limit']);
      const unknownParams = [...u.searchParams.keys()].filter((k) => !allowedBrowseParams.has(k));
      if (unknownParams.length) {
        return { ok: false, error: 'Уберите лишние GET-параметры из ссылки на профиль автора.' };
      }
      return { ok: true, address: 'https://prodelo.biz' + cleanPath };
    }
    if (host === 'opencartforum.com' || host === 'www.opencartforum.com') {
      const cleanPath = u.pathname.replace(/\/+$/, '').replace(/\/content(?:\/page\/\d+)?$/i, '');
      if (cleanPath.startsWith('/files/file/')) {
        return {
          ok: false,
          error:
            'Вы вставили ссылку на отдельный файл, а не на страницу профиля автора. Укажите адрес страницы профиля со списком ваших публикаций (/profile/<id-имя>).',
        };
      }
      return { ok: true, address: 'https://opencartforum.com' + cleanPath };
    }
    if (host === 'www.opencart.com' || host === 'opencart.com') {
      const route = u.searchParams.get('route') || '';
      const rawMember = (u.searchParams.get('filter_member') || '').trim().replace(/\s+/g, ' ');
      if (route === 'marketplace/extension/info' || route === 'extension/extension/info') {
        return {
          ok: false,
          error:
            'Вы вставили ссылку на отдельную карточку расширения. Откройте страницу списка всех ваших расширений (адрес с параметром filter_member=<имя>).',
        };
      }
      if (
        u.pathname === '/index.php' &&
        route === 'marketplace/extension' &&
        /^[A-Za-z0-9_.\- ]{2,80}$/.test(rawMember) &&
        !rawMember.includes('..')
      ) {
        return {
          ok: true,
          address:
            'https://www.opencart.com/index.php?route=marketplace/extension&filter_member=' +
            rawMember.replace(/ /g, '%20'),
        };
      }
      return {
        ok: false,
        error:
          'Укажите ссылку на страницу списка всех расширений автора (с параметром filter_member=<имя>).',
      };
    }
    return { ok: true, address: u.toString() };
  };

  const sourceKindKey = (addr) => {
    if (!addr) return '';
    if (addr.startsWith('https://liveopencart.ru/') || addr.startsWith('https://www.liveopencart.ru/'))
      return 'catalog_a';
    if (addr.startsWith('https://prodelo.biz/') || addr.startsWith('https://www.prodelo.biz/'))
      return 'catalog_b';
    if (addr.startsWith('https://opencartforum.com/profile/') || addr.startsWith('https://www.opencartforum.com/profile/'))
      return 'forum';
    if (
      addr.startsWith('https://www.opencart.com/index.php?route=marketplace/extension&filter_member=') ||
      addr.startsWith('https://opencart.com/index.php?route=marketplace/extension&filter_member=')
    )
      return 'global';
    return '';
  };
  const sourceKindLabel = (addr) => {
    const key = sourceKindKey(addr);
    if (!key) return '';
    if (key === 'forum') return 'Форум модулей';
    if (key === 'global') return 'Международный каталог';
    return 'Внешний каталог';
  };
  const formatSourceOptionLabel = (addr) => {
    const key = sourceKindKey(addr);
    if (!key) return addr;
    try {
      const u = new URL(addr);
      const host = u.hostname.replace(/^www\./, '');
      if (key === 'global') {
        const member = u.searchParams.get('filter_member') || '';
        return member ? host + ' · ' + member : host;
      }
      const seg = u.pathname.replace(/^\/+|\/+$/g, '').replace(/^profile\//, '');
      return seg ? host + ' · ' + seg : host;
    } catch {
      return addr;
    }
  };
  const selectedSourceUrl = () => {
    const opt = source.selectedOptions[0];
    return opt?.dataset?.url || opt?.text || '';
  };
  let activeCheckpoint = null;
  let checkpointReqSeq = 0;

  const hideCheckpointUi = () => {
    activeCheckpoint = null;
    if (liveResumeBtn) liveResumeBtn.hidden = true;
    if (liveCheckpointHint) {
      liveCheckpointHint.hidden = true;
      liveCheckpointHint.textContent = '';
    }
  };

  async function checkSourceCheckpoint(sourceId) {
    const reqId = ++checkpointReqSeq;
    if (!sourceId || !sourceKindLabel(selectedSourceUrl())) {
      hideCheckpointUi();
      return;
    }
    try {
      const r = await fetch(
        '/seller/imports/checkpoint?source=' + encodeURIComponent(sourceId),
        { cache: 'no-store', redirect: 'error' },
      );
      if (reqId !== checkpointReqSeq || source.value !== sourceId) return;
      if (!r.ok) {
        hideCheckpointUi();
        return;
      }
      const data = await r.json();
      const cp = data?.checkpoint;
      if (!cp || !cp.total) {
        hideCheckpointUi();
        return;
      }
      activeCheckpoint = cp;
      const doneCount = Number(cp.next_index || cp.parsed_count || 0);
      const totalCount = Number(cp.total || 0);
      const retrySecs = Number(cp.retry_after_secs || 0);
      if (liveResumeBtn) {
        liveResumeBtn.hidden = false;
        liveResumeBtn.disabled = retrySecs > 0;
        liveResumeBtn.textContent =
          retrySecs > 0
            ? 'Повторить через ~' + retrySecs + ' сек'
            : 'Продолжить с сохранённого места (' + doneCount + '/' + totalCount + ')';
      }
      if (liveCheckpointHint) {
        liveCheckpointHint.hidden = false;
        const reasonPart = cp.pause_reason ? ' · ' + String(cp.pause_reason) : '';
        const waitPart =
          retrySecs > 0
            ? ' Подождите примерно ' + retrySecs + ' сек перед продолжением.'
            : ' Можно продолжить с места остановки без повторного обхода загруженных карточек.';
        liveCheckpointHint.textContent =
          'Найдена пауза: обработано ' +
          doneCount +
          ' из ' +
          totalCount +
          '.' +
          reasonPart +
          waitPart;
      }
      if (retrySecs > 0 && retrySecs <= 120) {
        setTimeout(() => {
          if (reqId === checkpointReqSeq && source.value === sourceId) {
            checkSourceCheckpoint(sourceId);
          }
        }, (retrySecs + 1) * 1000);
      }
    } catch {
      if (reqId === checkpointReqSeq) hideCheckpointUi();
    }
  }

  function showLive() {
    const label = sourceKindLabel(selectedSourceUrl());
    live.hidden = !label;
    if (liveModeWrap) liveModeWrap.hidden = !label;
    if (label) {
      live.textContent = 'Найти модули (' + label + ')';
      checkSourceCheckpoint(source.value);
    } else {
      hideCheckpointUi();
    }
  }

  if (addressInput && addressHint) {
    addressInput.addEventListener('input', () => {
      const val = addressInput.value.trim();
      const label = sourceKindLabel(val);
      if (label) {
        addressHint.textContent = 'Распознан формат источника: ' + label + '. Нажмите «Проверить» для подтверждения прав автора.';
      } else {
        addressHint.textContent = 'Вставьте адрес страницы со списком ваших разработок с любого популярного каталога, форума OpenCart или личного сайта — формат распознаётся автоматически.';
      }
    });
  }

  function clear() {
    for (const node of [
      rights.closest('label'),
      category.closest('label'),
      save,
    ])
      node.hidden = false;
    ++revision;
    rows = [];
    ownModules = [];
    streamedPreviewCount = 0;
    if (filterInput) filterInput.value = '';
    list.replaceChildren();
    rights.checked = false;
    update();
  }

  source.onchange = () => {
    clear();
    file.value = '';
    showLive();
    setStatus('', '');
  };

  const applyLiveScanData = (data, seq) => {
    if (revision !== seq) return;
    if (!data?.modules?.length) {
      setStatus(
        data?.total
          ? 'Не удалось разобрать карточки (возможно, площадка временно ограничила доступ). Воспользуйтесь переносом через .ocmod.zip или Консьержа.'
          : 'На страницах профиля нет доступных модулей.',
        data?.total ? 'warn' : 'info',
      );
      updateTracker({ stage: 'idle' });
      return;
    }
    ownModules = Array.isArray(data.own_modules) ? data.own_modules : [];
    display(data.modules, true);
    const batchLimit = Number(data.batch_limit || MAX_BATCH);
    const pagesPart = data.pages_scanned > 1 ? ' Страниц — ' + data.pages_scanned + ' ·' : '';
    const cachePart = Number(data.cache_hits || 0) > 0 ? ' Кэш/304 — ' + Number(data.cache_hits) + ' ·' : '';
    const resumePart = Number(data.resumed_from || 0) > 0 ? ' Продолжено с #' + (Number(data.resumed_from) + 1) + ' ·' : '';
    const truncPart = data.truncated ? ' Показаны первые ' + batchLimit + ' модулей профиля ·' : '';
    const pausePart = data.paused_early
      ? ' Сканирование поставлено на паузу: ' + (data.pause_reason || 'площадка ограничила запросы') + '.'
      : '';
    const errs = Array.isArray(data.errors) ? data.errors : [];
    setStatus(
      status.textContent +
        pagesPart +
        resumePart +
        cachePart +
        truncPart +
        ' Ссылок — ' +
        data.total +
        ' · ошибок — ' +
        errs.length +
        ' · пропущено — ' +
        data.skipped +
        '.' +
        pausePart,
      data.paused_early || errs.length ? 'warn' : 'info',
    );
    const metrics = [
      'Страниц просканировано: ' + (data.pages_scanned || 1),
      'Разобрано карточек: ' + data.modules.length,
      errs.length ? 'Ошибок чтения: ' + errs.length : 'Ошибок чтения: 0',
    ];
    if (Number(data.cache_hits || 0) > 0) {
      metrics.push('Кэш/304: ' + Number(data.cache_hits));
    }
    updateTracker({
      stage: 'submitting',
      percent: data.paused_early ? Math.max(8, Math.round((data.modules.length / Math.max(1, data.total)) * 100)) : 8,
      headline: data.paused_early
        ? 'Пауза сканирования: сохранено ' + data.modules.length + ' из ' + data.total
        : 'Профиль разобран: найдено ' + data.modules.length + ' модулей',
      detail: data.paused_early
        ? (data.pause_reason || 'Прогресс сохранён') + ' — можно продолжить позже или создать черновики из загруженных.'
        : 'Проверьте выбранные строки и нажмите «Создать черновики» — очередь запустится автоматически.',
      metrics,
    });
    if (data.paused_early) {
      checkSourceCheckpoint(source.value);
    } else {
      hideCheckpointUi();
    }
    if (data.truncated) {
      const truncLi = el('li', '', 'border-t py-3 text-xs');
      const boxInfo = el('div', '', 'rounded-lg border border-blue-200 bg-blue-50/70 p-3 space-y-2 text-blue-950');
      boxInfo.append(
        el(
          'p',
          'В этом профиле больше ' +
            batchLimit +
            ' модулей. Сейчас загружена партия из ' +
            batchLimit +
            ' карточек — после переноса можно повторить импорт или передать остаток команде площадки через Консьержа.',
        ),
      );
      if (openConciergeBtn) {
        boxInfo.append(btn('Перенести весь каталог через Консьержа', () => openConciergeBtn.click()));
      }
      truncLi.append(boxInfo);
      list.append(truncLi);
    }
    const errDetails = Array.isArray(data.error_details)
      ? data.error_details
      : errs.map((u) => ({ url: u, reason: 'Не удалось прочитать карточку' }));
    if (errDetails.length || data.skipped > 0) {
      const errLi = el('li', '', 'border-t py-3 text-xs');
      const det = el('details', '', 'rounded-lg border border-amber-200 bg-amber-50/70 p-3 space-y-2');
      det.append(
        el(
          'summary',
          'Карточки с ошибкой чтения (' + errDetails.length + ') или пропущенные по лимиту (' + data.skipped + ')',
          'cursor-pointer font-semibold text-amber-950',
        ),
      );
      const ul = el('ul', '', 'list-disc pl-4 space-y-1 text-amber-900');
      for (const item of errDetails.slice(0, 15)) {
        ul.append(el('li', String(item.url || '') + ' — ' + String(item.reason || 'Ошибка')));
      }
      det.append(ul);
      if (openConciergeBtn) {
        det.append(
          btn('Перенести пропущенные через Консьержа', () => openConciergeBtn.click()),
        );
      }
      errLi.append(det);
      list.append(errLi);
    }
  };

  if (liveStopBtn) {
    liveStopBtn.onclick = () => {
      if (scanAbort) {
        scanAbort.abort();
        scanAbort = null;
      }
      liveStopBtn.hidden = true;
      clearInterval(scanTimer);
      scanTimer = null;
      setStatus('Сканирование профиля остановлено. Если часть карточек успела загрузиться, продолжить можно с сохранённого места.', 'info');
      updateTracker({ stage: 'idle' });
      live.disabled = false;
      checkSourceCheckpoint(source.value);
    };
  }

  async function startLiveScan(resume = false) {
    const selectedMode = liveModeSelect?.value === 'quick' ? 'quick' : 'careful';
    const modeMaxLabel = selectedMode === 'quick' ? 'до 20 модулей, до 2 страниц' : 'до 120 модулей, до 8 страниц';
    clear();
    file.value = '';
    const seq = revision;
    live.disabled = true;
    if (liveResumeBtn) liveResumeBtn.disabled = true;
    if (scanAbort) scanAbort.abort();
    scanAbort = new AbortController();
    const signal = scanAbort.signal;
    if (liveStopBtn) liveStopBtn.hidden = false;
    const scanStartedAt = Date.now();
    let streamState = {
      phase: 'listing',
      page: 1,
      found: 0,
      total: 0,
      done: 0,
      ok: 0,
      errors: 0,
      cacheHits: 0,
      resumedFrom: 0,
      waitSecs: 0,
      pausedReason: '',
      title: '',
    };
    const renderScanTick = () => {
      const elapsed = Math.floor((Date.now() - scanStartedAt) / 1000);
      if (streamState.phase === 'cards' && streamState.total > 0) {
        const pct = Math.max(4, Math.min(99, Math.round((streamState.done / streamState.total) * 100)));
        const remItems = Math.max(0, streamState.done - streamState.resumedFrom);
        const eta =
          remItems >= 2
            ? formatEtaRu(Math.round(((streamState.total - streamState.done) * Math.max(0.25, elapsed / remItems))))
            : '';
        const waitSuffix = streamState.waitSecs > 0 ? ' · пауза ~' + streamState.waitSecs + ' сек для бережной загрузки' : '';
        const resumeSuffix = streamState.resumedFrom > 0 ? ' · продолжение с #' + (streamState.resumedFrom + 1) : '';
        const metrics = [
          'Разобрано: ' + streamState.ok + ' / ' + streamState.total,
          streamState.errors ? 'Ошибок: ' + streamState.errors : 'Ошибок: 0',
          'Страниц: ' + streamState.page,
        ];
        if (streamState.cacheHits > 0) {
          metrics.push('Кэш/304: ' + streamState.cacheHits);
        }
        updateTracker({
          stage: 'scanning',
          indeterminate: false,
          percent: pct,
          headline: 'Загружаем карточки: ' + streamState.done + ' из ' + streamState.total,
          detail:
            (streamState.title ? 'Последняя: ' + streamState.title : 'Читаем цены, совместимость, скриншоты и видео') +
            resumeSuffix +
            waitSuffix +
            (eta && !waitSuffix ? ' · осталось ' + eta : ''),
          metrics,
        });
      } else {
        const waitSuffix = streamState.waitSecs > 0 ? ' · пауза ~' + streamState.waitSecs + ' сек для бережной загрузки' : '';
        updateTracker({
          stage: 'scanning',
          indeterminate: true,
          percent: 15,
          headline: resume ? 'Возобновляем сканирование профиля' : 'Сканируем страницы каталога профиля',
          detail:
            (streamState.found > 0
              ? 'Страница ' + streamState.page + ' · найдено ссылок: ' + streamState.found
              : 'Читаем ' + modeMaxLabel + ', цены, совместимость и скриншоты') +
            waitSuffix +
            ' · прошло ' +
            elapsed +
            ' сек',
          metrics: [
            selectedMode === 'quick' ? 'Быстрый режим (до 2 стр.)' : 'Бережный режим (до 8 стр.)',
            selectedMode === 'quick' ? 'До 20 карточек' : 'До 120 карточек',
            'ETag/304 · Crawl-delay',
          ],
        });
      }
    };
    renderScanTick();
    clearInterval(scanTimer);
    scanTimer = setInterval(renderScanTick, 1000);
    setStatus(
      (resume ? 'Продолжаем сканирование профиля с сохранённого места' : 'Бережно проверяем профиль') +
        ' (' +
        modeMaxLabel +
        ', с учётом robots.txt, кэша и пауз)…',
      'info',
    );
    const reqBody = JSON.stringify({
      id: source.value,
      mode: selectedMode,
      resume: Boolean(resume),
    });
    try {
      const r = await fetch('/seller/imports/live-stream', {
        method: 'POST',
        redirect: 'error',
        headers: {
          'Content-Type': 'application/json',
          Accept: 'text/event-stream',
        },
        body: reqBody,
        signal,
      });
      if (r.status === 404 || r.status === 405 || r.status === 501) {
        const fb = await fetch('/seller/imports/live', {
          method: 'POST',
          redirect: 'error',
          headers: { 'Content-Type': 'application/json' },
          body: reqBody,
          signal,
        });
        if (!fb.ok) {
          const msg = await readError(fb, 'Нет результата. Проверьте профиль или повторите через две минуты.');
          if (revision === seq) {
            setStatus(msg, 'error');
            updateTracker({ stage: 'idle' });
          }
          return;
        }
        applyLiveScanData(await fb.json(), seq);
        return;
      }
      if (!r.ok) {
        const msg = await readError(
          r,
          'Нет результата. Проверьте профиль или повторите через две минуты.',
        );
        if (revision === seq) {
          setStatus(msg, 'error');
          updateTracker({ stage: 'idle' });
        }
        return;
      }
      const ctype = (r.headers.get('content-type') || '').toLowerCase();
      if (!ctype.includes('text/event-stream') || !r.body?.getReader) {
        applyLiveScanData(await r.json(), seq);
        return;
      }
      const reader = r.body.getReader();
      const decoder = new TextDecoder();
      let buffer = '';
      let gotResult = false;
      const handleFrame = (block) => {
        let evName = 'message';
        const dataLines = [];
        for (const rawLine of block.split(/\r?\n/)) {
          if (!rawLine || rawLine.startsWith(':')) continue;
          if (rawLine.startsWith('event:')) evName = rawLine.slice(6).trim();
          else if (rawLine.startsWith('data:')) dataLines.push(rawLine.slice(5).trimStart());
        }
        if (!dataLines.length) return;
        let payload;
        try {
          payload = JSON.parse(dataLines.join('\n'));
        } catch {
          return;
        }
        if (revision !== seq) return;
        if (evName === 'stage') {
          streamState.waitSecs = 0;
          streamState.page = Number(payload.page || streamState.page || 1);
          streamState.found = Number(payload.found || 0);
          renderScanTick();
        } else if (evName === 'wait') {
          const secs = Math.max(1, Number(payload.secs || Math.ceil(Number(payload.ms || 1000) / 1000)));
          streamState.waitSecs = secs;
          renderScanTick();
        } else if (evName === 'discovered') {
          streamState.waitSecs = 0;
          streamState.phase = 'cards';
          streamState.total = Number(payload.total || 0);
          streamState.page = Number(payload.pages_scanned || streamState.page || 1);
          streamState.resumedFrom = Number(payload.resumed_from || 0);
          streamState.done = streamState.resumedFrom;
          streamState.ok = 0;
          streamState.errors = 0;
          renderScanTick();
        } else if (evName === 'card') {
          if (payload?.title && list) {
            if (streamedPreviewCount === 0 && rows.length === 0) {
              list.replaceChildren();
            }
            streamedPreviewCount += 1;
            const li = el('li', '', 'tr-stream-row');
            const titleEl = el('strong', String(payload.title));
            const metaParts = [];
            if (payload.price) metaParts.push(String(payload.price) + ' ₽');
            if (payload.images_count) metaParts.push('фото: ' + Number(payload.images_count));
            if (payload.via === 'cache' || payload.via === 'cache_304') metaParts.push('из кэша');
            const metaEl = el('span', metaParts.join(' · ') || 'загружено', 'tr-stream-meta');
            li.append(titleEl, metaEl);
            list.append(li);
            syncStudioState();
          }
        } else if (evName === 'card_progress') {
          streamState.waitSecs = 0;
          streamState.phase = 'cards';
          streamState.done = Number(payload.done || 0);
          streamState.total = Number(payload.total || streamState.total || 0);
          streamState.ok = Number(payload.ok || 0);
          streamState.errors = Number(payload.errors || 0);
          streamState.cacheHits = Number(payload.cache_hits || streamState.cacheHits || 0);
          if (payload.title) streamState.title = String(payload.title);
          renderScanTick();
        } else if (evName === 'paused') {
          streamState.waitSecs = 0;
          streamState.pausedReason = String(payload.reason || 'Площадка ограничила частоту запросов');
          const waitHint =
            Number(payload.retry_after_secs || 0) > 0
              ? ' Повторить можно примерно через ' + Number(payload.retry_after_secs) + ' сек.'
              : '';
          setStatus(
            'Пауза: ' +
              streamState.pausedReason +
              '. Прогресс сохранён (загружено: ' +
              Number(payload.saved_count || 0) +
              ', осталось: ' +
              Number(payload.remaining || 0) +
              ').' +
              waitHint,
            'warn',
          );
          checkSourceCheckpoint(source.value);
        } else if (evName === 'result') {
          gotResult = true;
          streamState.waitSecs = 0;
          applyLiveScanData(payload, seq);
        } else if (evName === 'fail') {
          gotResult = true;
          streamState.waitSecs = 0;
          setStatus(payload.error || 'Не удалось прочитать каталог профиля.', 'error');
          updateTracker({ stage: 'idle' });
        }
      };
      while (true) {
        const { value, done } = await reader.read();
        if (done) break;
        buffer += decoder.decode(value, { stream: true });
        let sepIdx;
        while ((sepIdx = buffer.search(/\r?\n\r?\n/)) !== -1) {
          const matchLen = buffer.slice(sepIdx).startsWith('\r\n\r\n') ? 4 : 2;
          const block = buffer.slice(0, sepIdx);
          buffer = buffer.slice(sepIdx + matchLen);
          handleFrame(block);
        }
      }
      if (buffer.trim()) handleFrame(buffer);
      if (!gotResult && revision === seq && !signal.aborted) {
        if (streamState.pausedReason) {
          checkSourceCheckpoint(source.value);
        } else {
          setStatus('Поток чтения профиля завершился преждевременно. Повторите попытку позже.', 'warn');
          updateTracker({ stage: 'idle' });
        }
      }
    } catch (err) {
      if (err?.name === 'AbortError') return;
      if (revision === seq) {
        setStatus('Нет результата. Проверьте профиль или повторите через две минуты.', 'error');
        updateTracker({ stage: 'idle' });
      }
    } finally {
      clearInterval(scanTimer);
      scanTimer = null;
      if (scanAbort?.signal === signal) scanAbort = null;
      if (liveStopBtn) liveStopBtn.hidden = true;
      live.disabled = false;
      if (liveResumeBtn && activeCheckpoint) {
        liveResumeBtn.disabled = Number(activeCheckpoint.retry_after_secs || 0) > 0;
      }
    }
  }

  live.onclick = () => startLiveScan(false);
  if (liveResumeBtn) liveResumeBtn.onclick = () => startLiveScan(true);

  const slugify = (raw, fallback) => {
    const map = {
      а:'a',б:'b',в:'v',г:'g',д:'d',е:'e',ё:'e',ж:'zh',з:'z',и:'i',й:'y',к:'k',л:'l',м:'m',н:'n',
      о:'o',п:'p',р:'r',с:'s',т:'t',у:'u',ф:'f',х:'h',ц:'ts',ч:'ch',ш:'sh',щ:'sch',ъ:'',ы:'y',ь:'',э:'e',ю:'yu',я:'ya',
    };
    const out = String(raw || '')
      .toLowerCase()
      .split('')
      .map((ch) => map[ch] ?? ch)
      .join('')
      .replace(/[^a-z0-9]+/g, '-')
      .replace(/^-+|-+$/g, '')
      .slice(0, 72);
    return out || fallback;
  };

  const inferCompatSummary = (entries, isOc4) => {
    if (isOc4 || entries.some((e) => /(^|\/)install\.json$/i.test(e))) {
      return 'OpenCart 4.x (расширение OC4)';
    }
    if (entries.some((e) => /extension\/module|twig$/i.test(e))) {
      return 'OpenCart 3.0 / ocStore 3.0';
    }
    if (entries.some((e) => /\.tpl$/i.test(e))) {
      return 'OpenCart 2.3 / ocStore 2.3';
    }
    return 'OpenCart / ocStore (OCMOD)';
  };

  const suggestCategoryByTitle = (title) => {
    const hay = String(title || '').toLowerCase();
    if (/юkassa|юкасс|т-банк|t-bank|cloudpayments|сбп|54-фз|эквайринг|оплат/.test(hay)) return 'Оплата';
    if (/сдэк|cdek|почта|пвз|доставк|boxberry/.test(hay)) return 'Доставка';
    if (/кэш|cache|webp|avif|pagespeed|ускорен|lcp/.test(hay)) return 'Скорость';
    if (/seo|indexnow|индекс|sitemap|чпу|мета|schema/.test(hay)) return 'SEO';
    if (/1с|1c|ozon|wildberries|маркет|yml|xml|excel|прайс|фид|обмен/.test(hay)) return 'Обмен';
    if (/passkey|яндекс id|vk id|авторизац|вход|безопасност/.test(hay)) return 'Авторизация';
    return '';
  };

  const rowFromOcmodXml = (xmlText, fileName, entries = []) => {
    const doc = new DOMParser().parseFromString(xmlText, 'application/xml');
    if (doc.querySelector('parsererror')) throw Error('xml');
    const pick = (tag) => doc.querySelector(tag)?.textContent?.trim() || '';
    const rawName = pick('name') || fileName.replace(/\.(ocmod\.)?(zip|xml)$/i, '');
    const code = pick('code') || rawName;
    const version = pick('version') || '1.0.0';
    const author = pick('author');
    const compat = inferCompatSummary(entries, false);
    const slug = slugify(code, 'ocmod-module');
    return {
      slug,
      external_id: 'ocmod:' + slug,
      title: rawName.slice(0, 160),
      suggested_category: suggestCategoryByTitle(rawName),
      summary: ('Модуль ' + rawName + ' v' + version + ' (' + compat + '). Импортировано из ' + fileName + '.').slice(0, 400),
      content:
        'Модуль «' + rawName + '» (версия ' + version + (author ? ', автор ' + author : '') + ').\n' +
        'Предполагаемая совместимость: ' + compat + '.\n' +
        'Проверьте описание, скриншоты, цену и прикрепите финальный архив релиза перед публикацией.',
      price: '1500',
    };
  };

  const rowFromOc4Json = (jsonText, fileName, entries = []) => {
    const meta = JSON.parse(jsonText);
    const rawName = String(meta.name || fileName.replace(/\.ocmod\.zip$/i, '')).trim();
    const code = String(meta.code || rawName).trim();
    const version = String(meta.version || '1.0.0').trim();
    const author = String(meta.author || '').trim();
    const compat = inferCompatSummary(entries, true);
    const slug = slugify(code, 'oc4-module');
    return {
      slug,
      external_id: 'oc4:' + slug,
      title: rawName.slice(0, 160),
      suggested_category: suggestCategoryByTitle(rawName),
      summary: ('Расширение ' + rawName + ' v' + version + ' (' + compat + '). Импортировано из ' + fileName + '.').slice(0, 400),
      content:
        'Расширение «' + rawName + '» (версия ' + version + (author ? ', автор ' + author : '') + ').\n' +
        'Формат: ' + compat + '.\n' +
        'Уточните описание, цену и прикрепите архив релиза в черновике.',
      price: '1900',
    };
  };

  const rowFromSavedHtml = (htmlText, fileName) => {
    const doc = new DOMParser().parseFromString(htmlText, 'text/html');
    const cleanText = (v) => String(v || '').replace(/\s+/g, ' ').trim();
    const metaContent = (sel) => cleanText(doc.querySelector(sel)?.getAttribute('content'));
    const rawTitle =
      cleanText(doc.querySelector('h1')?.textContent) ||
      metaContent('meta[property="og:title"]') ||
      cleanText(doc.querySelector('title')?.textContent) ||
      fileName.replace(/\.html?$/i, '');
    const title = rawTitle.slice(0, 160);
    if (title.length < 3) throw Error('html_empty');

    const canonical =
      doc.querySelector('link[rel="canonical"]')?.getAttribute('href') ||
      metaContent('meta[property="og:url"]') ||
      '';
    let slugBase = '';
    if (canonical) {
      try {
        const u = new URL(canonical, 'https://example.invalid');
        const seg = u.pathname.split('/').filter(Boolean).pop() || '';
        slugBase = seg.replace(/\.html?$/i, '');
      } catch {
        slugBase = '';
      }
    }
    const slug = slugify(slugBase || title, 'imported-module');

    const priceRaw =
      metaContent('meta[property="product:price:amount"]') ||
      cleanText(doc.querySelector('[itemprop="price"]')?.getAttribute('content')) ||
      cleanText(doc.querySelector('[itemprop="price"]')?.textContent) ||
      cleanText(doc.querySelector('.price-new, .price-special, .product-price, .price')?.textContent) ||
      '0';
    const priceMatch = priceRaw.replace(/[\s\u00a0]+/g, '').match(/(\d{1,7})(?:[.,](\d{1,2}))?/);
    const price = priceMatch
      ? priceMatch[1] + (priceMatch[2] ? '.' + priceMatch[2] : '')
      : '0';

    const rawSummary =
      metaContent('meta[name="description"]') ||
      metaContent('meta[property="og:description"]') ||
      '';

    const container =
      doc.querySelector('#tab-description, .description, [itemprop="description"], article, main') ||
      doc.body;
    const descClone = container ? container.cloneNode(true) : null;
    if (descClone) {
      for (const trash of descClone.querySelectorAll('script, style, nav, footer, header, noscript, iframe')) {
        trash.remove();
      }
    }
    const content = cleanText(descClone?.textContent || rawSummary || title).slice(0, 60000);
    const summary = (rawSummary || content || title).slice(0, 400);

    const imgSet = new Set();
    const tryAddImg = (rawUrl) => {
      if (!rawUrl || imgSet.size >= 8) return;
      try {
        const u = new URL(rawUrl, canonical || 'https://invalid.local');
        if (u.protocol === 'https:' && !/\.(?:svg|ico)$/i.test(u.pathname)) {
          imgSet.add(u.toString());
        }
      } catch {
        // skip invalid or relative image URL without base
      }
    };
    tryAddImg(metaContent('meta[property="og:image"]'));
    for (const img of (container || doc).querySelectorAll('img[src], img[data-src]')) {
      tryAddImg(img.getAttribute('data-src') || img.getAttribute('src'));
    }

    const row = {
      slug,
      external_id: 'html:' + slug,
      title,
      suggested_category: suggestCategoryByTitle(title),
      summary: summary || title,
      content: content || summary || title,
      price,
      images: [...imgSet],
    };
    if (canonical && /^https:\/\//i.test(canonical)) row.source_url = canonical;
    return row;
  };

  const describeFileError = (err) => {
    const m = String(err?.message || '');
    if (m.includes('archive limit')) return 'архив больше 32 МБ';
    if (m.includes('entry limit')) return 'внутри более 512 файлов';
    if (m.includes('metadata limit') || m.includes('metadata too large')) return 'manifest/install превышает 256 КБ';
    if (m.includes('missing metadata')) return 'в корне ZIP нет manifest.json, install.xml или install.json';
    if (m === 'size_limit_html') return 'HTML-страница больше 3 МБ';
    if (m === 'size_limit') return 'файл больше 512 КБ';
    if (m === 'html_empty') return 'в HTML не найден заголовок модуля';
    if (m === 'xml') return 'ошибка синтаксиса XML';
    if (m === 'csv_empty') return 'файл CSV пуст';
    if (m === 'csv_headers') return 'дублируются или пустые заголовки CSV';
    if (m === 'csv_columns') return 'число столбцов не совпадает с заголовком';
    if (m === 'csv_quote') return 'незакрытая кавычка в CSV';
    if (err?.name === 'TypeError') return 'файл не в кодировке UTF-8';
    if (err?.name === 'SyntaxError') return 'ошибка синтаксиса JSON';
    return 'проверьте формат и структуру файла';
  };

  async function ingestFiles(fileList) {
    clear();
    const seq = revision;
    const allFiles = [...(fileList || [])];
    const files = allFiles.slice(0, MAX_BATCH);
    if (!files.length) return;
    const collected = [];
    const fileErrors = [];
    const decoder = new TextDecoder('utf-8', { fatal: true });
    let zipMod = null;
    const analyze = async file => {
      if (window.Worker && box.dataset.worker) {
        let worker;
        try {
          worker = new Worker(box.dataset.worker, {type:"module"});
          const result = await new Promise((resolve,reject)=>{worker.onmessage=e=>resolve(e.data);worker.onerror=reject;worker.postMessage(file)});
          if (result.error) throw new RangeError(result.error);
          return result;
        } catch(e) { if(e instanceof RangeError) throw e; } finally {worker?.terminate()}
      }
      zipMod ??= await import(box.dataset.zip);
      return zipMod.packageFiles(file);
    };
    for (const f of files) {
      try {
        const isZip = /\.zip$/i.test(f.name);
        const isXml = /\.xml$/i.test(f.name);
        const isHtml = /\.html?$/i.test(f.name);
        if (!isZip && isHtml && f.size > 3 * 1024 * 1024) throw Error('size_limit_html');
        if (!isZip && !isHtml && f.size > 524288) throw Error('size_limit');
        if (isZip) {
          const pkg = await analyze(f);
          if (seq !== revision) return;
          const text = decoder.decode(pkg.bytes);
          if (pkg.kind === 'manifest') {
            const parsed = JSON.parse(text);
            collected.push(...(Array.isArray(parsed) ? parsed : parsed.modules || []));
          } else if (pkg.kind === 'ocmod_xml') {
            collected.push(rowFromOcmodXml(text, f.name, pkg.entries));
          } else if (pkg.kind === 'oc4_json') {
            collected.push(rowFromOc4Json(text, f.name, pkg.entries));
          }
        } else if (isXml) {
          const text = decoder.decode(await f.arrayBuffer());
          if (seq !== revision) return;
          collected.push(rowFromOcmodXml(text, f.name, []));
        } else if (isHtml) {
          const rawBuf = await f.arrayBuffer();
          if (seq !== revision) return;
          let text;
          try {
            text = decoder.decode(rawBuf);
          } catch {
            text = new TextDecoder('utf-8').decode(rawBuf);
          }
          collected.push(rowFromSavedHtml(text, f.name));
        } else {
          const text = decoder.decode(await f.arrayBuffer());
          if (seq !== revision) return;
          const parsed = /\.csv$/i.test(f.name) ? csv(text) : JSON.parse(text);
          collected.push(...(Array.isArray(parsed) ? parsed : parsed.modules || []));
        }
      } catch (err) {
        fileErrors.push(f.name + ' — ' + describeFileError(err));
      }
    }
    if (seq !== revision) return;
    if (collected.length) {
      display(collected.slice(0, MAX_BATCH));
      const overflowNote =
        allFiles.length > MAX_BATCH
          ? ' Взяты первые ' + MAX_BATCH + ' файлов.'
          : '';
      if (fileErrors.length) {
        const errLi = el('li', '', 'border-t py-3 text-xs');
        const det = el('details', '', 'rounded-lg border border-amber-200 bg-amber-50/70 p-3 space-y-2');
        det.open = true;
        det.append(el('summary', 'Пропущенные файлы с ошибками (' + fileErrors.length + ')', 'cursor-pointer font-semibold text-amber-950'));
        const ul = el('ul', '', 'list-disc pl-4 space-y-1 text-amber-900');
        for (const msg of fileErrors.slice(0, 20)) ul.append(el('li', msg));
        det.append(ul);
        errLi.append(det);
        list.prepend(errLi);
        setStatus(
          'Загружено карточек: ' + collected.slice(0, MAX_BATCH).length + '. Пропущено файлов: ' + fileErrors.length + '.' + overflowNote,
          'warn',
        );
      } else if (overflowNote) {
        setStatus(status.textContent + overflowNote, 'info');
      }
    } else {
      const detailMsg = fileErrors.length
        ? 'Не удалось прочитать файлы: ' + fileErrors.slice(0, 3).join('; ') + (fileErrors.length > 3 ? ' и ещё ' + (fileErrors.length - 3) : '') + '.'
        : 'В выбранных файлах не найдено карточек модулей (ожидается 1–120 шт.).';
      setStatus(detailMsg, 'error');
    }
    update();
  }

  file.onchange = () => ingestFiles(file.files);

  if (dropzone) {
    dropzone.addEventListener('dragover', (e) => {
      e.preventDefault();
      dropzone.classList.add('border-blue-500', 'bg-blue-50/40');
    });
    dropzone.addEventListener('dragleave', () => {
      dropzone.classList.remove('border-blue-500', 'bg-blue-50/40');
    });
    dropzone.addEventListener('drop', (e) => {
      e.preventDefault();
      dropzone.classList.remove('border-blue-500', 'bg-blue-50/40');
      if (e.dataTransfer?.files?.length) ingestFiles(e.dataTransfer.files);
    });
  }

  // Browser-side Bookmarklet & JSON paste importer (zero server load)
  const buildBookmarkletCode = () => {
    const fn = `(()=>{const c=v=>String(v||'').replace(/\\s+/g,' ').trim(),m=s=>c(document.querySelector(s)?.getAttribute('content')),t=(c(document.querySelector('h1')?.textContent)||m('meta[property="og:title"]')||c(document.title)).slice(0,160),u=document.querySelector('link[rel="canonical"]')?.href||location.href,pRaw=m('meta[property="product:price:amount"]')||c(document.querySelector('[itemprop="price"]')?.getAttribute('content'))||c(document.querySelector('.price-new,.price-special,.product-price,.price')?.textContent)||'0',pm=pRaw.replace(/[\\s\\u00a0]+/g,'').match(/(\\d{1,7})(?:[.,](\\d{1,2}))?/),price=pm?(pm[1]+(pm[2]?'.'+pm[2]:'')):'0',sum=m('meta[name="description"]')||m('meta[property="og:description"]')||t,box=document.querySelector('#tab-description,.description,[itemprop="description"],article,main')||document.body,cl=box.cloneNode(true);cl.querySelectorAll('script,style,nav,footer,header,noscript,iframe').forEach(n=>n.remove());const content=c(cl.textContent||sum).slice(0,60000),imgs=[...new Set([m('meta[property="og:image"]'),...[...box.querySelectorAll('img')].map(i=>i.dataset?.src||i.src)].filter(x=>x&&/^https:\\/\\//i.test(x)&&!/\\.(svg|ico)$/i.test(x)))].slice(0,8),map={а:'a',б:'b',в:'v',г:'g',д:'d',е:'e',ё:'e',ж:'zh',з:'z',и:'i',й:'y',к:'k',л:'l',м:'m',н:'n',о:'o',п:'p',р:'r',с:'s',т:'t',у:'u',ф:'f',х:'h',ц:'ts',ч:'ch',ш:'sh',щ:'sch',ъ:'',ы:'y',ь:'',э:'e',ю:'yu',я:'ya'},seg=(()=>{try{return new URL(u).pathname.split('/').filter(Boolean).pop()||t}catch{return t}})(),slug=seg.toLowerCase().split('').map(ch=>map[ch]??ch).join('').replace(/[^a-z0-9]+/g,'-').replace(/^-+|-+$/g,'').slice(0,72)||'imported-module',out=JSON.stringify([{slug,title:t,summary:sum.slice(0,400),content,price,source_url:u,images:imgs}],null,2);(navigator.clipboard?.writeText?navigator.clipboard.writeText(out):Promise.reject()).then(()=>alert('Данные модуля скопированы! Вставьте их в «Импорт прямо из вашего браузера» в Мир OpenCart.')).catch(()=>prompt('Скопируйте JSON модуля:',out));})();`;
    return 'javascript:' + encodeURIComponent(fn);
  };
  if (bookmarkletLink) {
    const bmCode = buildBookmarkletCode();
    bookmarkletLink.setAttribute('href', bmCode);
    bookmarkletLink.addEventListener('click', (ev) => {
      ev.preventDefault();
      setToneMsg(
        browserStatus,
        'Перетащите ссылку «Перенести в Мир OpenCart» на панель закладок браузера или нажмите «Скопировать код букмарклета».',
        'info',
      );
    });
    if (bookmarkletCopy) {
      bookmarkletCopy.onclick = () =>
        copyTextWithFallback(
          bmCode,
          bookmarkletCopy,
          'Скопировать код букмарклета',
          browserStatus,
          'Код букмарклета скопирован — создайте закладку и вставьте его в поле URL.',
        );
    }
  }
  if (browserJsonApply && browserJsonInput) {
    browserJsonApply.onclick = () => {
      const raw = browserJsonInput.value.trim();
      if (!raw) {
        setToneMsg(browserStatus, 'Вставьте JSON, скопированный букмарклетом.', 'warn');
        browserJsonInput.focus();
        return;
      }
      let parsed;
      try {
        parsed = JSON.parse(raw);
      } catch {
        setToneMsg(browserStatus, 'Не удалось разобрать JSON — проверьте, что вставлен весь текст.', 'error');
        return;
      }
      const items = Array.isArray(parsed) ? parsed : parsed?.modules || [parsed];
      const normalized = [];
      for (const item of items.slice(0, MAX_BATCH)) {
        if (!item || typeof item !== 'object') continue;
        const title = String(item.title || '').trim().slice(0, 160);
        if (title.length < 3) continue;
        const slug = slugify(item.slug || title, 'imported-module');
        const summary = String(item.summary || title).trim().slice(0, 400) || title;
        const content = String(item.content || summary).trim().slice(0, 60000) || summary;
        const priceRaw = String(item.price ?? '0').trim().replace(',', '.');
        const price = /^\d{1,7}(\.\d{1,2})?$/.test(priceRaw) ? priceRaw : '0';
        const imgs = Array.isArray(item.images)
          ? item.images.filter((x) => typeof x === 'string' && /^https:\/\//i.test(x)).slice(0, 8)
          : Array.isArray(item.import_images)
            ? item.import_images.filter((x) => typeof x === 'string' && /^https:\/\//i.test(x)).slice(0, 8)
            : [];
        normalized.push({
          slug,
          external_id: item.external_id || 'browser:' + slug,
          title,
          suggested_category: suggestCategoryByTitle(title),
          summary,
          content,
          price,
          source_url: typeof item.source_url === 'string' && /^https:\/\//i.test(item.source_url) ? item.source_url : undefined,
          images: imgs,
        });
      }
      if (!normalized.length) {
        setToneMsg(browserStatus, 'В JSON не найдено ни одной карточки с названием от 3 символов.', 'error');
        return;
      }
      clear();
      display(normalized);
      browserJsonInput.value = '';
      setToneMsg(browserStatus, 'Загружено карточек из браузера: ' + normalized.length + '. Проверьте список ниже.', 'success');
    };
  }

  // Bulk toolbar handlers
  const applyBulkPrice = (transform, label) => {
    let changed = 0;
    for (const r of rows) {
      if (!r.check.checked) continue;
      const num = Number(String(r.item.price).replace(',', '.'));
      if (!Number.isFinite(num) || num <= 0) continue;
      const next = String(transform(num));
      if (next !== r.item.price) {
        r.setPrice(next);
        changed++;
      }
    }
    setBulkStatus(
      changed
        ? label + ': обновлено карточек — ' + changed + '.'
        : 'Нет отмеченных платных карточек для изменения цены.',
      changed ? 'success' : 'info',
    );
    update();
  };
  const selectAllBtn = get('[data-select-all]');
  const deselectAllBtn = get('[data-deselect-all]');
  const discount10Btn = get('[data-discount-10]');
  const round90Btn = get('[data-round-90]');
  if (selectAllBtn) {
    selectAllBtn.onclick = () => {
      let count = 0;
      for (const r of rows) {
        if (!r.check.disabled && !r.li?.hidden) {
          r.check.checked = true;
          count++;
        }
      }
      setBulkStatus('Отмечено видимых карточек: ' + count + '.', 'info');
      update();
    };
  }
  if (deselectAllBtn) {
    deselectAllBtn.onclick = () => {
      let count = 0;
      for (const r of rows) {
        if (!r.li?.hidden && r.check.checked) {
          r.check.checked = false;
          count++;
        }
      }
      setBulkStatus('Снято отметок: ' + count + '.', 'info');
      update();
    };
  }
  if (discount10Btn) {
    discount10Btn.onclick = () =>
      applyBulkPrice((n) => Math.max(100, Math.round((n * 0.9) / 10) * 10), '−10% к ценам');
  }
  if (round90Btn) {
    round90Btn.onclick = () =>
      applyBulkPrice((n) => Math.max(90, Math.floor(n / 100) * 100 + 90), 'Округление до 90 ₽');
  }
  if (resetPricesBtn) {
    resetPricesBtn.onclick = () => {
      let restored = 0;
      for (const r of rows) {
        if (r.originalPrice != null && r.item.price !== r.originalPrice) {
          r.setPrice(r.originalPrice);
          restored++;
        }
      }
      setBulkStatus('Возвращены исходные цены для карточек: ' + restored + '.', 'info');
      update();
    };
  }
  if (bulkCatApplyBtn && bulkCatSelect) {
    bulkCatApplyBtn.onclick = () => {
      const val = bulkCatSelect.value;
      if (!val) {
        setBulkStatus('Сначала выберите раздел в выпадающем списке.', 'warn');
        bulkCatSelect.focus();
        return;
      }
      let updated = 0;
      for (const r of rows) {
        if (!r.check.checked) continue;
        r.cat.value = val;
        updated++;
      }
      const label = bulkCatSelect.selectedOptions[0]?.text || '';
      setBulkStatus(
        updated
          ? 'Раздел «' + label + '» назначен карточкам: ' + updated + '.'
          : 'Отметьте карточки, которым нужно назначить раздел.',
        updated ? 'success' : 'info',
      );
      update();
    };
  }
  if (fixSlugsBtn) {
    fixSlugsBtn.onclick = () => {
      const used = new Set();
      let fixed = 0;
      for (const r of rows) {
        if (!r.check.checked) continue;
        let base = slugify(r.item.slug, 'module');
        if (!base || !/^[a-z0-9]+(-[a-z0-9]+)*$/.test(base)) base = 'module';
        let candidate = base;
        let n = 2;
        while (used.has(candidate)) {
          const suffix = '-' + n++;
          candidate = base.slice(0, 80 - suffix.length).replace(/-+$/, '') + suffix;
        }
        if (candidate !== r.item.slug) {
          r.setSlug(candidate);
          fixed++;
        }
        used.add(candidate);
      }
      setBulkStatus('Автоисправлено дубликатов slug: ' + fixed + '.', 'success');
      update();
    };
  }

  const rub = (n) => Number(n).toLocaleString('ru-RU') + '\u00a0₽';
  function evidence(row, li) {
    const heading = el('details', '', 'transfer-check');
    const summary = el('summary');
    const c = row.candidates?.[0];
    if (c && /^\/static\/products\/[a-z0-9._-]+\.avif$/.test(c.cover)) {
      const image = el('img');
      image.alt = '';
      image.src = c.cover;
      image.loading = 'lazy';
      summary.append(image);
    }
    const label = el('span');
    label.append(
      el(
        'strong',
        row.trial
          ? 'Пробная версия · ' + (c?.title || row.title)
          : c?.title || row.title,
      ),
    );
    const text = row.trial
      ? 'Проверить условия пробного периода'
      : row.free
        ? 'Бесплатный модуль на источнике'
        : !c
          ? 'Проверить цену и описание'
          : c.status === 'draft'
            ? 'Уже есть черновик'
            : c.status === 'published'
              ? 'Уже на витрине'
              : 'Карточка существует';
    const comparePrice =
      c && row.effective != null
        ? Math.round(Number(row.effective) * 100) === c.effective &&
          Math.round(Number(row.price) * 100) === c.price
          ? ' · цены совпадают'
          : ' · проверьте цены'
        : '';
    label.append(el('small', text + comparePrice));
    summary.append(
      label,
      el(
        'b',
        row.trial
          ? 'Пробная'
          : row.free
            ? 'Бесплатно'
            : row.effective != null
              ? rub(row.effective)
              : row.source_price_usd
                ? '$' + row.source_price_usd
                : 'Без цены',
      ),
    );
    heading.append(summary);
    const body = el('div', '', 'transfer-body');
    const line = (lbl, txt) => {
      const p = el('p');
      p.append(el('strong', lbl + ' · '), String(txt));
      body.append(p);
    };
    line(sourceKindLabel(row.source_url) || 'Источник', row.title);
    if (row.price != null)
      line(
        'Цена источника',
        rub(row.price) +
          (row.special ? ' · по акции ' + rub(row.effective) : ''),
      );
    else if (row.source_price_usd)
      line(
        'Цена во внешнем каталоге (USD)',
        '$' + row.source_price_usd + ' USD (укажите цену в ₽ вручную или привяжите к RU-карточке ниже)',
      );
    if (row.free)
      line(
        'Распространение',
        'Бесплатный модуль на источнике. При желании перенесите его с ценой 0 ₽ или задайте платную лицензию вручную.',
      );
    if (row.trial)
      line(
        'Условия',
        'Ограниченный доступ. Не создавать бесплатную бессрочную лицензию.',
      );
    if (row.cms?.length) line('Сборки источника', row.cms.join(', '));
    if (row.php?.length) line('PHP в источнике', row.php.join(', '));
    if (Array.isArray(row.video_urls) && row.video_urls.length > 1)
      line('Видеообзоры найдены (' + row.video_urls.length + ')', row.video_urls.join(', '));
    else if (row.video_url) line('Видеообзор найден', row.video_url);
    if (row.unmatched?.length)
      line('Нет точного соответствия', row.unmatched.join(', '));
    if (row.legacy_specs?.length)
      line('Устаревшие версии (пропущены)', row.legacy_specs.join(', '));
    if (row.changes) line('Из истории обновлений', row.changes.slice(0, 200));
    for (const local of row.candidates || []) {
      line(
        local.reason,
        local.title + ' · ' + (local.version || 'версия не задана'),
      );
      line(
        'У нас',
        rub(local.price / 100) +
          (local.price !== local.effective
            ? ' · по акции ' + rub(local.effective / 100)
            : ''),
      );
      line('PHP у нас', local.php?.join(', ') || 'Не указано');
      line(
        'Материалы',
        'Галерея — ' +
          local.gallery +
          ' · одобренных релизов — ' +
          local.releases,
      );
      if (local.cms?.length) line('Сборки у нас', local.cms.join(', '));
      if (local.check_versions?.length)
        line('Сверить отчёт сканера', local.check_versions.join(', '));
      if (!local.releases)
        line('До публикации', 'Проверьте дистрибутив и его версию.');
      line('Документация', local.docs?.join(' • ') || 'Нет страниц');
      if (/^[a-f0-9-]{36}$/.test(local.id)) {
        if (Array.isArray(local.diff) && local.diff.length) {
          const diffWrap = el(
            'div',
            '',
            'rounded-lg border border-(--border) bg-slate-50 p-3 my-2 space-y-2 text-xs',
          );
          diffWrap.append(
            el(
              'strong',
              'Предпросмотр отличий (Diff) · изменено полей: ' +
                (local.diff_changed_count || 0) +
                ' из ' +
                local.diff.length,
            ),
          );
          const diffChecks = [];
          for (const d of local.diff) {
            const rowBox = el(
              'label',
              '',
              'block rounded border border-(--border) bg-white p-2 space-y-1',
            );
            const head = el('div', '', 'flex items-center gap-2 font-semibold');
            const cb = el('input');
            cb.type = 'checkbox';
            cb.checked = Boolean(d.changed);
            cb.dataset.diffField = d.field;
            diffChecks.push({ cb, field: d.field });
            head.append(
              cb,
              el('span', d.label),
              el(
                'small',
                d.changed ? '· отличается' : '· совпадает',
                d.changed ? 'text-amber-700' : 'text-(--muted)',
              ),
            );
            const grid = el('div', '', 'grid gap-2 sm:grid-cols-2');
            const curCol = el('div');
            curCol.append(el('small', 'У нас сейчас:', 'block text-(--muted)'), el('span', String(d.local || '—')));
            const srcCol = el('div');
            srcCol.append(el('small', 'В источнике:', 'block text-(--muted)'), el('span', String(d.source || '—')));
            grid.append(curCol, srcCol);
            rowBox.append(head, grid);
            diffWrap.append(rowBox);
          }
          const diffNote = el('p', '', 'text-xs font-medium');
          const applyBtn = btn('Применить выбранные поля к карточке', async () => {
            const selectedFields = diffChecks.filter((x) => x.cb.checked).map((x) => x.field);
            if (!selectedFields.length) {
              diffNote.textContent = 'Отметьте хотя бы одно поле для обновления.';
              return;
            }
            applyBtn.disabled = true;
            diffNote.textContent = 'Обновляем выбранные поля…';
            try {
              const r = await fetch('/seller/imports/diff-apply', {
                method: 'POST',
                redirect: 'error',
                headers: { 'Content-Type': 'application/json' },
                body: JSON.stringify({
                  module_id: local.id,
                  fields: selectedFields,
                  price: row.price != null ? String(row.price) : null,
                  summary: row.summary || null,
                  content: row.content || null,
                  specs: Array.isArray(row.specs) ? row.specs : null,
                  changelog_md: row.changelog_md || null,
                  source_kind: row.source_kind || null,
                  external_id: row.external_id || null,
                  source_url: row.source_url || null,
                }),
              });
              if (!r.ok) {
                setToneMsg(diffNote, await readError(r, 'Не удалось применить выбранные поля.'), 'error');
              } else {
                const res = await r.json();
                setToneMsg(
                  diffNote,
                  'Обновлены поля: ' + (res.applied_fields || selectedFields).join(', ') + '. Остальные поля карточки не изменены.',
                  'success',
                );
                applyBtn.textContent = 'Применено ✓';
              }
            } catch {
              setToneMsg(diffNote, 'Ошибка соединения при обновлении карточки.', 'error');
            } finally {
              applyBtn.disabled = false;
            }
          });
          diffWrap.append(applyBtn, diffNote);
          body.append(diffWrap);
        }
        for (const [path, name] of [
          ['', 'Открыть карточку'],
          ['/docs', 'Документация'],
        ]) {
          const a = el('a', name + ' ↗', 'admin-link');
          a.href = '/seller/modules/' + local.id + path;
          a.target = '_blank';
          a.rel = 'noopener';
          body.append(a);
        }
      }
    }
    if (row.lang === 'en') {
      const biWrap = el(
        'div',
        '',
        'rounded-lg border border-blue-200 bg-blue-50/50 p-3 my-2 space-y-2 text-xs',
      );
      biWrap.append(
        el(
          'strong',
          'Двуязычная карточка (RU + EN) · привязка англоязычной версии к русскоязычному модулю',
        ),
        el(
          'p',
          'Сохранит EN-заголовок, краткое и полное описание во вкладку английской локали без создания дубликата модуля.',
        ),
      );
      const targetSelect = el('select', '', 'field-input');
      const seenIds = new Set();
      for (const cand of row.bilingual_candidates || []) {
        if (!cand?.id || seenIds.has(cand.id)) continue;
        seenIds.add(cand.id);
        targetSelect.add(
          new Option(
            cand.title + ' (' + cand.reason + (cand.has_en ? ' · EN уже есть' : '') + ')',
            cand.id,
          ),
        );
      }
      for (const ownMod of ownModules) {
        if (!ownMod?.id || seenIds.has(ownMod.id)) continue;
        seenIds.add(ownMod.id);
        targetSelect.add(
          new Option(ownMod.title + (ownMod.has_en ? ' (EN уже есть)' : ''), ownMod.id),
        );
      }
      const biNote = el('p', '', 'text-xs font-medium');
      if (!targetSelect.options.length) {
        setToneMsg(biNote, 'Сначала перенесите или создайте русскоязычную карточку модуля в каталоге.', 'info');
      } else {
        const linkBtn = btn('Привязать EN-версию к RU-карточке', async () => {
          const moduleId = targetSelect.value;
          if (!moduleId) return;
          linkBtn.disabled = true;
          setToneMsg(biNote, 'Сохраняем английскую локаль в карточку…', 'info');
          try {
            const r = await fetch('/seller/imports/en-link', {
              method: 'POST',
              redirect: 'error',
              headers: { 'Content-Type': 'application/json' },
              body: JSON.stringify({
                module_id: moduleId,
                title: row.title,
                summary: row.summary,
                content: row.content,
                external_id: row.external_id || null,
                source_url: row.source_url || null,
              }),
            });
            if (!r.ok) {
              setToneMsg(biNote, await readError(r, 'Не удалось привязать EN-версию.'), 'error');
            } else {
              setToneMsg(
                biNote,
                'Готово! Английская версия привязана к выбранной RU-карточке (единая карточка RU + EN).',
                'success',
              );
              linkBtn.textContent = 'EN привязана ✓';
            }
          } catch {
            setToneMsg(biNote, 'Ошибка соединения при сохранении EN-локали.', 'error');
          } finally {
            linkBtn.disabled = false;
          }
        });
        biWrap.append(targetSelect, linkBtn);
      }
      biWrap.append(biNote);
      body.append(biWrap);
    }
    const original = (url, lbl) => {
      const lowerUrl = String(url || '').toLowerCase();
      if (
        /(?:\/paymetod\/|\/stickers\/|\/flags\/|\/banners\/|\/avatars\/|\/articles\/|\/adaptive\/|\/logo\/|\/emoticons\/|\/profile\/|logoru|logo_ny|favicon)/.test(
          lowerUrl,
        )
      )
        return;
      if (
        !/^https:\/\/(?:liveopencart\.ru\/(?:image\/(?:cache\/)?(?:data|catalog)\/|opencart-moduli-shablony\/(?:moduli|shablonyi?)\/)|prodelo\.biz\/|opencartforum\.com\/(?:files\/file\/|uploads\/)|www\.opencart\.com\/index\.php\?route=marketplace\/extension\/info&extension_id=\d+$|image\.opencart\.com\/(?:cache|original)\/)/.test(
          url || '',
        )
      )
        return;
      const a = el('a', lbl + ' ↗', 'admin-link');
      a.href = url;
      a.rel = 'noopener noreferrer';
      a.target = '_blank';
      body.append(a);
    };
    original(row.source_url, 'Источник');
    (row.images || [])
      .slice(0, 20)
      .forEach((url, i) => original(url, 'Фото ' + (i + 1)));
    if (row.changes?.length > 200)
      line('Подробности', 'Откройте ссылку на источник для полной истории.');
    const full = el('details');
    full.append(
      el('summary', 'Описание на площадке'),
      el('p', row.content.replace(/<[^<>]{1,512}>/g, ' ').replace(/\s+/g, ' ')),
    );
    body.append(full);
    heading.append(body);
    li.append(heading);
  }

  function display(data, fromLive = false) {
    let compared = 0;
    if (!Array.isArray(data) || !data.length || data.length > MAX_BATCH) throw Error();
    const seen = new Set();
    for (const [i, row] of data.entries()) {
      const li = el('li', '', 'border-t py-3 wrap-anywhere');
      list.append(li);
      try {
        if (fromLive && (row.review_only || row.matches?.length)) {
          evidence(row, li);
          compared++;
          continue;
        }
        const { slug, title, summary, content, price } = row;
        if (
          ![title, summary, content, slug].every(
            (x) => typeof x === 'string' && x.trim(),
          ) ||
          !/^[a-z0-9]+(-[a-z0-9]+)*$/.test(slug) ||
          slug.length > 80 ||
          seen.has(slug) ||
          !['number', 'string'].includes(typeof price) ||
          !/^\d{1,7}([.,]\d{1,2})?$/.test(String(price))
        )
          throw Error();
        const item = {
          slug,
          title,
          summary,
          content,
          price: String(price),
          search_title: row.search_title || title,
          search_description: row.search_description || summary,
        };
        for (const k of ['external_id', 'video_url', 'faq', 'changelog_md'])
          if (row[k]) item[k] = String(row[k]);
        const importImages = Array.isArray(row.images)
          ? row.images.filter((u) => typeof u === 'string').slice(0, 8)
          : [];
        if (row.test_copy !== undefined && row.test_copy !== '') {
          if (!['true', 'false'].includes(String(row.test_copy))) throw Error();
          item.test_copy = String(row.test_copy) === 'true';
        }
        if (row.specs) {
          const ids = Array.isArray(row.specs)
            ? row.specs
            : JSON.parse(row.specs);
          if (!Array.isArray(ids) || !ids.every(Number.isSafeInteger))
            throw Error();
          item.specs = JSON.stringify(ids);
        }
        const check = el('input');
        check.type = 'checkbox';
        check.checked = true;
        const titleSpan = el('span', title);
        const priceBadge = el('span', formatPriceBadge(item.price), 'font-mono text-sm');
        const errorChip = el('span', '', 'import-chip');
        errorChip.hidden = true;
        const label = el('label', '', 'flex flex-wrap items-center gap-2 font-semibold');
        label.append(check, titleSpan, el('span', '·'), priceBadge, errorChip);
        const readyParts = [];
        if (importImages.length) readyParts.push('AVIF: ' + importImages.length + ' фото');
        const videoCount = Number(row.videos_count || (row.video_url ? 1 : 0));
        if (videoCount > 0) readyParts.push(videoCount > 1 ? 'Видео: ' + videoCount : 'Видео');
        if (Array.isArray(row.changelog_entries) && row.changelog_entries.length)
          readyParts.push('История: ' + row.changelog_entries.length);
        if (Array.isArray(row.faq_pairs) && row.faq_pairs.length)
          readyParts.push('FAQ: ' + row.faq_pairs.length);
        if (row.cms?.length) readyParts.push(row.cms.slice(0, 2).join(', '));
        if (readyParts.length) {
          label.append(el('small', ' (' + readyParts.join(' · ') + ')', 'font-normal text-(--muted)'));
        }
        const detail = el('details');
        const slugPreview = el('p', '/module/' + item.slug);
        detail.append(
          el(
            'summary',
            'Проверить описание, адрес, цену, историю версий и FAQ',
            'admin-link cursor-pointer',
          ),
          slugPreview,
          el('p', summary),
          el(
            'p',
            content.replace(/<[^<>]{1,512}>/g, ' ').replace(/[ \t]+/g, ' '),
            'whitespace-pre-wrap my-3',
          ),
        );
        if (Array.isArray(row.changelog_entries) && row.changelog_entries.length) {
          const chBox = el('div', '', 'rounded-lg border border-(--border) bg-slate-50 p-2.5 my-2 text-xs space-y-1');
          chBox.append(el('strong', 'История версий (вкладка «История версий»):'));
          for (const entry of row.changelog_entries.slice(0, 4)) {
            const notes = Array.isArray(entry.notes) ? entry.notes.slice(0, 2).join('; ') : '';
            chBox.append(el('p', (entry.version || 'Релиз') + (entry.date ? ' (' + entry.date + ')' : '') + (notes ? ' — ' + notes : '')));
          }
          detail.append(chBox);
        }
        if (Array.isArray(row.faq_pairs) && row.faq_pairs.length) {
          const faqBox = el('div', '', 'rounded-lg border border-(--border) bg-slate-50 p-2.5 my-2 text-xs space-y-1');
          faqBox.append(el('strong', 'FAQ (вкладка «Вопросы и ответы», ' + row.faq_pairs.length + ' шт.):'));
          for (const [q, a] of row.faq_pairs.slice(0, 3)) {
            faqBox.append(el('p', 'В: ' + q + ' · О: ' + String(a).slice(0, 140)));
          }
          detail.append(faqBox);
        }
        if (item.specs) {
          const labels = JSON.parse(item.specs).map(
            (id) =>
              document
                .querySelector('[data-spec][value="' + id + '"]')
                ?.closest('label')
                ?.textContent.trim() || '№ ' + id,
          );
          if (labels.length)
            detail.append(el('p', 'Характеристики · ' + labels.join(', ')));
        }
        const cat = category.cloneNode(true);
        cat.removeAttribute('data-category');
        cat.setAttribute('aria-label', 'Раздел для ' + title);
        cat.options[0].text = 'Как у всей партии';
        cat.selectedIndex = 0;
        const catHint = row.category || row.suggested_category;
        if (catHint) {
          const hintLc = String(catHint).trim().toLowerCase();
          const exact = [...cat.options].filter(
            (o) => o.value && o.text.trim().toLowerCase() === hintLc,
          );
          const partial = exact.length
            ? exact
            : [...cat.options].filter(
                (o) =>
                  o.value &&
                  (o.text.trim().toLowerCase().includes(hintLc.split(' ')[0]) ||
                    hintLc.includes(o.text.trim().toLowerCase().split(' ')[0])),
              );
          if (partial.length === 1) cat.value = partial[0].value;
          else if (row.category) {
            check.checked = false;
            detail.open = true;
            detail.append(
              el(
                'p',
                'Уточните раздел «' + row.category + '» и отметьте карточку.',
              ),
            );
          }
        }
        if (Array.isArray(row.matches) && row.matches.length) {
          check.checked = false;
          check.disabled = true;
          detail.open = true;
          detail.append(
            el(
              'p',
              'Возможное совпадение в вашем каталоге — ' +
                row.matches.join(', ') +
                '. Повторное создание пропущено.',
            ),
          );
        }
        if (Array.isArray(row.unmatched) && row.unmatched.length) {
          if (!(Array.isArray(row.specs) && row.specs.length > 0)) {
            check.checked = false;
            detail.open = true;
          }
          detail.append(
            el(
              'p',
              'В справочнике нет совпадения для ' +
                row.unmatched.join(', ') +
                '. Эти версии не попадут в черновик.',
            ),
          );
        }
        if (Array.isArray(row.legacy_specs) && row.legacy_specs.length) {
          detail.append(
            el(
              'p',
              'Устаревшие версии источника (' +
                row.legacy_specs.join(', ') +
                ') пропущены автоматически — актуальные версии отмечены в карточке.',
              'text-xs text-(--muted)',
            ),
          );
        }
        if (row.title_truncated) {
          detail.open = true;
          detail.append(
            el(
              'p',
              'Название на источнике длиннее 160 символов — автоматически сокращено по границе слова, при желании уточните ниже.',
              'text-xs text-amber-800',
            ),
          );
        }
        const titleWrap = el('label', 'Название модуля (до 160 симв.)', 'block text-sm my-2');
        const titleInput = el('input', '', 'field-input mt-1');
        titleInput.type = 'text';
        titleInput.maxLength = 160;
        titleInput.value = item.title;
        titleInput.oninput = () => {
          const clean = titleInput.value.trim().slice(0, 160);
          item.title = clean;
          item.search_title = clean;
          titleSpan.textContent = clean || '(без названия)';
          update();
        };
        titleWrap.append(titleInput);

        const editRow = el('div', '', 'grid gap-3 sm:grid-cols-2 my-2');
        const priceWrap = el('label', 'Цена лицензии, ₽ ', 'block text-sm');
        const priceInput = el('input', '', 'field-input mt-1');
        priceInput.type = 'text';
        priceInput.inputMode = 'decimal';
        priceInput.value = item.price;
        const originalPrice = item.price;
        const priceError = el('small', '', 'block mt-1 text-xs font-medium');
        priceError.hidden = true;
        const setPrice = (next) => {
          const clean = String(next).trim().replace(',', '.');
          if (/^\d{1,7}(\.\d{1,2})?$/.test(clean)) {
            item.price = clean;
            priceInput.value = clean;
            priceBadge.textContent = formatPriceBadge(clean);
            priceError.hidden = true;
          } else {
            priceInput.value = item.price;
            setToneMsg(priceError, 'Укажите число от 0 до 9 999 999.99 (например: 1500 или 0).', 'warn');
            priceError.hidden = false;
          }
        };
        priceInput.oninput = () => {
          const clean = priceInput.value.trim().replace(',', '.');
          if (/^\d{1,7}(\.\d{1,2})?$/.test(clean)) {
            item.price = clean;
            priceBadge.textContent = formatPriceBadge(clean);
            priceError.hidden = true;
          } else if (priceInput.value.trim()) {
            setToneMsg(priceError, 'Допустимы только цифры и точка/запятая.', 'warn');
            priceError.hidden = false;
          }
        };
        priceInput.onchange = () => setPrice(priceInput.value);
        priceWrap.append(priceInput, priceError);
        if (
          row.special &&
          row.effective != null &&
          Number(String(row.effective).replace(',', '.')) > 0 &&
          Number(String(row.effective).replace(',', '.')) !==
            Number(String(row.price).replace(',', '.'))
        ) {
          const saleHint = el('div', '', 'mt-1 flex flex-wrap items-center gap-2 text-xs text-(--muted)');
          saleHint.append(
            el('span', 'На источнике акция: ' + rub(row.effective)),
            btn('Подставить акционную', () => {
              setPrice(String(row.effective));
              update();
            }),
          );
          priceWrap.append(saleHint);
        }

        const slugWrap = el('label', 'Адрес карточки (slug)', 'block text-sm');
        const slugInput = el('input', '', 'field-input mt-1 font-mono');
        slugInput.type = 'text';
        slugInput.maxLength = 80;
        slugInput.value = item.slug;
        const setSlug = (next) => {
          const clean = slugify(next, item.slug);
          item.slug = clean;
          slugInput.value = clean;
          slugPreview.textContent = '/module/' + clean;
        };
        slugInput.onchange = () => {
          setSlug(slugInput.value);
          update();
        };
        slugWrap.append(slugInput);

        editRow.append(priceWrap, slugWrap);
        detail.append(titleWrap, editRow, cat);
        li.append(label, detail);
        rows.push({ item, check, cat, setPrice, setSlug, originalPrice, errorChip, importImages, li });
        seen.add(slug);
      } catch {
        li.textContent =
          'Строка ' +
          (i + 1) +
          ' пропущена. Проверьте поля и уникальность адреса.';
      }
    }
    setStatus(
      (compared ? 'Для сравнения — ' + compared + '. ' : '') +
        'Новых карточек — ' +
        rows.length +
        '.',
      'info',
    );
    for (const node of [
      rights.closest('label'),
      category.closest('label'),
      save,
    ])
      node.hidden = compared > 0 && !rows.length;
    update();
  }

  async function api(body) {
    const r = await fetch('/seller/imports', {
      cache: 'no-store',
      redirect: 'error',
      ...(body
        ? {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify(body),
          }
        : {}),
    });
    if (!r.ok) {
      const msg = await readError(
        r,
        'Нет подтверждения. Проверьте историю, адрес источника и лимит 300 карточек в час.',
      );
      throw new Error(msg);
    }
    return r.json();
  }

  // Even an open socket can miss the final frame on a reconnect.
  function watchQueue() {
    clearTimeout(timer);
    if (isBoxOpen() && !document.hidden && hadActiveQueue) {
      timer = setTimeout(refresh, window.__miroLiveWsOpen ? 30000 : 2500);
    }
  }

  async function refresh(opts = {}) {
    clearTimeout(timer);
    const id = ++tick;
    try {
      const data = await api();
      if (id !== tick) return;
      const old = source.value,
        claims = get('[data-claims]');
      claims.replaceChildren();
      const verifiedList = data.sources.filter((x) => x.phase === 'verified');
      verifiedSourceCount = verifiedList.length;
      source.length = 0;
      if (verifiedList.length > 1) {
        source.add(new Option('Выберите подтверждённый профиль…', ''));
      }
      for (const s of data.sources) {
        if (s.phase === 'verified') {
          const opt = new Option(formatSourceOptionLabel(s.address), s.id);
          opt.dataset.url = s.address;
          opt.title = s.address;
          source.add(opt);
        }
        const li = el('li', '', 'tr-claim-item wrap-anywhere');
        li.dataset.phase = s.phase;
        li.dataset.sourceId = s.id;
        const head = el('div', '', 'tr-claim-head');
        head.append(
          el('span', s.address, 'tr-claim-url wrap-anywhere'),
          (() => {
            const st = el(
              'span',
              s.phase === 'verified'
                ? 'Подтверждён'
                : s.phase === 'pending'
                  ? s.proved
                    ? 'Код проверен · на модерации'
                    : 'На проверке'
                  : 'Отозван',
              'tr-claim-state',
            );
            st.dataset.phase = s.phase;
            return st;
          })(),
        );
        li.append(head);
        const actionsRow = el('div', '', 'tr-claim-actions');
        if (s.phase === 'pending' && sourceKindLabel(s.address)) {
          if (s.proved)
            li.append(
              el(
                'p',
                'Управление подтверждено. Код можно убрать из профиля. Заявка отправлена администратору — обычно проверка занимает до 1 рабочего дня.',
                'text-xs text-emerald-800',
              ),
            );
          else {
            if (s.token) {
              const codeText = 'miro-verify-' + s.token;
              const kindKey = sourceKindKey(s.address);
              const bioHint =
                kindKey === 'catalog_a'
                  ? 'Личный кабинет внешней площадки → Профиль автора → Описание'
                  : kindKey === 'catalog_b'
                    ? 'Описание профиля автора ИЛИ первую строку описания любого вашего модуля на странице автора'
                    : kindKey === 'global'
                      ? 'Первую строку описания любого вашего расширения на внешней странице автора (список filter_member)'
                      : 'Профиль автора → «О себе» (если внешняя площадка временно ограничивает доступ, используйте .ocmod.zip или Консьержа)';
              const copyBtn = btn('Скопировать код', () => {});
              copyBtn.className = 'tr-text-btn';
              copyBtn.onclick = () => copyTextWithFallback(codeText, copyBtn, 'Скопировать код');
              li.append(
                el(
                  'p',
                  'Поместите код отдельной строкой в раздел «' +
                    bioHint +
                    '». Действует 20 минут с момента выдачи.',
                  'text-xs text-(--muted)',
                ),
                el('code', codeText, 'font-mono text-xs bg-white border border-(--border) rounded px-2 py-1'),
              );
              actionsRow.append(copyBtn);
            }
            const proofBtn = btn(
              s.token ? 'Проверить код' : 'Получить код для профиля',
              async () => {
                try {
                  const r = await fetch('/seller/imports/proof', {
                    method: 'POST',
                    redirect: 'error',
                    headers: { 'Content-Type': 'application/json' },
                    body: JSON.stringify({ id: s.id, issue: !s.token }),
                  });
                  if (!r.ok) {
                    setClaimStatus(
                      await readError(
                        r,
                        'Проверка не завершена. Проверьте код и повторите через минуту.',
                      ),
                      'error',
                    );
                  } else {
                    setClaimStatus(
                      s.token
                        ? 'Код подтверждён! Заявка отправлена администратору.'
                        : 'Код создан — скопируйте его и вставьте в профиль.',
                      'success',
                    );
                    broadcastTransferSync('proof');
                  }
                } catch {
                  setClaimStatus(
                    'Проверка не завершена. Проверьте код и повторите через минуту.',
                    'error',
                  );
                }
                await refresh();
              },
            );
            proofBtn.className = 'tr-text-btn';
            actionsRow.append(proofBtn);
          }
        }
        if (s.phase === 'revoked') {
          if (s.reason) {
            li.append(el('p', 'Причина: ' + s.reason, 'tr-claim-reason'));
          }
          const reclaimBtn = btn('Подать повторно', () => {
            send({ action: 'claim', address: s.address });
          });
          reclaimBtn.className = 'tr-text-btn';
          const dismissBtn = btn('Скрыть', () => {
            send({ action: 'dismiss', id: s.id });
          });
          dismissBtn.className = 'tr-text-btn tr-text-btn--muted';
          actionsRow.append(reclaimBtn, dismissBtn);
        } else {
          let armed = false;
          const revokeBtn = btn('Отозвать', () => {
            if (!armed) {
              armed = true;
              revokeBtn.textContent = 'Подтвердить отзыв?';
              setTimeout(() => {
                armed = false;
                revokeBtn.textContent = 'Отозвать';
              }, 5000);
              return;
            }
            send({ action: 'revoke', id: s.id });
          });
          revokeBtn.className = 'tr-text-btn tr-text-btn--muted';
          actionsRow.append(revokeBtn);
        }
        if (actionsRow.childNodes.length) li.append(actionsRow);
        claims.append(li);
      }
      if (old && [...source.options].some((o) => o.value === old)) {
        source.value = old;
      } else if (verifiedList.length === 1) {
        source.value = verifiedList[0].id;
      } else if (old) {
        clear();
        status.textContent = 'Проверьте источник.';
        update();
      }
      showLive();
      syncStudioState();
      historyRows = Array.isArray(data.rows) ? data.rows : [];
      if (vcsModulePick) {
        const prevPick = vcsModulePick.value;
        vcsModulePick.length = 1;
        const seenMod = new Set();
        for (const hr of historyRows) {
          if (!hr?.module || seenMod.has(hr.module)) continue;
          seenMod.add(hr.module);
          vcsModulePick.add(new Option(hr.title || hr.module, hr.module));
        }
        if (prevPick) vcsModulePick.value = prevPick;
      }
      if (!opts.skipHistoryDom) renderGroupedHistory();
      const groups = groupHistoryBatches(historyRows);
      const activeGroup = groups.find((g) => g.queued > 0);
      if (activeGroup) {
        hadActiveQueue = true;
        const etaStr = formatEtaRu(activeGroup.etaSec);
        updateTracker({
          stage: 'processing',
          percent: activeGroup.percent,
          headline:
            'Создаём черновики и конвертируем AVIF (' +
            activeGroup.processed +
            ' из ' +
            activeGroup.total +
            ')',
          detail:
            'В очереди: ' +
            activeGroup.queued +
            (activeGroup.mediaTotal > 0
              ? ' · AVIF-обложки: ' + activeGroup.mediaImported + '/' + activeGroup.mediaTotal
              : '') +
            (etaStr ? ' · осталось ' + etaStr : ''),
          metrics: [
            'Готово черновиков: ' + activeGroup.saved + ' / ' + activeGroup.total,
            'В очереди: ' + activeGroup.queued,
            activeGroup.mediaTotal > 0
              ? 'AVIF галерея: ' + activeGroup.mediaImported + ' / ' + activeGroup.mediaTotal
              : 'AVIF галерея: без фото',
            activeGroup.warnings > 0 ? 'С предупреждениями: ' + activeGroup.warnings : 'Без предупреждений',
          ],
          cancelBatch: activeGroup.batch,
        });
        document.dispatchEvent(
          new CustomEvent('miro:import-progress', {
            detail: data.active || {
              batch: activeGroup.batch,
              total: activeGroup.total,
              processed: activeGroup.processed,
              saved: activeGroup.saved,
              queued: activeGroup.queued,
              media_imported: activeGroup.mediaImported,
              media_total: activeGroup.mediaTotal,
              percent: activeGroup.percent,
              started_at: activeGroup.startedAt,
            },
          }),
        );
        watchQueue();
      } else {
        document.dispatchEvent(new CustomEvent('miro:import-progress', { detail: null }));
        if (hadActiveQueue && groups[0]) {
          hadActiveQueue = false;
          const latest = groups[0];
          const isCancelled = latest.stage === 'cancelled';
          updateTracker({
            stage: latest.stage,
            percent: 100,
            headline: isCancelled
              ? 'Импорт партии отменён (' + latest.cancelled + ' из ' + latest.total + ')'
              : 'Импорт завершён: ' + latest.saved + ' из ' + latest.total + ' черновиков готовы',
            detail: isCancelled
              ? 'Оставшиеся строки сняты с очереди.'
              : [
                  latest.mediaImported > 0 ? 'AVIF-обложки: ' + latest.mediaImported + ' фото' : '',
                  latest.warnings > 0 ? 'требуют проверки: ' + latest.warnings : 'без предупреждений',
                ]
                  .filter(Boolean)
                  .join(' · '),
            metrics: [
              'Создано черновиков: ' + latest.saved,
              latest.mediaImported > 0 ? 'Конвертировано в AVIF: ' + latest.mediaImported : 'Без конвертации AVIF',
              latest.warnings > 0 ? 'Предупреждений: ' + latest.warnings : 'Ошибок: 0',
            ],
          });
          document.dispatchEvent(
            new CustomEvent('miro:toast', {
              detail: {
                message: isCancelled
                  ? 'Импорт партии остановлен.'
                  : 'Импорт завершён: ' + latest.saved + ' черновиков готовы к проверке.',
                tone: isCancelled ? 'info' : 'success',
              },
            }),
          );
        }
      }
    } catch {
      if (id !== tick || !isBoxOpen()) return;
      if (hadActiveQueue && !document.hidden) timer = setTimeout(refresh, 15000);
      setStatus(
        hadActiveQueue ? 'Обновление задерживается. Повторим автоматически.' : 'Не удалось обновить историю. Закройте и снова откройте перенос.',
        'error',
      );
    }
  }

  const buildSubmitChunks = (entries, meta) => {
    const chunks = [];
    let current = [];
    const baseBytes = new Blob([
      JSON.stringify({ action: 'start', source: meta.source, rights: meta.rights, rows: [] }),
    ]).size;
    let currentBytes = baseBytes;
    for (const entry of entries) {
      const itemBytes = new Blob([JSON.stringify(entry.payload)]).size + 2;
      if (baseBytes + itemBytes > CHUNK_SINGLE_HARD_BYTES) {
        throw new Error(
          'Карточка «' +
            entry.payload.title +
            '» превышает лимит размера запроса. Сократите описание.',
        );
      }
      if (
        current.length > 0 &&
        (current.length >= CHUNK_MAX_ROWS || currentBytes + itemBytes > CHUNK_MAX_BYTES)
      ) {
        chunks.push(current);
        current = [];
        currentBytes = baseBytes;
      }
      current.push(entry);
      currentBytes += itemBytes;
    }
    if (current.length) chunks.push(current);
    return chunks;
  };

  async function send(body, selectedEntries = null) {
    if (busy) return;
    busy = true;
    file.disabled =
      source.disabled =
      category.disabled =
      rights.disabled =
      live.disabled =
        true;
    const locked = [...list.querySelectorAll('input:enabled,select:enabled')];
    for (const input of locked) input.disabled = true;
    update();
    try {
      if (body.action === 'start' && Array.isArray(selectedEntries)) {
        const chunks = buildSubmitChunks(selectedEntries, body);
        let queuedTotal = 0;
        let unifiedBatchId = null;
        for (let ci = 0; ci < chunks.length; ci++) {
          const chunk = chunks[ci];
          const pct = Math.min(15, Math.max(5, Math.round(5 + ((ci + 0.5) / chunks.length) * 10)));
          updateTracker({
            stage: 'submitting',
            percent: pct,
            headline:
              chunks.length > 1
                ? 'Отправляем часть ' + (ci + 1) + ' из ' + chunks.length + ' в очередь'
                : 'Отправляем модули в фоновую очередь',
            detail:
              'Передано ' +
              queuedTotal +
              ' из ' +
              selectedEntries.length +
              ' карточек (чанк: ' +
              chunk.length +
              ' шт.)',
            metrics: [
              'Часть: ' + (ci + 1) + ' / ' + chunks.length,
              'Всего модулей: ' + selectedEntries.length,
            ],
          });
          setStatus(
            chunks.length > 1
              ? 'Отправляем часть ' +
                (ci + 1) +
                ' из ' +
                chunks.length +
                ' (' +
                (queuedTotal + chunk.length) +
                ' из ' +
                selectedEntries.length +
                ' модулей)…'
              : 'Отправляем ' + selectedEntries.length + ' модулей в очередь…',
            'info',
          );
          const resp = await api({
            action: 'start',
            source: body.source,
            rights: body.rights,
            batch_id: unifiedBatchId,
            rows: chunk.map((e) => e.payload),
          });
          if (!unifiedBatchId && resp?.batch) unifiedBatchId = resp.batch;
          const doneRefs = new Set(chunk.map((e) => e.rowRef));
          rows = rows.filter((r) => {
            if (!doneRefs.has(r)) return true;
            r.li?.remove();
            return false;
          });
          queuedTotal += chunk.length;
        }
        file.value = '';
        rights.checked = false;
        hadActiveQueue = true;
        setStatus(
          'Принято в очередь: ' +
            queuedTotal +
            ' ' +
            (chunks.length > 1 ? '(отправлено частями: ' + chunks.length + '). ' : '') +
            'Прогресс отображается выше и в шапке кабинета.',
          'success',
        );
        await refresh();
        return;
      }
      const resp = await api(body);
      if (body.action === 'claim') {
        if (resp?.claim_state === 'exists') {
          setClaimStatus('Этот профиль уже есть в списке заявок ниже.', 'info');
        } else {
          if (addressInput) addressInput.value = '';
          setClaimStatus('Профиль добавлен — нажмите «Получить код для профиля» ниже.', 'success');
        }
        broadcastTransferSync('claim');
      } else if (body.action === 'dismiss') {
        setClaimStatus('Отозванная заявка скрыта.', 'info');
        broadcastTransferSync('dismiss');
      } else if (body.action === 'revoke') {
        broadcastTransferSync('revoke');
      }
      setStatus('Запрос обработан.', 'success');
      await refresh();
    } catch (err) {
      const msg =
        err?.message ||
        'Нет подтверждения. Проверьте историю, адрес источника и лимит 300 карточек в час.';
      if (body.action === 'claim') setClaimStatus(msg, 'error');
      setStatus(msg, 'error');
    } finally {
      busy = false;
      file.disabled =
        source.disabled =
        category.disabled =
        rights.disabled =
        live.disabled =
          false;
      for (const input of locked) input.disabled = false;
      update();
    }
  }

  const submitClaim = () => {
    const normalized = normalizeClaimAddress(addressInput?.value || '');
    if (!normalized.ok) {
      setClaimStatus(normalized.error, 'error');
      addressInput?.focus();
      return;
    }
    if (addressInput) addressInput.value = normalized.address;
    setClaimStatus('Отправляем профиль на проверку…', 'info');
    send({ action: 'claim', address: normalized.address });
  };
  get('[data-claim]').onclick = submitClaim;
  addressInput?.addEventListener('keydown', (e) => {
    if (e.key === 'Enter') {
      e.preventDefault();
      submitClaim();
    }
  });
  save.onclick = () => {
    if (!save.disabled) {
      const wantMedia = !importMediaToggle || importMediaToggle.checked;
      const wantBrandedCover = wantMedia && (!importBrandedCoverToggle || importBrandedCoverToggle.checked);
      const wantExtra = !importExtraToggle || importExtraToggle.checked;
      const wantEnrich = !importEnrichToggle || importEnrichToggle.checked;
      const wantAiSeo = Boolean(importAiSeoToggle && importAiSeoToggle.checked);
      const selectedEntries = rows
        .filter((r) => r.check.checked)
        .map((r) => {
          const payload = { ...r.item, category_id: r.cat.value || category.value };
          if (!wantExtra) {
            delete payload.faq;
            delete payload.changelog_md;
          }
          if (wantMedia && r.importImages?.length) {
            payload.import_media = true;
            payload.import_images = r.importImages;
            payload.generate_branded_cover = wantBrandedCover;
          }
          if (wantEnrich) {
            payload.enrich_factual = true;
          }
          if (wantAiSeo) {
            payload.ai_seo_rewrite = true;
          }
          return { rowRef: r, payload };
        });
      send(
        {
          action: 'start',
          source: source.value || null,
          rights: rights.checked,
        },
        selectedEntries,
      );
    }
  };

  // 1-click Concierge migration panel
  const conciergeBox = get('[data-concierge]');
  const openConciergeBtn = get('[data-open-concierge]');
  const conciergeUrl = get('[data-concierge-url]');
  const conciergeCount = get('[data-concierge-count]');
  const conciergeCovers = get('[data-concierge-covers]');
  const conciergeDocs = get('[data-concierge-docs]');
  const conciergeFaq = get('[data-concierge-faq]');
  const conciergeNotes = get('[data-concierge-notes]');
  const conciergeSubmit = get('[data-concierge-submit]');
  const conciergeStatus = get('[data-concierge-status]');
  const conciergeList = get('[data-concierge-list]');

  const refreshConcierge = async () => {
    const listEl = document.getElementById('import-concierge-list') || conciergeList;
    if (!listEl) return;
    if (typeof window.htmx?.ajax === 'function') {
      window.htmx.ajax('GET', '/seller/imports/concierge-fragment', {
        target: '#import-concierge-list',
        swap: 'outerMorph transition:true',
      });
      return;
    }
    try {
      const r = await fetch('/seller/imports/concierge', { cache: 'no-store', redirect: 'error' });
      if (!r.ok) return;
      const data = await r.json();
      listEl.replaceChildren();
      for (const req of data.requests || []) {
        const badge = { new: 'Принята в работу', in_progress: 'Переносим', completed: 'Готово', cancelled: 'Отменена' }[req.status] || req.status;
        listEl.append(
          el('li', req.profile_url + ' · ~' + req.estimated_modules + ' мод. · ' + badge, 'border-t py-2 wrap-anywhere'),
        );
      }
    } catch {
      // silent refresh failure
    }
  };

  if (openConciergeBtn && conciergeBox) {
    openConciergeBtn.onclick = () => {
      conciergeBox.open = true;
      if (conciergeUrl && !conciergeUrl.value) {
        conciergeUrl.value =
          (source.value && selectedSourceUrl()) ||
          get('[data-address]')?.value?.trim() ||
          '';
      }
      conciergeBox.scrollIntoView({ behavior: 'smooth', block: 'nearest' });
      refreshConcierge();
    };
  }
  if (conciergeSubmit) {
    conciergeSubmit.onclick = async () => {
      conciergeSubmit.disabled = true;
      conciergeStatus.textContent = 'Отправляем заявку команде…';
      try {
        const r = await fetch('/seller/imports/concierge', {
          method: 'POST',
          redirect: 'error',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({
            profile_url: conciergeUrl?.value?.trim() || '',
            estimated_modules: Number(conciergeCount?.value || 10),
            include_covers: Boolean(conciergeCovers?.checked),
            include_docs: Boolean(conciergeDocs?.checked),
            include_faq: Boolean(conciergeFaq?.checked),
            notes: conciergeNotes?.value?.trim() || '',
          }),
        });
        if (!r.ok) {
          conciergeStatus.textContent = await readError(r, 'Проверьте ссылку на профиль и повторите.');
        } else {
          conciergeStatus.textContent = 'Заявка создана! Команда перенесёт каталог и пришлёт уведомление в кабинет.';
          if (conciergeNotes) conciergeNotes.value = '';
          await refreshConcierge();
        }
      } catch {
        conciergeStatus.textContent = 'Не удалось отправить заявку. Повторите позже.';
      } finally {
        conciergeSubmit.disabled = false;
      }
    };
  }

  // GitHub / GitLab Releases sync panel
  const vcsBox = get('[data-vcs-sync]');
  const vcsProvider = get('[data-vcs-provider]');
  const vcsRepo = get('[data-vcs-repo]');
  const vcsGlob = get('[data-vcs-glob]');
  const vcsModule = get('[data-vcs-module]');
  const vcsModulePick = get('[data-vcs-module-pick]');
  const vcsToken = get('[data-vcs-token]');
  const vcsSyncDocs = get('[data-vcs-sync-docs]');
  const vcsDocsPath = get('[data-vcs-docs-path]');
  const vcsSave = get('[data-vcs-save]');
  const vcsStatus = get('[data-vcs-status]');
  const vcsSecretBox = get('[data-vcs-secret-box]');
  const vcsList = get('[data-vcs-list]');

  if (vcsModulePick && vcsModule) {
    vcsModulePick.onchange = () => {
      if (vcsModulePick.value) vcsModule.value = vcsModulePick.value;
    };
  }

  const runVcsSync = async (moduleId, btnEl) => {
    if (!moduleId) return;
    if (btnEl) btnEl.disabled = true;
    vcsStatus.textContent = 'Скачиваем последний релиз, запускаем сканер и обновляем README/docs…';
    try {
      const sr = await fetch('/seller/imports/vcs/sync', {
        method: 'POST',
        redirect: 'error',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ module_id: moduleId }),
      });
      if (!sr.ok) {
        vcsStatus.textContent = await readError(sr, 'Синхронизация не удалась.');
      } else {
        const res = await sr.json();
        const docsMsg = res.docs_imported > 0 ? ' · импортировано страниц документации: ' + res.docs_imported : '';
        vcsStatus.textContent =
          'Тег ' +
          res.tag +
          ' (' +
          res.filename +
          ') проверен: ' +
          res.scan_status +
          (res.quarantined ? ' (отправлен в карантин сканером)' : ' (история версий обновлена)') +
          docsMsg;
        await refreshVcs();
      }
    } catch {
      vcsStatus.textContent = 'Ошибка соединения при синхронизации релиза.';
    } finally {
      if (btnEl) btnEl.disabled = false;
    }
  };

  const runVcsDocsSync = async (moduleId, btnEl) => {
    if (!moduleId) return;
    if (btnEl) btnEl.disabled = true;
    vcsStatus.textContent = 'Читаем README.md и папку docs/ из репозитория…';
    try {
      const dr = await fetch('/seller/imports/vcs/docs-sync', {
        method: 'POST',
        redirect: 'error',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ module_id: moduleId }),
      });
      if (!dr.ok) {
        vcsStatus.textContent = await readError(dr, 'Не удалось импортировать документацию.');
      } else {
        const res = await dr.json();
        vcsStatus.textContent =
          res.docs_imported > 0
            ? 'Импортировано страниц документации: ' + res.docs_imported + ' (раздел «Инструкция по установке и настройке» обновлён).'
            : 'Файлы README.md / docs/*.md в репозитории не найдены.';
        await refreshVcs();
      }
    } catch {
      vcsStatus.textContent = 'Ошибка соединения при импорте документации.';
    } finally {
      if (btnEl) btnEl.disabled = false;
    }
  };

  if (vcsBox) {
    vcsBox.addEventListener('click', (ev) => {
      const syncBtn = ev.target?.closest?.('[data-vcs-sync-module]');
      if (syncBtn) {
        ev.preventDefault();
        runVcsSync(syncBtn.dataset.vcsSyncModule, syncBtn);
        return;
      }
      const docsBtn = ev.target?.closest?.('[data-vcs-docs-module]');
      if (docsBtn) {
        ev.preventDefault();
        runVcsDocsSync(docsBtn.dataset.vcsDocsModule, docsBtn);
      }
    });
  }

  const refreshVcs = async () => {
    const listEl = document.getElementById('import-vcs-list') || vcsList;
    if (!listEl) return;
    if (typeof window.htmx?.ajax === 'function') {
      window.htmx.ajax('GET', '/seller/imports/vcs-fragment', {
        target: '#import-vcs-list',
        swap: 'outerMorph transition:true',
      });
      return;
    }
    try {
      const r = await fetch('/seller/imports/vcs', { cache: 'no-store', redirect: 'error' });
      if (!r.ok) return;
      const data = await r.json();
      listEl.replaceChildren();
      for (const link of data.links || []) {
        const docsPart = link.sync_docs
          ? ' · Доки (' + (link.docs_path || 'docs') + '): ' + (link.last_docs_count || 0) + ' стр.'
          : '';
        const li = el(
          'li',
          link.module_title +
            ' · ' +
            link.provider.toUpperCase() +
            ' ' +
            link.repo_slug +
            ' (' +
            link.asset_glob +
            ')' +
            (link.last_tag ? ' · ' + link.last_tag + ' [' + (link.last_scan_status || link.last_status) + ']' : '') +
            docsPart,
          'border-t py-2 flex flex-wrap items-center gap-2 wrap-anywhere',
        );
        const sBtn = btn('Проверить последний тег', () => runVcsSync(link.module_id, sBtn));
        const dBtn = btn('Импортировать README + docs/', () => runVcsDocsSync(link.module_id, dBtn));
        li.append(sBtn, dBtn);
        listEl.append(li);
      }
    } catch {
      // silent refresh failure
    }
  };

  if (vcsSave) {
    vcsSave.onclick = async () => {
      vcsSave.disabled = true;
      vcsStatus.textContent = 'Сохраняем подключение…';
      try {
        const tok = vcsToken?.value?.trim() || '';
        const r = await fetch('/seller/imports/vcs', {
          method: 'POST',
          redirect: 'error',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({
            module_id: vcsModule?.value?.trim() || '',
            provider: vcsProvider?.value || 'github',
            repo_slug: vcsRepo?.value?.trim() || '',
            asset_glob: vcsGlob?.value?.trim() || '*.ocmod.zip',
            is_private: Boolean(tok),
            access_token: tok || null,
            sync_docs: !vcsSyncDocs || Boolean(vcsSyncDocs.checked),
            docs_path: vcsDocsPath?.value?.trim() || 'docs',
            enabled: true,
          }),
        });
        if (!r.ok) {
          vcsStatus.textContent = await readError(r, 'Проверьте UUID модуля, репозиторий и шаблон .zip.');
        } else {
          const data = await r.json();
          if (vcsToken) vcsToken.value = '';
          vcsStatus.textContent = 'Синхронизация настроена! Сохраните Webhook Secret ниже (показывается один раз).';
          if (vcsSecretBox) {
            vcsSecretBox.replaceChildren(
              el('p', 'Webhook URL: ' + location.origin + data.webhook_path),
              el('p', 'Webhook Secret: ' + data.webhook_secret),
            );
            vcsSecretBox.classList.remove('hidden');
          }
          await refreshVcs();
        }
      } catch {
        vcsStatus.textContent = 'Не удалось сохранить настройки GitHub / GitLab.';
      } finally {
        vcsSave.disabled = false;
      }
    };
  }
  if (conciergeBox) conciergeBox.ontoggle = () => { if (conciergeBox.open) refreshConcierge(); };

  document.addEventListener('miro:import-source-ws', (ev) => {
    if (!isBoxOpen()) return;
    const detail = ev?.detail;
    if (detail?.phase === 'verified' && detail?.address) {
      setClaimStatus('Профиль ' + detail.address + ' подтверждён — можно начинать сканирование.', 'success');
    } else if (detail?.phase === 'revoked' && detail?.address) {
      setClaimStatus(
        'Заявка ' + detail.address + ' отозвана' + (detail.reason ? ': ' + detail.reason : '.'),
        'warn',
      );
    }
    refresh({ skipHistoryDom: true });
  });

  document.addEventListener('miro:vcs-sync-ws', () => {
    if (isBoxOpen() && typeof refreshVcs === 'function') refreshVcs();
  });

  if (transferBc) {
    transferBc.onmessage = (ev) => {
      if (ev?.data?.type === 'sync' && isBoxOpen() && !document.hidden) {
        refresh({ skipHistoryDom: true });
      }
    };
  }

  document.addEventListener('miro:import-ws', (ev) => {
    const p = ev?.detail;
    if (!p || !isBoxOpen()) return;
    clearTimeout(timer);
    if (Number(p.queued || 0) > 0) {
      hadActiveQueue = true;
      const nowSec = Math.floor(Date.now() / 1000);
      const processed = Number(p.processed || 0);
      const elapsed = p.started_at ? Math.max(1, nowSec - Number(p.started_at)) : 1;
      const perItem = processed >= 2 ? Math.min(25, Math.max(0.35, elapsed / processed)) : 1.4;
      const etaStr = formatEtaRu(Math.round(Number(p.queued) * perItem));
      const detailParts = [
        p.last_title ? 'Последний: ' + p.last_title : 'В очереди: ' + p.queued,
      ];
      if (Number(p.media_total || 0) > 0) {
        detailParts.push('AVIF: ' + Number(p.media_imported || 0) + '/' + Number(p.media_total || 0));
      }
      if (Number(p.ai_seo_total || 0) > 0) {
        detailParts.push('ИИ-SEO: ' + Number(p.ai_seo_done || 0) + '/' + Number(p.ai_seo_total || 0));
      }
      if (etaStr) detailParts.push('осталось ' + etaStr);
      updateTracker({
        stage: 'processing',
        percent: Number(p.percent || 15),
        headline:
          'Создаём черновики и конвертируем AVIF (' +
          processed +
          ' из ' +
          Number(p.total || 0) +
          ')',
        detail: detailParts.join(' · '),
        metrics: [
          'Готово черновиков: ' + Number(p.saved || 0) + ' / ' + Number(p.total || 0),
          'В очереди: ' + Number(p.queued || 0),
          Number(p.media_total || 0) > 0
            ? 'AVIF галерея: ' + Number(p.media_imported || 0) + ' / ' + Number(p.media_total || 0)
            : 'AVIF галерея: без фото',
          Number(p.ai_seo_total || 0) > 0
            ? 'ИИ-SEO: ' + Number(p.ai_seo_done || 0) + ' / ' + Number(p.ai_seo_total || 0)
            : Number(p.warnings || 0) > 0
              ? 'С предупреждениями: ' + Number(p.warnings || 0)
              : 'Без предупреждений',
        ],
        cancelBatch: p.batch || '',
      });
      syncStudioState();
    }
    watchQueue();
    scheduleHistoryMorph();
  });

  document.addEventListener('miro:import-ws-done', (ev) => {
    const p = ev?.detail;
    if (!p) return;
    clearTimeout(timer);
    if (historyMorphTimer !== null) {
      clearTimeout(historyMorphTimer);
      historyMorphTimer = null;
    }
    hadActiveQueue = false;
    const savedCount = Number(p.saved || 0);
    const totalCount = Number(p.total || 0);
    const cancelledCount = Number(p.cancelled || 0);
    const warningsCount = Number(p.warnings || 0);
    const mediaImported = Number(p.media_imported || 0);
    const isCancelled = cancelledCount > 0 && savedCount === 0;
    if (isBoxOpen()) {
      updateTracker({
        stage: isCancelled ? 'cancelled' : 'done',
        percent: 100,
        headline: isCancelled
          ? 'Импорт партии отменён (' + cancelledCount + ' из ' + totalCount + ')'
          : 'Импорт завершён: ' + savedCount + ' из ' + totalCount + ' черновиков готовы',
        detail: isCancelled
          ? 'Оставшиеся строки сняты с очереди.'
          : [
              mediaImported > 0 ? 'AVIF-обложки: ' + mediaImported + ' фото' : '',
              warningsCount > 0 ? 'требуют проверки: ' + warningsCount : 'без предупреждений',
            ]
              .filter(Boolean)
              .join(' · '),
        metrics: [
          'Создано черновиков: ' + savedCount,
          mediaImported > 0 ? 'Конвертировано в AVIF: ' + mediaImported : 'Без конвертации AVIF',
          warningsCount > 0 ? 'Предупреждений: ' + warningsCount : 'Ошибок: 0',
        ],
      });
      syncStudioState();
      if (refreshHistoryFragment()) {
        refresh({ skipHistoryDom: true });
      } else {
        refresh();
      }
    }
  });

  document.addEventListener('miro:live-ws-state', (ev) => {
    const open = Boolean(ev?.detail?.open);
    if (open && isBoxOpen() && !document.hidden && hadActiveQueue) refresh();
    else watchQueue();
  });

  document.addEventListener('miro:import-refresh', () => {
    if (isBoxOpen()) refresh();
  });
  document.addEventListener('visibilitychange', () => {
    if (document.hidden) clearTimeout(timer);
    else if (isBoxOpen()) refresh();
  });
  if (box.tagName === 'DETAILS') {
    box.ontoggle = () => {
      if (isBoxOpen()) refresh();
      else {
        ++tick;
        clearTimeout(timer);
        if (scanAbort) {
          scanAbort.abort();
          scanAbort = null;
        }
      }
    };
  }
  window.addEventListener('hashchange', () => {
    if (location.hash === '#transfer' && box.tagName === 'DETAILS') box.open = true;
  });
  if (box.tagName !== 'DETAILS') {
    refresh();
    refreshConcierge();
  } else if (location.hash === '#transfer') {
    box.open = true;
    box.scrollIntoView();
  }
})();
