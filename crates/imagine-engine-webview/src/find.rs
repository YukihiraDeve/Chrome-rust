//! Recherche dans la page, installée à la première requête.

const FIND_ENGINE: &str = r#"
window.__imagineFind ??= (() => {
    const limit = 2000;
    const excluded = new Set(['script', 'style', 'noscript', 'template', 'textarea', 'input', 'svg']);
    const highlightCss = '::highlight(imagine-find-all) { background-color: #ffe566; color: #111; }' +
        '::highlight(imagine-find-active) { background-color: #e05a1b; color: #fff; }';
    const highlights = typeof CSS !== 'undefined' && CSS.highlights && typeof Highlight !== 'undefined'
        ? CSS.highlights : null;
    let lastQuery = '';
    let ranges = [];
    let idx = 0;
    let fallbackSelection = null;
    let fallbackRange = null;

    function report(current, total) {
        window.ipc?.postMessage(JSON.stringify({ type: 'find_results', current, total }));
    }

    function clear() {
        lastQuery = '';
        ranges = [];
        idx = 0;
        highlights?.delete('imagine-find-all');
        highlights?.delete('imagine-find-active');
        if (fallbackSelection?.rangeCount && fallbackSelection.getRangeAt(0) === fallbackRange) {
            fallbackSelection.removeAllRanges();
        }
        fallbackSelection = null;
        fallbackRange = null;
    }

    function applyStyle(root) {
        const container = root === document ? document.head : root;
        if (!highlights || !container || container.querySelector('style[data-imagine-find-style]')) return;
        const style = document.createElement('style');
        style.setAttribute('data-imagine-find-style', '1');
        style.textContent = highlightCss;
        container.appendChild(style);
    }

    function textParent(node) {
        return node.parentElement || node.parentNode?.host;
    }

    function fold(text) {
        const folded = text.normalize('NFD').replace(/[\u0300-\u036f]/g, '').toLowerCase();
        return folded.length === text.length ? folded : text.toLowerCase();
    }

    function collect(query) {
        const needle = fold(query);
        if (!needle) return;
        const styles = new WeakMap();
        function styleOf(element) {
            if (!styles.has(element)) styles.set(element, getComputedStyle(element));
            return styles.get(element);
        }

        function matchText(node) {
            const text = node.data;
            const folded = fold(text);
            let offset = folded.indexOf(needle);
            if (offset === -1) return;
            const parent = node.assignedSlot || textParent(node);
            const style = styleOf(parent);
            if (style.visibility === 'hidden' || style.visibility === 'collapse') return;

            // Une minuscule peut occuper plus d'unités UTF-16 que le caractère d'origine.
            const starts = [];
            const ends = [];
            if (folded.length !== text.length) {
                let source = 0;
                for (const char of text) {
                    const end = source + char.length;
                    for (let i = 0, count = char.toLowerCase().length; i < count; i++) {
                        starts.push(source);
                        ends.push(end);
                    }
                    source = end;
                }
            }

            while (offset !== -1 && ranges.length < limit) {
                const end = offset + needle.length;
                const range = document.createRange();
                range.setStart(node, starts[offset] ?? offset);
                range.setEnd(node, ends[end - 1] ?? end);
                if (range.getClientRects().length > 0) {
                    ranges.push(range);
                }
                offset = folded.indexOf(needle, end);
            }
        }

        function walk(node) {
            if (node.nodeType === Node.TEXT_NODE) {
                matchText(node);
                return;
            }
            if (node.nodeType === Node.ELEMENT_NODE) {
                if (excluded.has(node.localName)) return;
                const style = styleOf(node);
                if (style.display === 'none' || style.visibility === 'hidden' || style.visibility === 'collapse') return;
                const rect = node.getBoundingClientRect();
                if (rect.width === 0 && rect.height === 0 && style.display !== 'contents') return;
                if (node.shadowRoot) {
                    applyStyle(node.shadowRoot);
                    walk(node.shadowRoot);
                    return;
                }
                if (node.localName === 'slot') {
                    const assigned = node.assignedNodes();
                    if (assigned.length) {
                        for (const child of assigned) {
                            if (ranges.length === limit) break;
                            walk(child);
                        }
                        return;
                    }
                }
            }
            for (let child = node.firstChild; child && ranges.length < limit; child = child.nextSibling) {
                walk(child);
            }
        }

        applyStyle(document);
        if (document.body) walk(document.body);
        highlights?.set('imagine-find-all', new Highlight(...ranges));
    }

    return {
        find(query, forward) {
            if (!query) {
                this.clear();
                return;
            }
            if (query === lastQuery && ranges.length &&
                ranges.every(r => r.startContainer.isConnected && !r.collapsed)) {
                const len = ranges.length;
                idx = (idx + (forward ? 1 : -1) + len) % len;
            } else {
                clear();
                lastQuery = query;
                collect(query);
                idx = forward || !ranges.length ? 0 : ranges.length - 1;
            }

            const active = ranges[idx];
            if (active) {
                const parent = textParent(active.startContainer);
                if (highlights) {
                    const current = new Highlight(active);
                    current.priority = 1;
                    highlights.set('imagine-find-active', current);
                } else {
                    const root = active.startContainer.getRootNode();
                    const selection = root.getSelection?.() || window.getSelection();
                    // Une sélection dans une autre zone éditable peut lui donner le focus.
                    if (selection && (!parent?.isContentEditable || root.activeElement?.contains(parent))) {
                        fallbackSelection?.removeAllRanges();
                        selection.removeAllRanges();
                        selection.addRange(active);
                        fallbackSelection = selection;
                        fallbackRange = active;
                    }
                }
                parent?.scrollIntoView({ block: 'center', behavior: 'instant' });
            }
            report(active ? idx + 1 : 0, ranges.length);
        },
        clear() {
            clear();
        }
    };
})();
"#;

