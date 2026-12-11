const engine = document.querySelector('[data-forum-grammar]')?.dataset.forumGrammar;
const selector = 'pre > code[class*="language-"]:not([data-highlighted])';
let bundle;
async function paint(root) {
  const blocks = root.querySelectorAll(selector);
  if (!blocks.length || !engine) return;
  try {
    bundle ??= import(engine);
    const {highlight} = await bundle;
    for (const code of blocks) if (code.isConnected && !code.dataset.highlighted) highlight(code);
  } catch { bundle = undefined; }
}
paint(document);
document.addEventListener('htmx:after:swap', () => paint(document));
// HTMX can swap a response before scripts in the fragment are initialized.
const area = document.querySelector('main');
if (area) new MutationObserver(records => {
  for (const r of records) for (const node of r.addedNodes) if (node.nodeType === 1 && node.querySelector(selector)) paint(node);
}).observe(area, {subtree:true, childList:true});
