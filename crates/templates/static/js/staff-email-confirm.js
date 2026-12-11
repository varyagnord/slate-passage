(() => {
  const token = location.hash.slice(1);
  if (!/^[\w-]{43}$/.test(token)) return;
  const input = document.getElementById('staff-email-code');
  input.value = token;
  input.type = 'hidden';
  document.getElementById('staff-email-manual').hidden = true;
  history.replaceState(null, '', location.pathname);
})();
