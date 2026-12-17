//! Script d'extraction du pictogramme (favicon) du document principal HTTP(S).
//!
//! Injecté uniquement dans le cadre principal (`for_main_only = true`), indépendamment du
//! bloqueur de pubs. Détecte les `<link rel="icon">` (dont `shortcut icon`), choisit le
//! meilleur candidat pour un rendu 32×32, se replie sur `/favicon.ico`, dessine l'image dans
//! un `<canvas>` 32×32 si le moteur l'autorise (sans contournement CSP/CORS ni service tiers)
//! et envoie le RGBA8 droit encodé en Base64 (ou `null`) via le canal IPC natif.

const FAVICON_SCRIPT: &str = r#"(function(){
if (window.__imagineFavicon) return;
window.__imagineFavicon = 1;
if (window.top !== window) return;
if (!/^https?:$/.test(location.protocol)) return;

const SIZE = 32;
const RGBA_BYTES = SIZE * SIZE * 4;
const MAX_CANDIDATES = 4;
const MAX_SCAN_LINKS = 64;
const MAX_DATA_URI_LEN = 262144;
const MAX_NATURAL_DIM = 4096;
const LOAD_TIMEOUT_MS = 5000;
const DEBOUNCE_MS = 250;
const MIN_RETRY_INTERVAL_MS = 1500;
const MAX_FAILED_CACHE = 64;

let runId = 0;
let activeAbort = null;
let scheduleTimer = null;
let scheduledForce = false;
let lastCandidatesKey = '';
let lastSent;
let lastRunAt = 0;
let observedHead = null;
let observedRoot = null;
const failedUrls = new Set();

const send = (rgba) => {
    try {
        const body = JSON.stringify({ type: 'favicon', rgba });
        const native = window.webkit && window.webkit.messageHandlers && window.webkit.messageHandlers.imagineMain;
        if (native && typeof native.postMessage === 'function') native.postMessage(body);
        else if (window.ipc && typeof window.ipc.postMessage === 'function') window.ipc.postMessage(body);
    } catch (_) {}
};

const emit = (payload) => {
    if (payload === lastSent) return;
    lastSent = payload;
    send(payload);
};

const rememberFailed = (url) => {
    if (failedUrls.size >= MAX_FAILED_CACHE) {
        const oldest = failedUrls.values().next().value;
        if (oldest !== undefined) failedUrls.delete(oldest);
    }
    failedUrls.add(url);
};

const clearSchedule = () => {
    if (scheduleTimer !== null) {
        clearTimeout(scheduleTimer);
        scheduleTimer = null;
    }
    scheduledForce = false;
};

const abortActive = () => {
    if (activeAbort) {
        const fn = activeAbort;
        activeAbort = null;
        fn();
    }
};

const scoreCandidate = (relTokens, link, resolved, isDataImage) => {
    const typeAttr = (link.getAttribute('type') || '').trim().toLowerCase();
    const pathLower = isDataImage ? '' : resolved.pathname.toLowerCase();
    const isSvg = typeAttr === 'image/svg+xml' ||
        (isDataImage && /^data:image\/svg\+xml/i.test(resolved.href)) ||
        pathLower.endsWith('.svg');
    const isPngOrWebp = typeAttr === 'image/png' || typeAttr === 'image/webp' ||
        (isDataImage && /^data:image\/(png|webp)/i.test(resolved.href)) ||
        pathLower.endsWith('.png') || pathLower.endsWith('.webp');
    const isIco = typeAttr === 'image/x-icon' || typeAttr === 'image/vnd.microsoft.icon' ||
        (isDataImage && /^data:image\/(x-icon|vnd\.microsoft\.icon)/i.test(resolved.href)) ||
        pathLower.endsWith('.ico');

    const sizesRaw = (link.getAttribute('sizes') || '').trim().toLowerCase();
    let sizeScore = -1;
    if (sizesRaw) {
        for (const token of sizesRaw.split(/\s+/)) {
            if (token === 'any') {
                sizeScore = Math.max(sizeScore, 90);
                continue;
            }
            const m = /^(\d+)x(\d+)$/.exec(token);
            if (!m) continue;
            const w = parseInt(m[1], 10);
            const h = parseInt(m[2], 10);
            if (w <= 0 || h <= 0) continue;
            const dim = Math.min(w, h);
            let s;
            if (dim === 32) s = 100;
            else if (dim === 48 || dim === 64) s = 92;
            else if (dim > 32 && dim <= 128) s = 85;
            else if (dim > 128 && dim <= 256) s = 75;
            else if (dim >= 16 && dim < 32) s = 60;
            else if (dim > 256) s = 50;
            else s = 30;
            sizeScore = Math.max(sizeScore, s);
        }
    }
    if (sizeScore < 0) {
        sizeScore = isSvg ? 88 : isPngOrWebp ? 70 : isIco ? 55 : 65;
    }
    const formatBonus = isPngOrWebp ? 6 : isSvg ? 4 : isIco ? 0 : 2;
    const relBonus = relTokens.includes('alternate') ? 0 : relTokens.includes('shortcut') ? 1 : 2;
    return sizeScore + formatBonus + relBonus;
};

