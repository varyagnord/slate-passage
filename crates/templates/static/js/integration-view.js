'use strict';

for (const field of document.querySelectorAll('[data-copy-focus]')) {
  field.addEventListener('focus', () => field.select());
}
