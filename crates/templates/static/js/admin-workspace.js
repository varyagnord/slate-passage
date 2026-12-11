(() => {
  const palette = document.getElementById('staff-quick');
  if (!palette) return;
  const search = document.getElementById('staff-search');
  const links = [...palette.querySelectorAll('a')];
  const empty = document.getElementById('staff-search-empty');
  const fold = (text) => text.toLocaleLowerCase('ru').replaceAll('ё', 'е');
  function filter() {
    const query = fold(search.value.trim());
    for (const link of links) {
      link.hidden = !fold(`${link.textContent} ${link.dataset.group}`).includes(query);
    }
    empty.hidden = links.some((link) => !link.hidden);
  }
  search.addEventListener('input', filter);
  palette.addEventListener('close', () => { search.value = ''; filter(); });
  palette.addEventListener('keydown', (event) => {
    const visible = links.filter((link) => !link.hidden);
    if (!visible.length) return;
    if (event.key === 'Enter' && event.target === search) {
      event.preventDefault();
      visible[0].click();
    }
    if (!['ArrowDown', 'ArrowUp'].includes(event.key)) return;
    event.preventDefault();
    const index = visible.indexOf(event.target);
    if (event.key === 'ArrowUp' && index <= 0) search.focus();
    else visible[Math.min(index + (event.key === 'ArrowDown' ? 1 : -1), visible.length - 1)].focus();
  });
  document.addEventListener('keydown', (event) => {
    if (!(event.metaKey || event.ctrlKey) || event.altKey || event.shiftKey || event.key.toLowerCase() !== 'k') return;
    if (document.querySelector('dialog[open]:not(#staff-quick)')) return;
    event.preventDefault();
    if (palette.open) palette.close(); else palette.showModal();
  });
  if (!('commandForElement' in HTMLButtonElement.prototype)) {
    for (const button of document.querySelectorAll('[commandfor]')) {
      button.addEventListener('click', () => document.getElementById(button.getAttribute('commandfor')).showModal());
    }
  }
})();
