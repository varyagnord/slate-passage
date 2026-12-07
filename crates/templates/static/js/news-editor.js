const toolbar = document.querySelector("[data-news-toolbar]");
const editor = document.querySelector("#news-markdown");

if (toolbar && editor) {
  toolbar.hidden = false;
  toolbar.addEventListener("click", (event) => {
    const button = event.target.closest("button[data-mark]");
    if (!button) return;
    const start = editor.selectionStart;
    const end = editor.selectionEnd;
    const selected = editor.value.slice(start, end);
    const patterns = {
      bold: ["**", selected || "важное", "**"],
      heading: ["\n\n## ", selected || "Подзаголовок", "\n\n"],
      list: ["\n\n- ", selected || "Пункт списка", "\n"],
      link: ["[", selected || "название ссылки", "](https://)"],
    };
    const [before, content, after] = patterns[button.dataset.mark];
    if (editor.value.length + before.length + content.length + after.length - (end - start) > editor.maxLength) return;
    editor.setRangeText(before + content + after, start, end, "select");
    editor.focus();
    if (button.dataset.mark === "link" && selected) {
      editor.setSelectionRange(start + before.length + content.length + 2, start + before.length + content.length + after.length - 1);
    } else {
      editor.setSelectionRange(start + before.length, start + before.length + content.length);
    }
    editor.dispatchEvent(new Event("input", {bubbles: true}));
  });
}