const collectCandidates = () => {
    if (!/^https?:$/.test(location.protocol)) return [];
    const byUrl = new Map();
    const links = document.querySelectorAll('link[rel*="icon" i][href]');
    const limit = Math.min(links.length, MAX_SCAN_LINKS);
    for (let idx = 0; idx < limit; idx++) {
        const link = links[idx];
        const relRaw = (link.getAttribute('rel') || '').trim().toLowerCase();
        if (!relRaw) continue;
        const relTokens = relRaw.split(/\s+/);
        if (!relTokens.includes('icon')) continue;
        const media = (link.getAttribute('media') || '').trim();
        if (media && media.toLowerCase() !== 'all' && typeof window.matchMedia === 'function') {
            try {
                if (!window.matchMedia(media).matches) continue;
            } catch (_) {}
        }
        const rawHref = (link.getAttribute('href') || '').trim();
        if (!rawHref) continue;
        let resolved;
        try {
            resolved = new URL(rawHref, document.baseURI || location.href);
        } catch (_) {
            continue;
        }
        const proto = resolved.protocol;
        let isDataImage = false;
        let isSameOrigin = false;
        if (proto === 'http:' || proto === 'https:') {
            isSameOrigin = resolved.origin === location.origin;
        } else if (proto === 'data:') {
            if (resolved.href.length > MAX_DATA_URI_LEN) continue;
            if (!/^data:image\/[a-z0-9.+-]+/i.test(resolved.href)) continue;
            isDataImage = true;
        } else {
            continue;
        }
        const score = scoreCandidate(relTokens, link, resolved, isDataImage);
        const url = resolved.href;
        const crossOrigin = !isSameOrigin && !isDataImage;
        const prev = byUrl.get(url);
        if (!prev || score > prev.score || (score === prev.score && idx > prev.idx)) {
            byUrl.set(url, { url, crossOrigin, score, idx });
        }
    }

    const ranked = Array.from(byUrl.values())
        .sort((a, b) => (b.score - a.score) || (b.idx - a.idx));
    let fallbackUrl = null;
    try {
        fallbackUrl = new URL('/favicon.ico', location.origin).href;
    } catch (_) {}

    const list = ranked.slice(0, MAX_CANDIDATES).map(({ url, crossOrigin }) => ({ url, crossOrigin }));
    if (fallbackUrl && !list.some((c) => c.url === fallbackUrl)) {
        if (list.length >= MAX_CANDIDATES) list.pop();
        list.push({ url: fallbackUrl, crossOrigin: false });
    }
    return list;
};

const rasterize = (img) => {
    try {
        const nw = img.naturalWidth || img.width || SIZE;
        const nh = img.naturalHeight || img.height || SIZE;
        if (nw <= 0 || nh <= 0 || nw > MAX_NATURAL_DIM || nh > MAX_NATURAL_DIM) return null;
        const canvas = document.createElement('canvas');
        canvas.width = SIZE;
        canvas.height = SIZE;
        const ctx = canvas.getContext('2d', { willReadFrequently: true });
        if (!ctx) return null;
        ctx.clearRect(0, 0, SIZE, SIZE);
        const scale = Math.min(SIZE / nw, SIZE / nh);
        const dw = Math.max(1, Math.round(nw * scale));
        const dh = Math.max(1, Math.round(nh * scale));
        const dx = Math.floor((SIZE - dw) / 2);
        const dy = Math.floor((SIZE - dh) / 2);
        ctx.drawImage(img, dx, dy, dw, dh);
        const data = ctx.getImageData(0, 0, SIZE, SIZE).data;
        if (!data || data.length !== RGBA_BYTES) return null;
        let visible = false;
        for (let i = 3; i < data.length; i += 4) {
            if (data[i] !== 0) {
                visible = true;
                break;
            }
        }
        if (!visible) return null;
        let bin = '';
        for (let i = 0; i < data.length; i += 256) {
            const slice = typeof data.subarray === 'function' ? data.subarray(i, i + 256) : data.slice(i, i + 256);
            bin += String.fromCharCode.apply(null, slice);
        }
        return btoa(bin);
    } catch (_) {
        return null;
    }
};

