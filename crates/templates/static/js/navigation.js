const menu = document.querySelector('[data-site-menu]');
if (menu) {
  document.addEventListener('keydown', event => {
    if (event.key === 'Escape' && menu.open) {
      menu.open = false;
      menu.querySelector('summary').focus();
    }
  });
  document.addEventListener('click', event => {
    if (menu.open && !menu.contains(event.target)) menu.open = false;
  });
}

for (const disclosure of document.querySelectorAll('details[data-catalog-menu]')) {
  const close = () => { disclosure.open = false; };
  disclosure.addEventListener('keydown', event => {
    if (event.key !== 'Escape' || !disclosure.open) return;
    event.preventDefault();
    event.stopPropagation();
    close();
    disclosure.querySelector('summary').focus();
  });
  document.addEventListener('pointerdown', event => {
    if (disclosure.open && !disclosure.contains(event.target)) close();
  });
  disclosure.addEventListener('focusout', event => {
    if (event.relatedTarget && !disclosure.contains(event.relatedTarget)) close();
  });
}
