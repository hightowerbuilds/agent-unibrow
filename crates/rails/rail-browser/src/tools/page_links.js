// The page's links as a person sees them, for Jev's "Pick for me". Called
// as `(page_links)(limit)`; returns {url, title, links: [{url, text}]}.
//
// Each link comes with the card around it (a product's price, a story's
// date): the largest box holding no other link target. Leaves out what
// page_text.js leaves out: hidden text, form values and private fields.
(limit) => {
    const skip = 'input, textarea, select, iframe, frame, object, [data-private], [contenteditable], script, style, ' +
        '[hidden], [aria-hidden="true"]';
    const shown = el => el.checkVisibility({opacityProperty: true, visibilityProperty: true});
    const target = a => a.href.split('#')[0];
    const here = location.href.split('#')[0];
    const words = root => {
        const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
        const parts = [];
        let size = 0;
        while (size < 300 && walker.nextNode()) {
            const t = walker.currentNode.textContent.replace(/\s+/g, ' ').trim(), el = walker.currentNode.parentElement;
            if (!t || !el || el.closest(skip) || !shown(el) || !el.getClientRects().length) continue;
            parts.push(t);
            size += t.length + 1;
        }
        return parts.join(' ').slice(0, 300);
    };
    const links = new Map();
    for (const a of document.querySelectorAll('a[href]')) {
        if (links.size >= limit) break;
        if (!/^https?:$/.test(a.protocol) || target(a) === here || a.closest(skip) || !shown(a)) continue;
        let box = a;
        for (let e = a.parentElement, i = 0; e && e !== document.body && i < 6; e = e.parentElement, i++) {
            if ([...e.querySelectorAll('a[href]')].some(o => target(o) !== target(a))) break;
            box = e;
        }
        const name = words(a), text = words(box);
        // A link with only a picture is named by its card.
        if ((name || text).length < 2) continue;
        const old = links.get(target(a));
        if (!old || text.length > old.text.length) links.set(target(a), {url: a.href, name: name || text, text});
    }
    return {url: location.href, title: document.title, links: [...links.values()]};
}
