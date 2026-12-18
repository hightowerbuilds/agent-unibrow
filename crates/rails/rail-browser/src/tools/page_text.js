// The page's text as a person sees it, for strict reads and Jev's page
// answers. Called as `(page_text)(limit)`.
//
// Leaves out what a person can't see (hidden by CSS, zero opacity,
// aria-hidden, [hidden], no layout box) and what isn't page text (form
// fields and their values, private fields, editable regions, frames,
// scripts). Text in one block stays on one line; blocks, line breaks and
// table rows start new lines; cells in a row are separated by tabs.
(limit) => {
    const skip = 'input, textarea, select, iframe, frame, object, [data-private], [contenteditable], script, style, ' +
        '[hidden], [aria-hidden="true"]';
    const display = new Map();
    const block = el => {
        for (let e = el; e && e !== document.body; e = e.parentElement) {
            let d = display.get(e);
            if (d === undefined) {
                d = getComputedStyle(e).display;
                display.set(e, d);
            }
            if (!d.startsWith('inline') && d !== 'contents') return e;
        }
        return document.body;
    };
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT | NodeFilter.SHOW_ELEMENT);
    const range = document.createRange();
    let text = '', prev = null, prevRaw = '', lineBreak = false, truncated = false;
    while (walker.nextNode()) {
        const node = walker.currentNode;
        if (node.nodeType === 1) {
            if (node.tagName === 'BR') lineBreak = true;
            continue;
        }
        const el = node.parentElement, raw = node.textContent, t = raw.trim();
        if (!t || !el || el.isContentEditable || el.closest(skip)) continue;
        range.selectNodeContents(node);
        if (!range.getClientRects().length || !el.checkVisibility({opacityProperty: true, visibilityProperty: true})) continue;
        const box = block(el);
        let sep = '';
        if (prev) {
            if (lineBreak) sep = '\n';
            else if (box === prev) sep = /\s$/.test(prevRaw) || /^\s/.test(raw) ? ' ' : '';
            else {
                const cell = e => display.get(e) === 'table-cell';
                sep = cell(box) && cell(prev) && box.parentElement === prev.parentElement ? '\t' : '\n';
            }
        }
        if (text.length + sep.length + t.length > limit) {
            text += sep + t.slice(0, Math.max(0, limit - text.length - sep.length));
            truncated = true;
            break;
        }
        text += sep + t;
        prev = box;
        prevRaw = raw;
        lineBreak = false;
    }
    return {url: location.href, title: document.title, text, truncated};
}