const tryCandidate = (candidates, index, myRun, myOrigin) => {
    if (myRun !== runId || location.origin !== myOrigin) return;
    while (index < candidates.length && failedUrls.has(candidates[index].url)) {
        index++;
    }
    if (index >= candidates.length) {
        emit(null);
        return;
    }
    const cand = candidates[index];
    const img = new Image();
    let settled = false;
    let timer = null;
    const cleanup = () => {
        if (timer !== null) {
            clearTimeout(timer);
            timer = null;
        }
        img.onload = null;
        img.onerror = null;
    };
    const abort = () => {
        settled = true;
        cleanup();
        try { img.src = ''; } catch (_) {}
    };
    activeAbort = abort;
    const fail = () => {
        if (settled) return;
        settled = true;
        cleanup();
        if (activeAbort === abort) activeAbort = null;
        rememberFailed(cand.url);
        if (myRun === runId && location.origin === myOrigin) {
            tryCandidate(candidates, index + 1, myRun, myOrigin);
        }
    };
    img.onload = () => {
        if (settled) return;
        settled = true;
        cleanup();
        if (activeAbort === abort) activeAbort = null;
        if (myRun !== runId || location.origin !== myOrigin) return;
        const b64 = rasterize(img);
        if (b64) {
            emit(b64);
        } else {
            rememberFailed(cand.url);
            tryCandidate(candidates, index + 1, myRun, myOrigin);
        }
    };
    img.onerror = fail;
    timer = setTimeout(fail, LOAD_TIMEOUT_MS);
    try {
        if (cand.crossOrigin) img.crossOrigin = 'anonymous';
        img.src = cand.url;
    } catch (_) {
        fail();
    }
};

const run = (force) => {
    clearSchedule();
    if (!/^https?:$/.test(location.protocol)) return;
    const candidates = collectCandidates();
    const key = location.origin + '\n' + candidates.map((c) => (c.crossOrigin ? '1:' : '0:') + c.url).join('\n');
    if (!force && key === lastCandidatesKey) return;
    lastCandidatesKey = key;
    lastRunAt = Date.now();
    abortActive();
    const myRun = ++runId;
    const myOrigin = location.origin;
    tryCandidate(candidates, 0, myRun, myOrigin);
};

const schedule = (force) => {
    if (force === true) scheduledForce = true;
    if (scheduleTimer !== null) return;
    const sinceLast = lastRunAt ? (Date.now() - lastRunAt) : MIN_RETRY_INTERVAL_MS;
    const cooldown = lastSent !== undefined ? Math.max(0, MIN_RETRY_INTERVAL_MS - sinceLast) : 0;
    const delay = Math.max(DEBOUNCE_MS, cooldown);
    scheduleTimer = setTimeout(() => {
        scheduleTimer = null;
        const f = scheduledForce;
        scheduledForce = false;
        run(f);
    }, delay);
};

const hasLinkNode = (nodes) => {
    if (!nodes) return false;
    for (let i = 0; i < nodes.length; i++) {
        const n = nodes[i];
        if (!n) continue;
        if (n.tagName === 'LINK') return true;
        if (typeof n.querySelector === 'function' && n.querySelector('link')) return true;
    }
    return false;
};

const headObserver = typeof MutationObserver === 'function' ? new MutationObserver((records) => {
    for (let i = 0; i < records.length; i++) {
        const r = records[i];
        if (r.type === 'attributes' && r.target && r.target.tagName === 'LINK') {
            schedule();
            return;
        }
        if (r.type === 'childList' && (hasLinkNode(r.addedNodes) || hasLinkNode(r.removedNodes))) {
            schedule();
            return;
        }
    }
}) : null;

const rootObserver = typeof MutationObserver === 'function' ? new MutationObserver((records) => {
    let changed = false;
    if (document.head !== observedHead) {
        attachObservers();
        changed = true;
    }
    if (!changed) {
        for (let i = 0; i < records.length; i++) {
            const r = records[i];
            if (r.type === 'childList' && (hasLinkNode(r.addedNodes) || hasLinkNode(r.removedNodes))) {
                changed = true;
                break;
            }
        }
    }
    if (changed) schedule();
}) : null;

const attachObservers = () => {
    if (rootObserver && document.documentElement && document.documentElement !== observedRoot) {
        rootObserver.disconnect();
        observedRoot = document.documentElement;
        rootObserver.observe(observedRoot, { childList: true });
    }
    if (headObserver && document.head && document.head !== observedHead) {
        headObserver.disconnect();
        observedHead = document.head;
        headObserver.observe(observedHead, {
            childList: true,
            subtree: true,
            attributes: true,
            attributeFilter: ['rel', 'href', 'sizes', 'type', 'media'],
        });
    }
};

attachObservers();
if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', () => {
        attachObservers();
        run(false);
    }, { once: true });
} else {
    run(false);
}

window.addEventListener('load', () => {
    attachObservers();
    schedule();
});
window.addEventListener('pagehide', () => {
    runId++;
    abortActive();
    clearSchedule();
});
window.addEventListener('pageshow', (e) => {
    if (e && e.persisted) {
        failedUrls.clear();
        lastCandidatesKey = '';
        lastSent = undefined;
        attachObservers();
        schedule();
    }
});
window.addEventListener('popstate', schedule);
window.addEventListener('hashchange', schedule);
if (window.navigation && typeof window.navigation.addEventListener === 'function' && 'oncurrententrychange' in window.navigation) {
    window.navigation.addEventListener('currententrychange', schedule);
} else if (window.history) {
    ['pushState', 'replaceState'].forEach((k) => {
        const orig = history[k];
        if (typeof orig === 'function') {
            history[k] = function() {
                const res = orig.apply(this, arguments);
                schedule();
                return res;
            };
        }
    });
}
if (typeof window.matchMedia === 'function') {
    try {
        const mq = window.matchMedia('(prefers-color-scheme: dark)');
        if (mq && typeof mq.addEventListener === 'function') {
            mq.addEventListener('change', () => schedule(true));
        }
    } catch (_) {}
}
})();"#;