/// Construit la recherche ou passe à l'occurrence suivante/précédente.
pub fn build_find_script(query: &str, forward: bool) -> String {
    if query.is_empty() {
        return build_clear_find_script();
    }
    let query = serde_json::to_string(query).unwrap_or_else(|_| "\"\"".into());
    format!("{FIND_ENGINE}window.__imagineFind.find({query}, {forward});")
}

/// Efface les surlignages et publie le compteur remis à zéro.
pub fn build_clear_find_script() -> String {
    r#"(function() {
    window.__imagineFind?.clear();
    if (typeof CSS !== 'undefined' && CSS.highlights) {
        CSS.highlights.delete('imagine-find-all');
        CSS.highlights.delete('imagine-find-active');
    }
    window.__imagineFind = null;
    const selection = window.getSelection();
    if (selection?.rangeCount) selection.removeAllRanges();
    window.ipc?.postMessage(JSON.stringify({ type: 'find_results', current: 0, total: 0 }));
})();"#
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_script_handles_shadow_roots_highlights_and_ipc() {
        let script = build_find_script("YouTube", true);
        assert!(script.contains("window.__imagineFind ??="));
        assert!(script.contains("walk(node.shadowRoot)"));
        assert!(script.contains("node.assignedNodes()"));
        assert!(script.contains("CSS.highlights"));
        assert!(script.contains("::highlight(imagine-find-all)"));
        assert!(script.contains("::highlight(imagine-find-active)"));
        assert!(script.contains("const limit = 2000;"));
        assert!(script.contains("selection.addRange(active)"));
        assert!(script.contains("type: 'find_results'"));
        assert!(script.contains("scrollIntoView"));
        assert!(!script.contains(".focus("));
        assert!(script.ends_with(r#"window.__imagineFind.find("YouTube", true);"#));
    }

    #[test]
    fn find_script_escapes_javascript_arguments() {
        let script = build_find_script("a\"b\n\\'); alert(1);", false);
        assert!(script.ends_with(r#"window.__imagineFind.find("a\"b\n\\'); alert(1);", false);"#));
    }

    #[test]
    fn clear_script_does_not_install_engine() {
        let script = build_clear_find_script();
        assert!(script.contains("window.__imagineFind = null"));
        assert!(script.contains("CSS.highlights.delete('imagine-find-all')"));
        assert!(script.contains("CSS.highlights.delete('imagine-find-active')"));
        assert!(script.contains("selection.removeAllRanges()"));
        assert!(script.contains("type: 'find_results', current: 0, total: 0"));
        assert!(!script.contains("shadowRoot"));
        assert_eq!(build_find_script("", true), script);
    }
}
