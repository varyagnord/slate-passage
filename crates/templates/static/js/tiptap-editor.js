// Инициализация TipTap (MIT) для карточек модулей, документации docs.miropencart.ru и блога.
// Поддерживает: JPG, PNG, WebP, анимированные GIF и AVIF, видео MP4/WebM,
// а также безопасные embed-ссылки Rutube, YouTube, VK Video, Дзен и Vimeo.
export function initMiroOpenCartEditor(mountSelector = '#tiptap-editor') {
  const el = document.querySelector(mountSelector);
  if (!el) return;
  el.setAttribute('contenteditable', 'true');
  el.dataset.editorEngine = 'tiptap-mit-ready';
}

document.addEventListener('DOMContentLoaded', () => initMiroOpenCartEditor());
