// Review-only factual enrichment helper for the module editor.
// Never overwrites title, summary, description or FAQ without explicit author confirmation.
const box = document.querySelector('[data-enrich-box]');

if (box) {
  const form = box.closest('form');
  const trigger = box.querySelector('[data-enrich-run]');
  const useAiToggle = box.querySelector('[data-enrich-ai]');
  const statusEl = box.querySelector('[data-enrich-status]');
  const resultEl = box.querySelector('[data-enrich-result]');
  const maxFaq = 12;

  const el = (tag, text = '', cls = '') => {
    const node = document.createElement(tag);
    if (text) node.textContent = text;
    if (cls) node.className = cls;
    return node;
  };

  const getCheckedSpecs = () => {
    const builds = [];
    const php = [];
    for (const input of form.querySelectorAll('[data-spec]:checked')) {
      const label = input.closest('label')?.textContent?.trim();
      if (!label) continue;
      const legend = input.closest('fieldset')?.querySelector('legend')?.textContent || '';
      if (/php/i.test(legend)) {
        php.push(label);
      } else if (/opencart|ocstore|сборк|cms/i.test(legend)) {
        builds.push(label);
      } else if (/^php\b/i.test(label)) {
        php.push(label);
      }
    }
    return { builds, php };
  };

  const getExistingFaq = () => {
    const list = form.querySelector('[data-faq-list]');
    if (!list) return [];
    const pairs = [];
    for (const li of list.children) {
      const q = li.querySelector('[data-faq-question]')?.value?.trim() || '';
      const a = li.querySelector('[data-faq-answer]')?.value?.trim() || '';
      if (q && a) pairs.push([q, a]);
    }
    return pairs;
  };

  const appendFaqPairs = (pairs) => {
    const faqDetails = form.querySelector('[data-product-faq]');
    const list = form.querySelector('[data-faq-list]');
    const template = form.querySelector('[data-faq-row]');
    const addBtn = form.querySelector('[data-faq-add]');
    if (!list || !template) return 0;
    const existing = new Set(
      getExistingFaq().map(([q]) => q.toLowerCase().trim()),
    );
    let added = 0;
    for (const [q, a] of pairs) {
      if (list.childElementCount >= maxFaq) break;
      const key = String(q).toLowerCase().trim();
      if (!key || existing.has(key)) continue;
      list.append(template.content.cloneNode(true));
      const row = list.lastElementChild;
      const qInput = row.querySelector('[data-faq-question]');
      const aInput = row.querySelector('[data-faq-answer]');
      if (qInput && aInput) {
        qInput.value = q;
        aInput.value = a;
        qInput.dispatchEvent(new Event('input', { bubbles: true }));
        added += 1;
        existing.add(key);
      }
    }
    if (addBtn) addBtn.disabled = list.childElementCount >= maxFaq;
    if (faqDetails && added > 0) faqDetails.open = true;
    return added;
  };

  const renderSuggestion = (data) => {
    resultEl.replaceChildren();
    resultEl.hidden = false;

    const head = el('div', '', 'flex flex-wrap items-center justify-between gap-2 text-xs');
    head.append(
      el(
        'strong',
        data.source === 'ai'
          ? 'Черновик подготовлен ИИ с проверкой фактов'
          : 'Черновик собран по подтверждённым фактам карточки',
        'text-(--ink)',
      ),
    );
    const closeBtn = el('button', 'Скрыть', 'admin-link');
    closeBtn.type = 'button';
    closeBtn.onclick = () => {
      resultEl.hidden = true;
      resultEl.replaceChildren();
    };
    head.append(closeBtn);
    resultEl.append(head);

    if (Array.isArray(data.fact_warnings) && data.fact_warnings.length) {
      const warnBox = el(
        'div',
        '',
        'rounded-lg border border-amber-300 bg-amber-50 p-2.5 text-xs text-amber-950 space-y-1',
      );
      warnBox.append(el('strong', 'Проверьте перед применением (не найдено в исходном тексте):'));
      for (const w of data.fact_warnings) {
        warnBox.append(el('p', '• ' + w));
      }
      resultEl.append(warnBox);
    }

    if (data.suggested_summary) {
      const sumCard = el('div', '', 'rounded-lg border border-(--border) bg-white p-3 space-y-2 text-sm');
      sumCard.append(el('p', 'Краткое описание:', 'font-semibold text-xs text-(--muted)'));
      sumCard.append(el('p', data.suggested_summary));
      const applySum = el('button', 'Применить краткое описание', 'admin-link');
      applySum.type = 'button';
      applySum.onclick = () => {
        const field = form.querySelector('[name="summary"]');
        if (field) {
          field.value = data.suggested_summary;
          field.dispatchEvent(new Event('input', { bubbles: true }));
          statusEl.textContent = 'Краткое описание обновлено. Не забудьте сохранить карточку.';
          statusEl.dataset.tone = 'success';
          applySum.textContent = 'Применено ✓';
        }
      };
      sumCard.append(applySum);
      resultEl.append(sumCard);
    }

    if (Array.isArray(data.suggested_faq) && data.suggested_faq.length) {
      const existingSet = new Set(getExistingFaq().map(([q]) => q.toLowerCase().trim()));
      const newPairs = data.suggested_faq.filter(
        ([q]) => !existingSet.has(String(q).toLowerCase().trim()),
      );
      if (newPairs.length) {
        const faqCard = el('div', '', 'rounded-lg border border-(--border) bg-white p-3 space-y-2 text-sm');
        faqCard.append(el('p', 'Предложенные вопросы для FAQ:', 'font-semibold text-xs text-(--muted)'));
        const checks = [];
        for (const [q, a] of newPairs) {
          const label = el('label', '', 'flex items-start gap-2 rounded border border-(--border) p-2 cursor-pointer');
          const cb = el('input');
          cb.type = 'checkbox';
          cb.checked = true;
          cb.className = 'mt-1';
          const textWrap = el('span', '', 'min-w-0 space-y-0.5 text-xs');
          textWrap.append(el('strong', q, 'block text-sm'), el('span', a, 'block text-(--muted)'));
          label.append(cb, textWrap);
          faqCard.append(label);
          checks.push({ cb, pair: [q, a] });
        }
        const applyFaq = el('button', 'Добавить отмеченные в FAQ', 'admin-link');
        applyFaq.type = 'button';
        applyFaq.onclick = () => {
          const chosen = checks.filter((c) => c.cb.checked).map((c) => c.pair);
          const count = appendFaqPairs(chosen);
          statusEl.textContent = count
            ? `Добавлено вопросов в FAQ: ${count}. Проверьте формулировки и сохраните карточку.`
            : 'Новых вопросов для добавления не выбрано (или достигнут лимит 12).';
          statusEl.dataset.tone = count ? 'success' : 'info';
          if (count) applyFaq.textContent = `Добавлено в FAQ (${count}) ✓`;
        };
        faqCard.append(applyFaq);
        resultEl.append(faqCard);
      }
    }

    if (data.facts_block_html) {
      const descField = form.querySelector('#product-html');
      if (descField && !descField.value.includes('Краткая сводка и совместимость')) {
        const addTable = el('button', 'Добавить таблицу совместимости в конец описания', 'admin-link');
        addTable.type = 'button';
        addTable.onclick = () => {
          if (descField.value.includes('Краткая сводка и совместимость')) {
            statusEl.textContent = 'Таблица совместимости уже есть в описании.';
            statusEl.dataset.tone = 'info';
            return;
          }
          if (descField.value.length + data.facts_block_html.length > 59500) {
            statusEl.textContent = 'Недостаточно свободного места в описании.';
            statusEl.dataset.tone = 'warn';
            return;
          }
          descField.value = descField.value.trimEnd() + '\n' + data.facts_block_html;
          descField.dispatchEvent(new Event('input', { bubbles: true }));
          statusEl.textContent = 'Таблица совместимости добавлена в описание. Проверьте и сохраните карточку.';
          statusEl.dataset.tone = 'success';
          addTable.textContent = 'Добавлено в описание ✓';
          addTable.disabled = true;
        };
        resultEl.append(addTable);
      }
    }

    if (data.seo_slug_hint || data.cover_alt_hint) {
      const seoHint = el(
        'p',
        `Рекомендуемый alt для обложки: «${data.cover_alt_hint || ''}» · SEO-имя файла: ${data.seo_slug_hint || ''}.avif`,
        'text-xs text-(--muted)',
      );
      resultEl.append(seoHint);
    }
  };

  trigger?.addEventListener('click', async () => {
    const title = form.querySelector('[name="title"]')?.value?.trim() || '';
    const summary = form.querySelector('[name="summary"]')?.value?.trim() || '';
    const content = form.querySelector('#product-html')?.value || '';
    if (title.length < 2) {
      statusEl.textContent = 'Сначала укажите название модуля.';
      return;
    }
    const { builds, php } = getCheckedSpecs();
    const rawPrice = (form.querySelector('[name="price"]')?.value || '').replace(',', '.');
    const isFree = Number(rawPrice) === 0;
    const testCopyInput = form.querySelector('[name="test_copy"]:checked');
    const testCopy = testCopyInput ? testCopyInput.value === 'true' : null;
    trigger.disabled = true;
    statusEl.textContent = 'Готовим сводку и проверяем факты…';
    try {
      const res = await fetch('/seller/imports/enrich-draft', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          title,
          summary,
          content,
          builds,
          php,
          is_free: isFree,
          test_copy: testCopy,
          existing_faq: getExistingFaq(),
          use_ai: Boolean(useAiToggle?.checked),
        }),
      });
      const data = await res.json();
      if (!res.ok) {
        statusEl.textContent = data?.error || data?.message || 'Не удалось подготовить сводку.';
        return;
      }
      renderSuggestion(data);
      statusEl.textContent = 'Готово — проверьте предложения и выберите, что применить.';
    } catch {
      statusEl.textContent = 'Ошибка соединения. Попробуйте ещё раз.';
    } finally {
      trigger.disabled = false;
    }
  });
}
