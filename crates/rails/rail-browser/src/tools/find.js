// Runs in the main frame's isolated world. A site can have its own find()
// (the store finder asks for location). Never call it or change the user's
// selection. A detached Range gives the shell a box for its own highlight.
(query, sensitive, copy) => {
  const result = { count: 0, snippets: [], first: null, rect: null };
  if (!document.body || !query) return result;

  // Keep source offsets in UTF-16, just like Range and RegExp. Inline markup
  // can divide a word. Separate blocks so adjacent paragraphs cannot make one.
  const range = document.createRange();
  const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  const skip = sensitive + ', input, textarea, select, script, style, noscript';
  const spans = [];
  let text = '', previousBlock;
  for (let node; (node = walker.nextNode());) {
    const el = node.parentElement;
    if (!node.length || el.closest(skip) || getComputedStyle(el).visibility !== 'visible') continue;
    range.selectNodeContents(node);
    if (!range.getClientRects().length) continue;
    let block = el;
    while (block.parentElement && ['inline', 'contents'].includes(getComputedStyle(block).display)) {
      block = block.parentElement;
    }
    if (text && (previousBlock !== block || node.previousSibling?.nodeName === 'BR')) text += '\n';
    previousBlock = block;
    if (!copy) spans.push({ node, start: text.length });
    text += node.data;
  }

  // Literal, case-insensitive matches preserve the original spelling even
  // when case conversion would change the length of the preceding text.
  const pattern = new RegExp(query.split(/\s+/).map(RegExp.escape).join('\\s+'), 'giu');
  for (const match of text.matchAll(pattern)) {
    const end = match.index + match[0].length;
    if (copy) {
      result.first = match[0];
      return result;
    }
    if (++result.count <= 8) {
      result.snippets.push(text.slice(Math.max(0, match.index - 70), end + 70).replace(/\s+/g, ' ').trim());
    }
    if (result.count !== 1) continue;
    const first = spans.find(s => s.start + s.node.length > match.index);
    const last = spans.find(s => s.start + s.node.length >= end);
    if (!first || !last) continue;
    range.setStart(first.node, Math.max(0, match.index - first.start));
    range.setEnd(last.node, end - last.start);
    first.node.parentElement.scrollIntoView({ block: 'nearest', inline: 'nearest', behavior: 'instant' });
    const r = range.getBoundingClientRect();
    if (r.width && r.height) result.rect = { x: r.x, y: r.y, width: r.width, height: r.height };
  }
  return result;
}
