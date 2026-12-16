(() => {
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
    const parts = [];
    const range = document.createRange();
    let size = 0;
    while (walker.nextNode()) {
        const node = walker.currentNode, el = node.parentElement;
        const text = node.textContent.trim();
        if (!text || !el || el.isContentEditable ||
            el.closest('input, textarea, select, iframe, frame, object, [data-private], [contenteditable], script, style, [hidden], [aria-hidden="true"]')) continue;
        range.selectNodeContents(node);
        if (!range.getClientRects().length || !el.checkVisibility({opacityProperty: true, visibilityProperty: true})) continue;
        size += text.length + 1;
        if (size > 4000000) return {url: location.href, tooLarge: true};
        parts.push(text);
    }
    return {url: location.href, title: document.title, text: parts.join('\n')};
})()
