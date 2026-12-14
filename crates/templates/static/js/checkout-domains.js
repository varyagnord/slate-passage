const domainFieldset = document.querySelector('[data-domain-fieldset]');
if (domainFieldset) {
  const deferredToggle = domainFieldset.querySelector('[data-deferred-toggle]');
  const mainDomains = domainFieldset.querySelector('[data-main-domains]');
  const inputsBox = domainFieldset.querySelector('[data-domain-inputs]');
  const preview = domainFieldset.querySelector('[data-domain-preview]');

  const canonicalize = (raw) =>
    raw
      .trim()
      .toLowerCase()
      .replace(/^https?:\/\//, '')
      .replace(/\/.*$/, '')
      .replace(/^www\./, '')
      .replace(/\.$/, '');

  const syncDeferred = () => {
    if (!deferredToggle || !mainDomains || !inputsBox) return;
    const isDeferred = deferredToggle.checked;
    mainDomains.required = !isDeferred;
    inputsBox.classList.toggle('opacity-50', isDeferred);
  };

  const syncPreview = () => {
    if (!mainDomains || !preview) return;
    const cleaned = mainDomains.value
      .split(/\r?\n/)
      .map(canonicalize)
      .filter(Boolean);
    preview.textContent = cleaned.length
      ? `Нормализовано: ${cleaned.join(', ')}`
      : '';
    preview.hidden = cleaned.length === 0;
  };

  if (deferredToggle) {
    deferredToggle.addEventListener('change', syncDeferred);
    syncDeferred();
  }
  if (mainDomains) {
    mainDomains.addEventListener('input', syncPreview);
    syncPreview();
  }
}