/// Construit le script d'extraction de pictogramme pour le cadre principal HTTP(S).
pub fn build_favicon_script() -> String {
    let mut out = String::with_capacity(FAVICON_SCRIPT.len());
    for line in FAVICON_SCRIPT.lines() {
        out.push_str(line.trim_start());
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::{
        decode_favicon_rgba_base64, parse_ipc_message, IpcMessage, FAVICON_RGBA_BYTES,
    };

    #[test]
    fn favicon_script_is_scoped_bounded_and_safe() {
        let js = build_favicon_script();
        assert!(
            js.len() < 12 * 1024,
            "script favicon trop gros : {}",
            js.len()
        );
        assert!(js.contains("if (window.top !== window) return;"));
        assert!(js.contains("if (!/^https?:$/.test(location.protocol)) return;"));
        assert!(js.contains(&format!(
            "window.webkit.messageHandlers.{}",
            crate::NATIVE_IPC_HANDLER
        )));
        assert!(js.contains("window.ipc.postMessage"));
        assert!(js.contains("img.crossOrigin = 'anonymous'"));
        assert!(js.contains("new URL('/favicon.ico', location.origin)"));
        // Jamais de contournement réseau/CORS, ni de service tiers, ni de puits HTML.
        for forbidden in [
            "innerHTML",
            "insertAdjacentHTML",
            "fetch(",
            "XMLHttpRequest",
            "google.com/s2/favicons",
            "duckduckgo.com",
        ] {
            assert!(!js.contains(forbidden), "interdit : {forbidden}");
        }
    }

    #[test]
    fn favicon_script_runtime_behavior_without_browser() {
        use std::io::Write;
        use std::process::{Command, Stdio};

        let harness = r#"
const assert = require('node:assert/strict');
const vm = require('node:vm');

function makeRgba(r, g, b, a) {
    const buf = new Uint8ClampedArray(32 * 32 * 4);
    for (let i = 0; i < buf.length; i += 4) {
        buf[i] = r;
        buf[i + 1] = g;
        buf[i + 2] = b;
        buf[i + 3] = a;
    }
    return buf;
}

function createEnv(opts = {}) {
    let now = 10_000;
    let nextTimerId = 1;
    let isDark = !!opts.dark;
    const timers = new Map();
    const listeners = new Map();
    const docListeners = new Map();
    const darkMediaListeners = [];
    const observers = [];
    const requests = [];
    const postedNative = [];
    const postedWry = [];

    const setTimeoutFake = (fn, delay = 0) => {
        const id = nextTimerId++;
        timers.set(id, { id, fn, at: now + Math.max(0, delay) });
        return id;
    };
    const clearTimeoutFake = (id) => { timers.delete(id); };
    const advance = (ms) => {
        const target = now + ms;
        while (true) {
            let next = null;
            for (const t of timers.values()) {
                if (t.at <= target && (!next || t.at < next.at || (t.at === next.at && t.id < next.id))) {
                    next = t;
                }
            }
            if (!next) break;
            timers.delete(next.id);
            now = next.at;
            next.fn();
        }
        now = target;
    };

    const makeLink = (attrs) => {
        const map = new Map(Object.entries(attrs || {}));
        return {
            tagName: 'LINK',
            getAttribute: (k) => (map.has(k) ? map.get(k) : null),
            setAttribute: (k, v) => { map.set(k, String(v)); },
        };
    };

    const links = (opts.links || []).map(makeLink);
    const head = { tagName: 'HEAD' };
    const docEl = { tagName: 'HTML' };

    const location = new URL(opts.url || 'https://app.example/start');
    const history = {
        pushState(_s, _t, u) {
            const next = new URL(u, location.href);
            location.href = next.href;
        },
        replaceState(_s, _t, u) {
            const next = new URL(u, location.href);
            location.href = next.href;
        },
    };

    const imageBehaviors = opts.images || {};
    const pendingImages = [];

    class FakeImage {
        constructor() {
            this.onload = null;
            this.onerror = null;
            this.crossOrigin = '';
            this.naturalWidth = 32;
            this.naturalHeight = 32;
            this._src = '';
        }
        get src() { return this._src; }
        set src(val) {
            this._src = val;
            if (!val) return;
            const rec = { url: val, crossOrigin: this.crossOrigin, img: this };
            requests.push({ url: val, crossOrigin: this.crossOrigin });
            const behavior = imageBehaviors[val];
            if (behavior === 'manual') {
                pendingImages.push(rec);
                return;
            }
            setTimeoutFake(() => {
                if (this._src !== val) return;
                if (!behavior || behavior.error) {
                    if (this.onerror) this.onerror(new Error('load failed'));
                    return;
                }
                this.naturalWidth = behavior.width ?? 32;
                this.naturalHeight = behavior.height ?? 32;
                const px = typeof behavior.pixels === 'function' ? behavior.pixels(isDark) : behavior.pixels;
                this._pixels = px || makeRgba(10, 20, 30, 255);
                this._tainted = !!behavior.tainted;
                if (this.onload) this.onload();
            }, behavior?.delay ?? 5);
        }
    }

    class FakeMutationObserver {
        constructor(cb) {
            this.cb = cb;
            this.targets = [];
            observers.push(this);
        }
        observe(target, config) { this.targets.push({ target, config }); }
        disconnect() { this.targets = []; }
    }

    const document = {
        readyState: opts.readyState || 'complete',
        head,
        documentElement: docEl,
        get baseURI() { return location.href; },
        querySelectorAll: (sel) => {
            if (sel === 'link[rel*="icon" i][href]') {
                return links.filter((l) => {
                    const rel = l.getAttribute('rel');
                    const href = l.getAttribute('href');
                    return typeof rel === 'string' && rel.toLowerCase().includes('icon') &&
                        typeof href === 'string' && href.length > 0;
                });
            }
            if (sel === 'link[rel][href]') {
                return links.filter((l) => l.getAttribute('rel') !== null && l.getAttribute('href') !== null);
            }
            return [];
        },
        addEventListener: (name, fn) => {
            if (!docListeners.has(name)) docListeners.set(name, []);
            docListeners.get(name).push(fn);
        },
        createElement: (tag) => {
            assert.equal(tag, 'canvas');
            let lastImg = null;
            let lastDraw = null;
            return {
                width: 0,
                height: 0,
                getContext: (kind) => {
                    assert.equal(kind, '2d');
                    return {
                        clearRect() {},
                        drawImage(img, dx, dy, dw, dh) {
                            lastImg = img;
                            lastDraw = { dx, dy, dw, dh };
                        },
                        getImageData(x, y, w, h) {
                            assert.equal(x, 0);
                            assert.equal(y, 0);
                            assert.equal(w, 32);
                            assert.equal(h, 32);
                            if (lastImg && lastImg._tainted) {
                                throw new Error('SecurityError: tainted canvas');
                            }
                            return { data: lastImg ? lastImg._pixels : makeRgba(0, 0, 0, 0), _draw: lastDraw };
                        },
                    };
                },
            };
        },
    };

    const windowObj = {
        location,
        document,
        history,
        URL,
        Image: FakeImage,
        MutationObserver: FakeMutationObserver,
        Date: { now: () => now },
        setTimeout: setTimeoutFake,
        clearTimeout: clearTimeoutFake,
        btoa: (bin) => Buffer.from(bin, 'binary').toString('base64'),
        addEventListener: (name, fn) => {
            if (!listeners.has(name)) listeners.set(name, []);
            listeners.get(name).push(fn);
        },
        matchMedia: (q) => ({
            get matches() {
                return isDark ? q.includes('dark') : !q.includes('dark');
            },
            addEventListener(name, fn) {
                if (name === 'change' && q.includes('dark')) {
                    darkMediaListeners.push(fn);
                }
            },
        }),
    };
    windowObj.top = opts.subframe ? {} : windowObj;
    if (opts.macos !== false) {
        windowObj.webkit = {
            messageHandlers: {
                imagineMain: { postMessage: (s) => postedNative.push(s) },
            },
        };
    }
    windowObj.ipc = { postMessage: (s) => postedWry.push(s) };
    windowObj.window = windowObj;

    const ctx = vm.createContext(windowObj);
    vm.runInContext(faviconScript, ctx);

    return {
        window: windowObj,
        document,
        history,
        links,
        makeLink,
        observers,
        requests,
        postedNative,
        postedWry,
        pendingImages,
        advance,
        dispatchWindow(name, ev) {
            for (const fn of listeners.get(name) || []) fn(ev || {});
        },
        dispatchDoc(name, ev) {
            for (const fn of docListeners.get(name) || []) fn(ev || {});
        },
        triggerHeadMutation(record) {
            for (const obs of observers) {
                if (obs.targets.some((t) => t.target === head)) obs.cb([record]);
            }
        },
        setDark(dark) {
            isDark = !!dark;
            for (const fn of darkMediaListeners) fn({ matches: isDark });
        },
    };
}

// 1) Sélection pertinente : 32x32 PNG choisi avant 16x16 et .ico, envoi sur imagineMain (macOS).
{
    const red = makeRgba(220, 40, 50, 255);
    const env = createEnv({
        links: [
            { rel: 'shortcut icon', href: '/old.ico' },
            { rel: 'icon', sizes: '16x16', type: 'image/png', href: '/16.png' },
            { rel: 'icon', sizes: '32x32', type: 'image/png', href: '/32.png' },
            { rel: 'apple-touch-icon', sizes: '180x180', href: '/apple.png' },
            { rel: 'icon', href: 'javascript:alert(1)' },
            { rel: 'icon', href: 'data:text/html,<svg/>' },
        ],
        images: {
            'https://app.example/32.png': { width: 32, height: 32, pixels: red },
        },
    });
    env.advance(50);
    assert.equal(env.requests.length, 1);
    assert.equal(env.requests[0].url, 'https://app.example/32.png');
    assert.equal(env.requests[0].crossOrigin, '');
    assert.equal(env.postedNative.length, 1);
    assert.equal(env.postedWry.length, 0);
    // Vérification finale côté Rust via stdout sur le premier message valide.
    process.stdout.write(env.postedNative[0] + '\n');
}

// 2) Cross-origin sans CORS -> repli sur /favicon.ico same-origin ; Windows utilise window.ipc.
{
    const blue = makeRgba(20, 80, 240, 255);
    const env = createEnv({
        macos: false,
        links: [
            { rel: 'icon', sizes: '32x32', href: 'https://cdn.other.example/icon.png' },
        ],
        images: {
            'https://cdn.other.example/icon.png': { error: true },
            'https://app.example/favicon.ico': { width: 16, height: 16, pixels: blue },
        },
    });
    env.advance(50);
    assert.deepEqual(env.requests, [
        { url: 'https://cdn.other.example/icon.png', crossOrigin: 'anonymous' },
        { url: 'https://app.example/favicon.ico', crossOrigin: '' },
    ]);
    assert.equal(env.postedWry.length, 1);
    const msg = JSON.parse(env.postedWry[0]);
    assert.equal(msg.type, 'favicon');
    assert.equal(typeof msg.rgba, 'string');
    assert.equal(msg.rgba.length, 5464);
}

// 3) data:image acceptable, canvas souillé ou image transparente ignorés -> repli sur le suivant.
{
    const green = makeRgba(0, 200, 100, 255);
    const dataSvg = 'data:image/svg+xml;base64,PHN2Zy8+';
    const env = createEnv({
        links: [
            { rel: 'icon', sizes: '32x32', href: '/tainted.png' },
            { rel: 'icon', sizes: '64x64', href: '/blank.png' },
            { rel: 'icon', href: dataSvg },
        ],
        images: {
            'https://app.example/tainted.png': { tainted: true, pixels: green },
            'https://app.example/blank.png': { pixels: makeRgba(0, 0, 0, 0) },
            [dataSvg]: { width: 0, height: 0, pixels: green },
        },
    });
    env.advance(50);
    assert.deepEqual(env.requests.map((r) => r.url), [
        'https://app.example/tainted.png',
        'https://app.example/blank.png',
        dataSvg,
    ]);
    assert.equal(env.postedNative.length, 1);
}

// 4) Mutation tardive + SPA pushState : aucune requête inutile si <link> inchangé, mise à jour si modifié.
{
    const c1 = makeRgba(1, 2, 3, 255);
    const c2 = makeRgba(9, 8, 7, 255);
    const env = createEnv({
        links: [{ rel: 'icon', href: '/v1.png' }],
        images: {
            'https://app.example/v1.png': { pixels: c1 },
            'https://app.example/v2.png': { pixels: c2 },
        },
    });
    env.advance(50);
    assert.equal(env.requests.length, 1);
    assert.equal(env.postedNative.length, 1);

    // SPA pushState sans changement d'icône : zéro requête et zéro IPC.
    env.history.pushState({}, '', '/route-2');
    env.advance(2000);
    assert.equal(env.requests.length, 1);
    assert.equal(env.postedNative.length, 1);

    // Mutation de <link href> -> rafraîchissement et nouvel IPC.
    env.links[0].setAttribute('href', '/v2.png');
    env.triggerHeadMutation({ type: 'attributes', target: env.links[0] });
    env.advance(300);
    assert.equal(env.requests.length, 2);
    assert.equal(env.requests[1].url, 'https://app.example/v2.png');
    assert.equal(env.postedNative.length, 2);
}

// 5) Résultat périmé ignoré (A lent remplacé par B rapide) + pagehide annule l'en-cours.
{
    const slowPixels = makeRgba(100, 0, 0, 255);
    const fastPixels = makeRgba(0, 100, 0, 255);
    const env = createEnv({
        links: [{ rel: 'icon', href: '/slow.png' }],
        images: {
            'https://app.example/slow.png': 'manual',
            'https://app.example/fast.png': { delay: 5, pixels: fastPixels },
        },
    });
    assert.equal(env.pendingImages.length, 1);
    const slowReq = env.pendingImages[0];

    // Avant la fin de slow.png, le <link> change vers fast.png.
    env.links[0].setAttribute('href', '/fast.png');
    env.triggerHeadMutation({ type: 'attributes', target: env.links[0] });
    env.advance(300);
    assert.equal(env.postedNative.length, 1);

    // slow.png termine tardivement : doit être totalement ignoré.
    slowReq.img._pixels = slowPixels;
    if (slowReq.img.onload) slowReq.img.onload();
    env.advance(50);
    assert.equal(env.postedNative.length, 1);
    const decoded = Buffer.from(JSON.parse(env.postedNative[0]).rgba, 'base64');
    assert.equal(decoded[0], 0);
    assert.equal(decoded[1], 100);
}

// 6) Aucun pictogramme valide -> envoi unique de rgba: null, pas de boucle sur échecs répétés.
{
    const env = createEnv({
        links: [],
        images: { 'https://app.example/favicon.ico': { error: true } },
    });
    env.advance(50);
    assert.equal(env.requests.length, 1);
    assert.deepEqual(JSON.parse(env.postedNative[0]), { type: 'favicon', rgba: null });
    env.history.pushState({}, '', '/other');
    env.advance(2000);
    assert.equal(env.requests.length, 1);
    assert.equal(env.postedNative.length, 1);
}

// 7) Sous-trames et documents non HTTP(S) : aucune exécution ni IPC.
{
    for (const opts of [
        { subframe: true, url: 'https://app.example/frame' },
        { url: 'file:///tmp/index.html' },
        { url: 'about:blank' },
    ]) {
        const env = createEnv(opts);
        env.advance(1000);
        assert.equal(env.requests.length, 0);
        assert.equal(env.postedNative.length, 0);
        assert.equal(env.postedWry.length, 0);
    }
}

// 8) Document en cours de chargement (`loading` -> DOMContentLoaded), media dark, pagehide/pageshow,
//    borne MAX_CANDIDATES (4), rejet data:image surdimensionné et anti-rafale (cooldown 1500ms).
{
    const darkPx = makeRgba(12, 34, 56, 255);
    const v3Px = makeRgba(77, 88, 99, 255);
    const hugeData = 'data:image/png;base64,' + 'A'.repeat(270000);
    const env = createEnv({
        readyState: 'loading',
        dark: true,
        links: [
            { rel: 'icon', media: '(prefers-color-scheme: light)', href: '/light.png' },
            { rel: 'icon', media: '(prefers-color-scheme: dark)', href: '/dark.png' },
            { rel: 'icon', href: hugeData },
        ],
        images: {
            'https://app.example/dark.png': { pixels: darkPx },
            'https://app.example/storm-1.png': { pixels: v3Px },
            'https://app.example/storm-2.png': { pixels: v3Px },
            'https://app.example/storm-3.png': { pixels: v3Px },
        },
    });
    // Avant DOMContentLoaded : aucune requête.
    env.advance(50);
    assert.equal(env.requests.length, 0);

    env.document.readyState = 'interactive';
    env.dispatchDoc('DOMContentLoaded');
    env.advance(50);
    assert.deepEqual(env.requests.map((r) => r.url), ['https://app.example/dark.png']);
    assert.equal(env.postedNative.length, 1);

    // Rafale de mutations rapides : regroupées et bornées par le cooldown (1 seule requête au bout de 1500ms).
    for (let i = 1; i <= 3; i++) {
        env.links[1].setAttribute('href', `/storm-${i}.png`);
        env.triggerHeadMutation({ type: 'attributes', target: env.links[1] });
        env.advance(100);
    }
    assert.equal(env.requests.length, 1);
    env.advance(1500);
    assert.equal(env.requests.length, 2);
    assert.equal(env.requests[1].url, 'https://app.example/storm-3.png');
    assert.equal(env.postedNative.length, 2);

    // pagehide annule un chargement en cours ; pageshow persisted relance proprement.
    env.links[1].setAttribute('href', '/slow-bfcache.png');
    env.triggerHeadMutation({ type: 'attributes', target: env.links[1] });
    env.advance(100);
    env.dispatchWindow('pagehide');
    env.advance(2000);
    assert.equal(env.requests.length, 2);

    env.links[1].setAttribute('href', '/dark.png');
    env.dispatchWindow('pageshow', { persisted: true });
    env.advance(2000);
    assert.equal(env.requests.length, 3);
    assert.equal(env.postedNative.length, 3);
}

// 9) Page avec 20 <link rel="icon"> cassés : borné à MAX_CANDIDATES (4 dont /favicon.ico).
{
    const manyLinks = Array.from({ length: 20 }, (_, i) => ({
        rel: 'icon',
        href: `/broken-${i}.png`,
    }));
    const env = createEnv({ links: manyLinks, images: {} });
    env.advance(200);
    assert.equal(env.requests.length, 4);
    assert.equal(env.requests[3].url, 'https://app.example/favicon.ico');
    assert.deepEqual(JSON.parse(env.postedNative[0]), { type: 'favicon', rgba: null });
}

// 10) Page avec >64 <link rel="alternate" hreflang="..."> avant <link rel="icon"> :
//     le sélecteur link[rel*="icon" i][href] ignore les liens non-icon avant MAX_SCAN_LINKS (64)
//     tout en conservant le filtrage exact relTokens.includes('icon').
{
    const ghPx = makeRgba(36, 41, 47, 255);
    const alternates = Array.from({ length: 80 }, (_, i) => ({
        rel: 'alternate',
        hreflang: `lang-${i}`,
        href: `https://app.example/lang-${i}`,
    }));
    const env = createEnv({
        links: [
            ...alternates,
            { rel: 'APPLE-TOUCH-ICON', href: '/apple-touch.png' },
            { rel: 'icon', type: 'image/png', href: '/real-icon.png' },
        ],
        images: {
            'https://app.example/real-icon.png': { width: 32, height: 32, pixels: ghPx },
        },
    });
    env.advance(50);
    assert.equal(env.requests.length, 1);
    assert.equal(env.requests[0].url, 'https://app.example/real-icon.png');
    assert.equal(env.postedNative.length, 1);
    const decoded = Buffer.from(JSON.parse(env.postedNative[0]).rgba, 'base64');
    assert.equal(decoded[0], 36);
    assert.equal(decoded[1], 41);
    assert.equal(decoded[2], 47);
}

// 11) SVG adaptatif @media (prefers-color-scheme: dark) de même URL + pageshow (bfcache) vidant failedUrls.
{
    const lightSvgPx = makeRgba(20, 25, 30, 255);
    const darkSvgPx = makeRgba(240, 245, 250, 255);
    const images = {
        'https://app.example/adaptive.svg': {
            width: 32,
            height: 32,
            pixels: (dark) => (dark ? darkSvgPx : lightSvgPx),
        },
    };
    const env = createEnv({
        dark: false,
        links: [{ rel: 'icon', type: 'image/svg+xml', href: '/adaptive.svg' }],
        images,
    });
    env.advance(50);
    assert.equal(env.requests.length, 1);
    assert.equal(env.postedNative.length, 1);
    const firstRgba = Buffer.from(JSON.parse(env.postedNative[0]).rgba, 'base64');
    assert.equal(firstRgba[0], 20);

    // Changement de thème sans changement d'URL : schedule(true) force la re-rastérisation et ré-émet.
    env.setDark(true);
    env.advance(2000);
    assert.equal(env.requests.length, 2);
    assert.equal(env.requests[1].url, 'https://app.example/adaptive.svg');
    assert.equal(env.postedNative.length, 2);
    const secondRgba = Buffer.from(JSON.parse(env.postedNative[1]).rgba, 'base64');
    assert.equal(secondRgba[0], 240);

    // Échec mis en cache dans failedUrls puis retour bfcache (pageshow persisted) : failedUrls est vidé.
    images['https://app.example/transient.png'] = { error: true };
    images['https://app.example/favicon.ico'] = { error: true };
    env.links[0].setAttribute('href', '/transient.png');
    env.links[0].setAttribute('type', 'image/png');
    env.triggerHeadMutation({ type: 'attributes', target: env.links[0] });
    env.advance(2000);
    assert.deepEqual(JSON.parse(env.postedNative[2]), { type: 'favicon', rgba: null });

    images['https://app.example/transient.png'] = { width: 32, height: 32, pixels: lightSvgPx };
    env.dispatchWindow('pageshow', { persisted: true });
    env.advance(2000);
    assert.equal(env.postedNative.length, 4);
    const recoveredRgba = Buffer.from(JSON.parse(env.postedNative[3]).rgba, 'base64');
    assert.equal(recoveredRgba[0], 20);
}
"#;

        let mut child = match Command::new("node")
            .arg("-")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(child) => child,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                eprintln!("Node.js introuvable, test runtime JS ignoré");
                return;
            }
            Err(err) => panic!("impossible de lancer node : {err}"),
        };
        let script = serde_json::to_string(&build_favicon_script()).unwrap();
        writeln!(
            child.stdin.take().unwrap(),
            "const faviconScript = {script};\n{harness}"
        )
        .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "échec du test JS favicon:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        // Vérification bout-en-bout : le JSON émis par le script JS est accepté par le parseur Rust
        // et décode exactement les 4096 octets RGBA8 attendus.
        let emitted = String::from_utf8(output.stdout).unwrap();
        let line = emitted.lines().next().expect("payload JSON attendu");
        let parsed = parse_ipc_message(line).expect("payload JS rejeté par parse_ipc_message");
        match parsed {
            IpcMessage::Favicon {
                rgba: Some(bytes), ..
            } => {
                assert_eq!(bytes.len(), FAVICON_RGBA_BYTES);
                assert_eq!(&bytes[..4], &[220, 40, 50, 255]);
                assert_eq!(&bytes[FAVICON_RGBA_BYTES - 4..], &[220, 40, 50, 255]);
            }
            other => panic!("message inattendu : {other:?}"),
        }
        // Contrôle supplémentaire direct du décodeur sur le champ rgba.
        let v: serde_json::Value = serde_json::from_str(line).unwrap();
        let decoded = decode_favicon_rgba_base64(v["rgba"].as_str().unwrap()).unwrap();
        assert_eq!(decoded.len(), FAVICON_RGBA_BYTES);
    }
}
