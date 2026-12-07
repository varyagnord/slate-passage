const siteHome = document.querySelector('[data-site-home]');
const parts = location.pathname.split('/');
const section = parts[1] === document.documentElement.lang ? parts[2] : parts[1];
const docsHost = siteHome && location.origin !== new URL(siteHome.href).origin;
const activeSection = docsHost || section === 'docs-portal' ? 'docs'
  : ['module', 'checkout'].includes(section) ? 'catalog'
  : section || 'home';

for (const link of document.querySelectorAll('header [data-nav-section]')) {
  if (link.dataset.navSection === activeSection) {
    link.setAttribute('aria-current', link.pathname === location.pathname ? 'page' : 'location');
  }
}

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
  const close = () => {disclosure.open = false;};
  for (const link of disclosure.querySelectorAll('[data-catalog-section]')) {
    if (location.pathname === link.pathname && location.origin === link.origin) {
      link.setAttribute('aria-current', 'page');
    }
  }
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
