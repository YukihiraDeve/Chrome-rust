//! Bloqueur léger de trackers/pubs et script d'initialisation injecté dans chaque page.

/// Domaines bloqués (correspondance exacte ou sous-domaine).
pub const BLOCKED_DOMAINS: &[&str] = &[
    "doubleclick.net",
    "googlesyndication.com",
    "googleadservices.com",
    "google-analytics.com",
    "googletagmanager.com",
    "adservice.google.com",
    "ads.twitter.com",
    "taboola.com",
    "outbrain.com",
    "criteo.com",
    "amazon-adsystem.com",
    "scorecardresearch.com",
    "quantserve.com",
];

fn host_is_blocked(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    BLOCKED_DOMAINS
        .iter()
        .any(|d| host == *d || host.strip_suffix(d).is_some_and(|p| p.ends_with('.')))
}

/// `true` si l'URL pointe vers un domaine pub/tracker bloqué.
pub fn is_blocked_tracker_url(url: &str) -> bool {
    url::Url::parse(url.trim())
        .ok()
        .and_then(|u| u.host_str().map(host_is_blocked))
        .unwrap_or(false)
}

/// `true` pour les URLs de sous-frames ou de bruit technique (jamais affichées ni mémorisées).
pub fn is_subframe_or_noise_url(url: &str) -> bool {
    let url = url.trim();
    let lower = url.to_ascii_lowercase();
    if ["about:", "data:", "blob:", "javascript:"]
        .iter()
        .any(|p| lower.starts_with(p))
    {
        return true;
    }
    if is_blocked_tracker_url(url) {
        return true;
    }
    if let Some(host) = url::Url::parse(url).ok().and_then(|u| {
        u.host_str()
            .map(|h| h.trim_end_matches('.').to_ascii_lowercase())
    }) {
        let under = |d: &str| host == d || host.strip_suffix(d).is_some_and(|p| p.ends_with('.'));
        if [
            "adtrafficquality.google",
            "ogs.google.com",
            "gstatic.com",
            "recaptcha.net",
            "accounts.youtube.com",
        ]
        .iter()
        .any(|d| under(d))
        {
            return true;
        }
    }
    [
        "/sodar/",
        "/embed/",
        "/goto?",
        "RotateCookies",
        "CheckConnection",
        "recaptcha/api2/",
    ]
    .iter()
    .any(|p| lower.contains(&p.to_ascii_lowercase()))
}

const BASE_SCRIPT: &str = r#"(function(){
if(window.__imagine)return;window.__imagine=1;
const origOpen = window.open;
if (typeof origOpen === 'function') {
    window.open = function(url, target, features) {
        const safeUrl = (url === undefined || url === null || String(url).trim() === '') ? 'about:blank' : url;
        return origOpen.call(this, safeUrl, target, features);
    };
}
if (window.top !== window) return;
// Le script ne choisit que le canal ; l'URL et le cadre émetteur sont établis par le moteur.
// wry perd les documents file: ; sur macOS, le canal natif imagineMain prouve le cadre principal ;
// sous WebView2, le même postMessage est reçu par l'écoute native du document principal.
const H = /^https?:$/.test(location.protocol);
const B = location.protocol === 'about:' && location.pathname === 'blank';
const F = location.protocol === 'file:';
const N = F || B ? window.webkit?.messageHandlers?.imagineMain : null;
// Commandes d'interface acheminables : http(s), canal natif WKWebView, ou about:blank et file:
// sous WebView2. Ailleurs (data:, blob:…) rien n'est autorisé : on n'avale pas l'événement.
const R = H || !!N || ((B || F) && !!window.chrome?.webview);
const P = o => { try { const s = JSON.stringify(o); if (N) N.postMessage(s); else window.ipc.postMessage(s); } catch (e) {} };
window.addEventListener('pointerdown', () => P({type:'pane_focus'}), {capture:true, passive:true});
var lfs=null,fs=function(v){var a=typeof v==='boolean'?v:!!(document.fullscreenElement||document.webkitFullscreenElement);if(a!==lfs){lfs=a;P({type:'fullscreen',active:a})}};
['fullscreenchange','webkitfullscreenchange'].forEach(n=>document.addEventListener(n,()=>fs(),true));
document.addEventListener('webkitbeginfullscreen',()=>fs(true),true);
document.addEventListener('webkitendfullscreen',()=>fs(false),true);
window.addEventListener('pagehide',()=>fs(false));
const pl = () => Array.from(document.querySelectorAll('video,audio')).some(m => !m.paused && !m.ended && !m.muted && m.volume > 0);
var la=null,au=function(){var p=pl();if(p!==la){la=p;P({type:'audio',playing:p})}};
['play','playing','pause','ended','volumechange','emptied'].forEach(function(n){document.addEventListener(n,function(e){var t=e.target;if(t&&(t.tagName==='VIDEO'||t.tagName==='AUDIO'))setTimeout(au,0)},true)});
window.addEventListener('pageshow', au);
if (window === window.top) {
    let pipVideo = null;
    let aspectHandlers = null;
    let lastAspect = null;
    let removeOverlay = null;
    let detached = false;
    let refreshDetach = null;
    let videoPresent = null;
    let presenceTimer = null;
    const pipAction = (action, fields) => P({type: 'pip', action, ...fields});
    const hasVideo = video => video.readyState >= 1 || !!video.currentSrc ||
        !!video.src || video.videoWidth > 0 || !video.paused;
    const pipWindow = {width: 384, height: 216, addEventListener() {}, removeEventListener() {}};

    function reportAspect(video) {
        if (!aspectHandlers || pipVideo !== video) return;
        const {videoWidth: width, videoHeight: height} = video;
        if (!Number.isInteger(width) || !Number.isInteger(height) || width <= 0 || height <= 0) return;
        const aspect = width / height;
        if (lastAspect !== null && Math.abs(aspect - lastAspect) <= 0.01) return;
        lastAspect = aspect;
        pipAction('aspect', {width, height});
    }

    function setFloating(on) {
        if (!on) {
            removeOverlay?.();
            removeOverlay = null;
            return;
        }
        const video = pipVideo;
        const body = document.body;
        if (!video || !video.isConnected || !body) {
            if (pipVideo) exit();
            else pipAction('exit');
            return;
        }
        if (rejectShadowVideo(video)) return;
        reportAspect(video);
        if (removeOverlay) return;

        const root = document.documentElement;
        const style = document.createElement('style');
        style.id = '__imagine-pip-style';
        style.textContent = `
            html.__imagine-pip-active, html.__imagine-pip-active body {
                border-radius: 12px !important;
                overflow: hidden !important;
                background: #000 !important;
            }
            html.__imagine-pip-active body * { visibility: hidden !important; }
            html.__imagine-pip-active[data-imagine-pip-ancestor="1"],
            html.__imagine-pip-active [data-imagine-pip-ancestor="1"] {
                visibility: visible !important;
                position: static !important;
                transform: none !important;
                translate: none !important;
                rotate: none !important;
                scale: none !important;
                filter: none !important;
                backdrop-filter: none !important;
                perspective: none !important;
                clip-path: none !important;
                mask: none !important;
                contain: none !important;
                container-type: normal !important;
                content-visibility: visible !important;
                will-change: auto !important;
                z-index: auto !important;
                isolation: auto !important;
                opacity: 1 !important;
                mix-blend-mode: normal !important;
                pointer-events: none !important;
            }
            html.__imagine-pip-active [data-imagine-pip-ancestor="1"]:not(body) {
                overflow: visible !important;
            }
            html.__imagine-pip-active video[data-imagine-pip-video="1"] {
                position: fixed !important;
                inset: 0 !important;
                top: 0 !important;
                left: 0 !important;
                right: 0 !important;
                bottom: 0 !important;
                width: 100vw !important;
                height: 100vh !important;
                max-width: 100vw !important;
                max-height: 100vh !important;
                min-width: 0 !important;
                min-height: 0 !important;
                margin: 0 !important;
                padding: 0 !important;
                border: 0 !important;
                border-radius: 12px !important;
                transform: none !important;
                object-fit: contain !important;
                object-position: center !important;
                background: #000 !important;
                z-index: 2147483646 !important;
                visibility: visible !important;
                opacity: 1 !important;
                pointer-events: auto !important;
            }
            html.__imagine-pip-active div[data-imagine-pip-host="1"] {
                position: fixed;
                inset: 0;
                z-index: 2147483647;
                visibility: visible !important;
                pointer-events: none;
                overflow: hidden;
                border-radius: 12px;
                box-shadow: inset 0 0 0 1px rgba(255, 255, 255, 0.22);
            }
        `;
        const host = document.createElement('div');
        host.setAttribute('data-imagine-pip-host', '1');
        const shadow = host.attachShadow({mode: 'closed'});
        const controlsStyle = document.createElement('style');
        controlsStyle.textContent = `
            .drag-surface {
                position: fixed;
                inset: 0;
                z-index: 1;
                border-radius: 12px;
                pointer-events: auto;
                touch-action: none;
                cursor: grab;
            }
            .drag-surface[data-dragging] { cursor: grabbing; }
            .resize-handle {
                position: absolute;
                z-index: 2;
                pointer-events: auto;
                touch-action: none;
            }
            [data-resize="n"], [data-resize="s"] {
                left: 18px; right: 18px; height: 8px; cursor: ns-resize;
            }
            [data-resize="e"], [data-resize="w"] {
                top: 18px; bottom: 18px; width: 8px; cursor: ew-resize;
            }
            .resize-corner { width: 18px; height: 18px; }
            [data-resize="nw"], [data-resize="se"] { cursor: nwse-resize; }
            [data-resize="ne"], [data-resize="sw"] { cursor: nesw-resize; }
            [data-resize^="n"] { top: 0; }
            [data-resize^="s"] { bottom: 0; }
            [data-resize$="e"] { right: 0; }
            [data-resize$="w"] { left: 0; }
            [data-resize="nw"]::after, [data-resize="se"]::after {
                content: '';
                position: absolute;
                width: 10px;
                height: 10px;
                border: 0 solid rgba(255, 255, 255, .6);
                filter: drop-shadow(0 1px 2px #000);
                opacity: 0;
                transition: opacity .15s;
            }
            [data-resize="nw"]::after {
                top: 4px; left: 4px;
                border-width: 1px 0 0 1px;
                border-top-left-radius: 8px;
            }
            [data-resize="se"]::after {
                bottom: 4px; right: 4px;
                border-width: 0 1px 1px 0;
                border-bottom-right-radius: 8px;
            }
            [data-resize]:hover::after { opacity: 1; }
            .controls {
                position: absolute;
                z-index: 3;
                right: clamp(8px, calc(100% - 152px), 18px);
                bottom: 8px;
                display: flex;
                align-items: center;
                gap: 2px;
                padding: 3px;
                box-sizing: border-box;
                max-width: calc(100% - 16px);
                border-radius: 8px;
                background: rgba(0, 0, 0, .75);
                opacity: 0;
                pointer-events: none;
                transition: opacity .15s;
            }
            .controls[data-visible], .controls:focus-within { opacity: 1; }
            .controls[data-visible] button, .controls:focus-within button { pointer-events: auto; }
            button {
                appearance: none;
                box-sizing: border-box;
                display: inline-flex;
                align-items: center;
                justify-content: center;
                min-width: 0;
                width: 26px;
                min-height: 26px;
                padding: 2px;
                border: 0;
                border-radius: 4px;
                background: transparent;
                color: white;
                font: 15px/1 system-ui, sans-serif;
                overflow: hidden;
                cursor: pointer;
            }
            button svg {
                display: block;
                flex-shrink: 0;
            }
            button:hover, button:focus-visible { background: #ffffff33; }
        `;
        const dragSurface = document.createElement('div');
        dragSurface.className = 'drag-surface';
        const bar = document.createElement('div');
        bar.className = 'controls';
        bar.addEventListener('pointerdown', event => event.stopPropagation());
        const togglePlayback = () => {
            if (video.paused) video.play().catch(() => {});
            else video.pause();
        };
        const labelButton = (button, icon, label) => {
            button.textContent = icon;
            button.title = label;
            button.setAttribute('aria-label', label);
        };
        const addButton = (icon, label, action) => {
            const button = document.createElement('button');
            button.type = 'button';
            labelButton(button, icon, label);
            button.addEventListener('click', event => {
                event.stopPropagation();
                action();
            });
            bar.appendChild(button);
            return button;
        };
        const svgNs = 'http://www.w3.org/2000/svg';
        const makeDetachIcon = isDetached => {
            const svg = document.createElementNS(svgNs, 'svg');
            for (const [k, v] of [
                ['viewBox', '0 0 16 16'],
                ['width', '15'],
                ['height', '15'],
                ['fill', 'none'],
                ['stroke', 'currentColor'],
                ['stroke-width', '1.6'],
                ['stroke-linecap', 'round'],
                ['stroke-linejoin', 'round'],
                ['aria-hidden', 'true'],
            ]) svg.setAttribute(k, v);
            for (const d of [
                'M8.5 3H3.5A1.5 1.5 0 0 0 2 4.5v8A1.5 1.5 0 0 0 3.5 14h8a1.5 1.5 0 0 0 1.5-1.5v-5',
                isDetached ? 'M11.5 8.5h-4v-4M14 2L7.5 8.5' : 'M10 2h4v4M14 2L7.5 8.5',
            ]) {
                const path = document.createElementNS(svgNs, 'path');
                path.setAttribute('d', d);
                svg.appendChild(path);
            }
            return svg;
        };
        const playback = addButton('▶', 'Lecture', togglePlayback);
        const volume = addButton('🔊', 'Couper le son', () => { video.muted = !video.muted; });
        const detachButton = addButton('', 'Détacher dans une fenêtre', () => pipAction('toggle-detach'));
        addButton('↗', 'Retour à l’onglet', () => pipAction('focus-tab'));
        addButton('×', 'Fermer PiP', () => pipAction('close'));
        shadow.appendChild(controlsStyle);
        shadow.appendChild(dragSurface);

        const handlers = new AbortController();
        const options = {signal: handlers.signal};
        const refreshPlayback = () => video.paused ? labelButton(playback, '▶', 'Lecture') :
            labelButton(playback, '⏸', 'Pause');
        const refreshVolume = () => video.muted ? labelButton(volume, '🔇', 'Rétablir le son') :
            labelButton(volume, '🔊', 'Couper le son');
        refreshDetach = () => {
            const label = detached ? 'Rattacher au navigateur' : 'Détacher dans une fenêtre';
            detachButton.textContent = '';
            detachButton.appendChild(makeDetachIcon(detached));
            detachButton.title = label;
            detachButton.setAttribute('aria-label', label);
            host.toggleAttribute('data-detached', detached);
            bar.toggleAttribute('data-detached', detached);
        };
        for (const event of ['play', 'pause', 'ended', 'emptied']) {
            video.addEventListener(event, refreshPlayback, options);
        }
        video.addEventListener('volumechange', refreshVolume, options);
        refreshPlayback();
        refreshVolume();
        refreshDetach();

        const showControls = () => bar.setAttribute('data-visible', '');
        root.addEventListener('pointerenter', showControls, options);
        root.addEventListener('pointerleave', () => bar.removeAttribute('data-visible'), options);
        if (root.matches(':hover')) showControls();

        // Arbitre les clics à la fin du geste, même si la WebView a bougé sous le curseur.
        let clickTimer;
        let lastClick;
        const cancelClick = () => {
            clearTimeout(clickTimer);
            lastClick = null;
        };
        const clickVideo = event => {
            const {screenX, screenY} = event;
            if (lastClick) {
                const doubleClick = Math.hypot(screenX - lastClick.x, screenY - lastClick.y) < 5;
                cancelClick();
                if (doubleClick) {
                    pipAction('focus-tab');
                    return;
                }
                togglePlayback();
            }
            lastClick = {x: screenX, y: screenY};
            clickTimer = setTimeout(() => {
                lastClick = null;
                togglePlayback();
            }, 260);
        };

        let gesture = null;
        let frame = null;
        const sendMove = () => {
            frame = null;
            pipAction('drag-move', {dx: gesture.dx, dy: gesture.dy});
        };
        const startDrag = () => {
            gesture.dragging = true;
            cancelClick();
            if (gesture.mode === 'move') dragSurface.setAttribute('data-dragging', '');
            pipAction('drag-start', {mode: gesture.mode});
        };
        const updateDrag = event => {
            const dx = event.screenX - gesture.x;
            const dy = event.screenY - gesture.y;
            if (!gesture.dragging) {
                if (Math.hypot(dx, dy) < 5) return;
                startDrag();
            }
            if (dx === gesture.dx && dy === gesture.dy) return;
            gesture.dx = dx;
            gesture.dy = dy;
            if (frame === null) frame = requestAnimationFrame(sendMove);
        };
        const finishDrag = event => {
            if (!gesture || (event && gesture.id !== event.pointerId)) return;
            const released = event?.type === 'pointerup';
            if (released) updateDrag(event);
            if (frame !== null) {
                cancelAnimationFrame(frame);
                if (released) sendMove();
                frame = null;
            }
            const {target, id, dragging} = gesture;
            gesture = null;
            dragSurface.removeAttribute('data-dragging');
            if (target.hasPointerCapture(id)) target.releasePointerCapture(id);
            if (dragging) pipAction('drag-end');
            else if (released) clickVideo(event);
        };
        const bindGesture = (target, mode) => {
            target.addEventListener('pointerdown', event => {
                if (event.button !== 0 || gesture) return;
                event.stopPropagation();
                event.preventDefault();
                target.setPointerCapture(event.pointerId);
                gesture = {
                    target, mode, id: event.pointerId, x: event.screenX, y: event.screenY,
                    dx: 0, dy: 0, dragging: false
                };
                if (mode !== 'move') startDrag();
            }, options);
            target.addEventListener('pointermove', event => {
                if (gesture?.id !== event.pointerId) return;
                event.stopPropagation();
                updateDrag(event);
            }, options);
            for (const name of ['pointerup', 'pointercancel', 'lostpointercapture']) {
                target.addEventListener(name, finishDrag, options);
            }
            for (const name of ['click', 'dblclick']) {
                target.addEventListener(name, event => {
                    event.preventDefault();
                    event.stopPropagation();
                }, options);
            }
        };
        bindGesture(dragSurface, 'move');
        for (const mode of ['n', 's', 'e', 'w', 'nw', 'ne', 'sw', 'se']) {
            const handle = document.createElement('div');
            handle.className = mode.length === 2 ? 'resize-handle resize-corner' : 'resize-handle';
            handle.setAttribute('data-resize', mode);
            bindGesture(handle, mode);
            shadow.appendChild(handle);
        }
        shadow.appendChild(bar);
        window.addEventListener('blur', () => {
            finishDrag();
            cancelClick();
        }, options);

        const ancestors = [];
        for (let parent = video.parentElement; parent; parent = parent.parentElement) {
            parent.setAttribute('data-imagine-pip-ancestor', '1');
            ancestors.push(parent);
        }
        (document.head || root).appendChild(style);
        body.appendChild(host);
        video.setAttribute('data-imagine-pip-video', '1');
        root.classList.add('__imagine-pip-active');
        removeOverlay = () => {
            refreshDetach = null;
            handlers.abort();
            finishDrag();
            cancelClick();
            root.classList.remove('__imagine-pip-active');
            video.removeAttribute('data-imagine-pip-video');
            for (const parent of ancestors) parent.removeAttribute('data-imagine-pip-ancestor');
            style.remove();
            host.remove();
        };
    }

    function exit() {
        if (!pipVideo) {
            detached = false;
            refreshDetach = null;
            return;
        }
        const video = pipVideo;
        setFloating(false);
        detached = false;
        refreshDetach = null;
        aspectHandlers?.abort();
        aspectHandlers = null;
        pipVideo = null;
        video.dispatchEvent(new Event('leavepictureinpicture'));
        pipAction('exit');
    }

    function setDetached(next) {
        detached = Boolean(next);
        refreshDetach?.();
    }

    function rejectShadowVideo(video) {
        if (video.getRootNode() !== document) {
            exit();
            pipAction('unavailable');
            return true;
        }
        return false;
    }

    function enter(video) {
        if (rejectShadowVideo(video)) return false;
        if (pipVideo === video) return true;
        const previous = pipVideo;
        const floating = removeOverlay !== null;
        setFloating(false);
        aspectHandlers?.abort();
        aspectHandlers = null;
        pipVideo = video;
        if (previous) previous.dispatchEvent(new Event('leavepictureinpicture'));
        if (floating && pipVideo === video) setFloating(true);
        if (pipVideo !== video) return false;
        video.dispatchEvent(new Event('enterpictureinpicture'));
        if (pipVideo === video) {
            lastAspect = null;
            aspectHandlers = new AbortController();
            pipAction('enter');
            reportAspect(video);
            const options = {signal: aspectHandlers.signal};
            for (const event of ['loadedmetadata', 'resize']) {
                video.addEventListener(event, () => reportAspect(video), options);
            }
        }
        return true;
    }

    function request() {
        let best;
        let bestPlaying = false;
        let bestArea = 0;
        let bestReady = false;
        for (const video of document.querySelectorAll('video')) {
            if (!hasVideo(video)) continue;
            const playing = !video.paused && !video.ended;
            const rect = video.getBoundingClientRect();
            const area = getComputedStyle(video).visibility === 'visible' ? rect.width * rect.height : 0;
            const ready = video.readyState >= 1;
            const betterSize = area > bestArea || (area === bestArea && ready && !bestReady);
            if (!best || (playing && !bestPlaying) || (playing === bestPlaying && betterSize)) {
                best = video;
                bestPlaying = playing;
                bestArea = area;
                bestReady = ready;
            }
        }
        if (best) enter(best);
        else pipAction('unavailable');
    }

    const reportVideoPresence = () => {
        presenceTimer = null;
        if (pipVideo && !pipVideo.isConnected) exit();
        else if (pipVideo) rejectShadowVideo(pipVideo);
        const present = Array.from(document.querySelectorAll('video')).some(hasVideo);
        if (present !== videoPresent) {
            videoPresent = present;
            P({type: 'video', present});
        }
    };
    const schedulePresence = () => {
        if (presenceTimer === null) presenceTimer = setTimeout(reportVideoPresence, 100);
    };
    for (const event of ['play', 'loadedmetadata', 'emptied', 'ended']) {
        document.addEventListener(event, e => {
            if (e.target.tagName === 'VIDEO') schedulePresence();
        }, true);
    }
    new MutationObserver(schedulePresence).observe(document, {
        childList: true, subtree: true, attributes: true, attributeFilter: ['src'],
    });
    schedulePresence();
    window.addEventListener('pageshow', schedulePresence);
    window.addEventListener('pagehide', () => {
        exit();
        clearTimeout(presenceTimer);
        presenceTimer = null;
        videoPresent = null;
    });

    Object.defineProperty(Document.prototype, 'pictureInPictureEnabled', {get: () => true, configurable: true});
    Object.defineProperty(Document.prototype, 'pictureInPictureElement', {get: () => pipVideo, configurable: true});
    HTMLVideoElement.prototype.requestPictureInPicture = function() {
        if (enter(this)) return Promise.resolve(pipWindow);
        return Promise.reject(new DOMException('Picture-in-Picture is unavailable for this video.', 'NotSupportedError'));
    };
    Document.prototype.exitPictureInPicture = function() {
        exit();
        return Promise.resolve();
    };
    window.__imaginePip = {request, setFloating, setDetached, exit};
}
const dirtyFields = new Set();
let dirty = false;
const reportDirty = () => {
    for (const field of dirtyFields) if (!field.isConnected) dirtyFields.delete(field);
    const next = dirtyFields.size > 0;
    if (dirty === next) return;
    dirty = next;
    if (dirty) dirtyObserver.observe(document, { childList: true, subtree: true });
    else dirtyObserver.disconnect();
    P({ type: 'form_dirty', dirty });
};
const dirtyObserver = new MutationObserver(reportDirty);
document.addEventListener('input', e => {
    const target = e.composedPath()[0];
    if (!target?.closest) return;
    const field = target.matches('input,textarea') ? target : target.closest('[contenteditable]');
    if (!field) return;
    const val = field.value || '';
    const eligible = !field.matches('input[type="search"], [role="searchbox"], input[type="checkbox"], input[type="radio"]') &&
        (field.tagName === 'TEXTAREA' || field.isContentEditable ||
         (field.tagName === 'INPUT' && val.length >= 20));
    if (eligible) dirtyFields.add(field);
    else dirtyFields.delete(field);
    reportDirty();
}, true);
const resetDirty = () => {
    dirtyFields.clear();
    dirtyObserver.disconnect();
    dirty = false;
    P({ type: 'form_dirty', dirty: false });
};
document.addEventListener('submit', resetDirty, true);
document.addEventListener('reset', resetDirty, true);
window.addEventListener('pagehide', resetDirty);
var ts=null,sc=function(){ts=null;P({type:'scroll',y:window.scrollY||0})};
window.addEventListener('scroll',function(){if(ts===null)ts=setTimeout(sc,600)},{passive:true});
var cr=false,cf=null,cs=function(){cf=null;var y=window.scrollY||0;var r=cr?y>2:y>56;if(r!==cr){cr=r;P({type:'chrome_scroll',reading:r})}};
var csched=function(){if(cf===null)cf=requestAnimationFrame(cs)};
window.addEventListener('scroll',csched,{passive:true});
window.addEventListener('pageshow',csched,{passive:true});
var nv=function(){var h=window.history,n=h.length;P({type:'nav',canBack:n>1,canForward:false})};
window.addEventListener('load',nv);window.addEventListener('popstate',nv);
// Routes SPA (pushState/replaceState, fragment) : simple signal regroupé, l'URL est relue nativement.
var nh=location.href,nq=null,nc=function(){nq=null;if(location.href!==nh){nh=location.href;nv()}};
var ns=function(){if(nq===null)nq=setTimeout(nc,250)};
window.addEventListener('hashchange',ns);
if(window.navigation&&typeof navigation.addEventListener==='function'&&'oncurrententrychange' in navigation){navigation.addEventListener('currententrychange',ns)}
else{['pushState','replaceState'].forEach(function(k){var o=history[k];if(typeof o==='function')history[k]=function(){var r=o.apply(this,arguments);ns();return r}})}
const passwordInput = 'input[type=password]';
const textInput = 'input:is([type=text],[type=tel],:not([type]))';
const namedIdentifier = 'input[type=email],input[name=identifier],input[autocomplete~="username" i],' +
    textInput + ':is([name*=email i],[name*=user i],[name*=login i])';
const visibleInput = field => !field.matches(':disabled') &&
    field.getClientRects().length > 0 && getComputedStyle(field).visibility === 'visible';
const hasIdentifier = field => field?.tagName === 'INPUT' && ['text','email','tel'].includes(field.type) &&
    field.value.trim() && visibleInput(field);
const rememberIdentifier = e => {
    const field = e.composedPath()[0];
    if (!hasIdentifier(field)) return;
    const loginText = field.matches(textInput) && field.form &&
        Array.from(field.form.elements).some(input => input.matches(passwordInput));
    if (field.matches(namedIdentifier) || loginText) {
        try { sessionStorage.setItem('__im_last_u', field.value); } catch (_) {}
    }
};
['input','change','blur'].forEach(name => document.addEventListener(name, rememberIdentifier, true));
const findPassword = form => Array.from(form ? form.elements : document.querySelectorAll(passwordInput))
    .find(field => field.matches(passwordInput) && field.value && visibleInput(field));
let recentCredentials = [];
const captureCredentials = p => {
    if (!p) return;
    const fields = Array.from(document.querySelectorAll(namedIdentifier + ',' + textInput))
        .filter(field => hasIdentifier(field) &&
            (field.matches(namedIdentifier) || (p.form && field.form === p.form)));
    const inForm = p.form ? fields.filter(field => field.form === p.form) : [];
    const precedesPassword = field => field.compareDocumentPosition(p) & Node.DOCUMENT_POSITION_FOLLOWING;
    const identifier = inForm.find(precedesPassword) || inForm[0] ||
        fields.find(precedesPassword) || fields[0];
    let u = identifier?.value;
    if (!u) {
        try { u = sessionStorage.getItem('__im_last_u'); } catch (_) {}
    }
    if (!u) return;
    const origin = location.origin, password = p.value, now = performance.now();
    recentCredentials = recentCredentials.filter(entry => now - entry.time < 3000);
    if (recentCredentials.some(entry => entry.origin === origin && entry.username === u &&
        entry.password === password)) return;
    recentCredentials.push({origin, username:u, password, time:now});
    P({type:'credentials', origin, username:u, password});
};
document.addEventListener('submit', e => {
    if (e.target instanceof HTMLFormElement) captureCredentials(findPassword(e.target));
}, true);
document.addEventListener('keydown', e => {
    if (e.key !== 'Enter' || e.isComposing) return;
    const field = e.composedPath()[0];
    if (field?.matches?.(passwordInput) && field.value && visibleInput(field)) captureCredentials(field);
}, true);
document.addEventListener('click', e => {
    const button = e.composedPath()[0]?.closest?.('button,[role=button]');
    if (button && button.type !== 'reset') captureCredentials(findPassword(button.form || button.closest('form')));
}, true);
window.addEventListener('keydown',function(e){try{var k=e.key;if(!k||!e.isTrusted||!R)return;var l=k.length===1?k.toLowerCase():k,m=e.metaKey,c=e.ctrlKey,s=e.shiftKey,a=e.altKey,x=m||c,h=false,q=true;
if(k==='F5'||k==='F6'||k==='F12')h=true;
else if(k==='Escape'){h=true;q=false}
else if(c&&k==='Tab')h=true;
else if(a&&!x&&(k==='ArrowLeft'||k==='ArrowRight'))h=true;
else if(a&&!s&&(m!==c)&&m===navigator.platform.startsWith('Mac')&&!e.getModifierState('AltGraph')&&e.code==='KeyD'){h=true;k='d';if(e.repeat){e.preventDefault();return}}
else if(a&&!x&&!s&&!navigator.platform.startsWith('Mac')&&!e.getModifierState('AltGraph')&&l==='f'){h=true;if(e.repeat){e.preventDefault();return}}
else if(c&&!m&&a&&!s&&(k==='ArrowLeft'||k==='ArrowRight')){h=true;q=false}
else if(m&&a&&!s&&['KeyI','KeyJ','KeyC'].includes(e.code)){h=true;k=e.code.slice(-1).toLowerCase()}
else if(((m&&a)||(x&&s&&!a))&&(l==='i'||l==='j'||l==='c'))h=true;
else if(m&&a&&!s&&['KeyB','KeyU','KeyL'].includes(e.code)){h=true;k=e.code.slice(-1).toLowerCase()}
else if(a&&s&&!x&&e.code==='KeyI'){h=true;k='i'}
else if(m&&a&&(k==='ArrowLeft'||k==='ArrowRight'))h=true;
else if(x&&!a){if(k==='ArrowLeft'||k==='ArrowRight')h=true;
else if(s&&(k==='Backspace'||k==='Delete'))h=true;
else if(l.length===1){if('fglktwrdybjqnps,[]+=-0123456789'.indexOf(l)>=0)h=true;
else if(l==='h')h=c&&!m;
else if(l==='o')h=c&&!m&&s;
else if(l==='u')h=c&&!m&&!s;
else if(l==='m'||l==='e')h=s}}
if(!h)return;if(q){e.preventDefault();e.stopPropagation()}
if(x&&(l==='l'||l==='k'||l==='t')){try{if(document.activeElement&&document.activeElement.blur)document.activeElement.blur()}catch(_){}}
P({type:'shortcut',key:k,meta:!!m,ctrl:!!c,shift:!!s,alt:!!a})}catch(x){}},true);
// F10 ouvre le menu d'Imagine, sauf si la page l'utilise déjà. Maj+F10 (menu contextuel) reste au système.
// Le relais est réinscrit à chaque F10 : il passe ainsi après tous les écouteurs de la page, `window` compris.
const listen = window.addEventListener.bind(window), unlisten = window.removeEventListener.bind(window);
const relayF10 = function(e){try{if(e.key!=='F10'||!e.isTrusted||!R||e.defaultPrevented||e.metaKey||e.ctrlKey||e.shiftKey||e.altKey)return;
e.preventDefault();if(!e.repeat)P({type:'shortcut',key:'F10',meta:false,ctrl:false,shift:false,alt:false})}catch(x){}};
listen('keydown',function(e){if(e.key==='F10'){unlisten('keydown',relayF10);listen('keydown',relayF10,{once:true})}},true);
function spellWordAt(text, offset) {
    const left = text.slice(Math.max(0, offset - 130), offset).match(/[\p{L}\p{M}'’-]+$/u)?.[0] || '';
    const right = text.slice(offset, offset + 130).match(/^[\p{L}\p{M}'’-]+/u)?.[0] || '';
    const word = left + right;
    if (!/\p{L}/u.test(word) || [...word].length > 64) return null;
    return {start: offset - left.length, end: offset + right.length, word};
}

function spellTargetAt(target, x, y) {
    if (target.tagName === 'INPUT' || target.tagName === 'TEXTAREA') {
        if (target.type === 'password' || target.readOnly || target.disabled) return null;
        const start = target.selectionStart;
        // Les champs email exposent select(), sans exposer de caret ou de sélection partielle.
        if (target.type === 'email') {
            const word = spellWordAt(target.value, 0);
            return word?.end === target.value.length ? {...word, target, whole: true} : null;
        }
        if (start == null) return null;
        const word = spellWordAt(target.value, start);
        if (!word) return null;
        if (start !== target.selectionEnd &&
            (word.start !== start || word.end !== target.selectionEnd)) return null;
        return {...word, target};
    }
    if (!target.isContentEditable) return null;
    const caret = document.caretPositionFromPoint?.(x, y);
    const range = caret ? null : document.caretRangeFromPoint?.(x, y);
    const node = caret?.offsetNode ?? range?.startContainer;
    if (node?.nodeType !== Node.TEXT_NODE || !target.contains(node)) return null;
    const word = spellWordAt(node.data, caret?.offset ?? range.startOffset);
    if (!word) return null;
    let editor = node.parentElement;
    if (!editor.isContentEditable) return null;
    while (editor.parentElement?.isContentEditable) editor = editor.parentElement;
    const selection = document.createRange();
    selection.setStart(node, word.start);
    selection.setEnd(node, word.end);
    return {...word, target: editor, node, range: selection};
}

window.__imagineSpellTarget = null;
window.__imagineReplaceSpellWord = function(replacement) {
    const saved = window.__imagineSpellTarget;
    window.__imagineSpellTarget = null;
    if (!saved || typeof replacement !== 'string' || !replacement) return;
    const {target, node, range, start, end, word, whole} = saved;
    const valid = () => target.isConnected && (node
        ? target.isContentEditable && target.contains(node) && node.data.slice(start, end) === word
        : target.type !== 'password' && !target.readOnly && !target.disabled &&
          (whole ? target.type === 'email' && target.value === word
                 : target.selectionStart != null && target.value.slice(start, end) === word));
    const selection = node ? window.getSelection() : null;
    if (!valid() || (node && !selection)) return;
    target.focus();
    if (!valid() || !target.matches(':focus')) return;
    if (node) {
        range.setStart(node, start);
        range.setEnd(node, end);
        selection.removeAllRanges();
        selection.addRange(range);
    } else if (whole) {
        target.select();
    } else {
        target.setSelectionRange(start, end);
    }
    // L'édition native déclenche input et conserve l'entrée dans la pile d'annulation.
    try { if (document.execCommand('insertText', false, replacement)) return; } catch (_) {}
    if (!valid()) return;
    if (node) {
        node.replaceData(start, end - start, replacement);
        selection.collapse(node, start + replacement.length);
    } else if (whole) {
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(target, replacement);
    } else {
        target.setRangeText(replacement, start, end, 'end');
    }
    target.dispatchEvent(new Event('input', {bubbles: true, composed: true}));
};

window.addEventListener('pointerdown',function(){
    window.__imagineSpellTarget = null;
    P({type:'shortcut',key:'DismissPopups'});
},true);
window.addEventListener('contextmenu',function(e){
    window.__imagineSpellTarget = null;
    // Sans canal autorisé, le menu natif du moteur reste disponible.
    if (e.shiftKey || !R) return;
    e.preventDefault();
    const t = e.composedPath()[0];
    const link = t?.closest?.('a[href]')?.href || null;
    const selection = window.getSelection()?.toString().trim().slice(0,500) || null;
    const image = t?.tagName === 'IMG' ? t.src || null : null;
    const editable = !!(t && (t.isContentEditable || t.tagName === 'INPUT' || t.tagName === 'TEXTAREA'));
    const spellTarget = editable ? spellTargetAt(t, e.clientX, e.clientY) : null;
    window.__imagineSpellTarget = spellTarget;
    P({type:'contextmenu',x:e.clientX||0,y:e.clientY||0,link,selection,image,editable,spellWord:spellTarget?.word});
},true);
})();"#;

const ADBLOCK_SCRIPT: &str = r#"(function(){
var D=__DOMAINS__;
var b=function(u){try{var h=new URL(u,location.href).hostname.toLowerCase();return D.some(function(d){return h===d||h.endsWith('.'+d)})}catch(e){return false}};
var f=window.fetch;
if(f)window.fetch=function(r){var u=typeof r==='string'?r:(r&&r.url);if(u&&b(u))return Promise.reject(new TypeError('blocked'));return f.apply(this,arguments)};
var o=XMLHttpRequest.prototype.open;
XMLHttpRequest.prototype.open=function(m,u){if(u&&b(String(u))){this.__blk=1;arguments[1]='about:blank'}return o.apply(this,arguments)};
var s=XMLHttpRequest.prototype.send;
XMLHttpRequest.prototype.send=function(){if(this.__blk){var x=this;setTimeout(function(){x.dispatchEvent(new Event('error'))},0);return}return s.apply(this,arguments)};
})();"#;

/// Construit le script d'initialisation (surveillance + bloqueur optionnel).
pub fn build_init_script(adblock_enabled: bool) -> String {
    let mut s = String::with_capacity(BASE_SCRIPT.len());
    // Supprime l'indentation de source, en gardant les sauts de ligne JavaScript.
    for line in BASE_SCRIPT.lines() {
        s.push_str(line.trim_start());
        s.push('\n');
    }
    if adblock_enabled {
        s.push_str(&build_adblock_script());
    }
    s
}

pub(crate) fn build_adblock_script() -> String {
    let list = serde_json::to_string(BLOCKED_DOMAINS).unwrap_or_else(|_| "[]".into());
    ADBLOCK_SCRIPT.replace("__DOMAINS__", &list)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_trackers_and_subdomains() {
        assert!(is_blocked_tracker_url("https://doubleclick.net/x"));
        assert!(is_blocked_tracker_url("https://sub.doubleclick.net/ad.js"));
        assert!(is_blocked_tracker_url("https://adservice.google.com/a"));
        assert!(is_blocked_tracker_url(
            "https://www.googletagmanager.com/gtm.js"
        ));
        assert!(is_blocked_tracker_url("https://ads.twitter.com/"));
    }

    #[test]
    fn never_blocks_main_sites() {
        for u in [
            "https://www.google.com/search?q=a",
            "https://www.youtube.com/watch?v=1",
            "https://x.com/home",
            "https://twitter.com",
            "https://threejs.org/examples",
            "https://notdoubleclick.net/",
            "https://doubleclick.net.evil.org/",
            "https://mail.google.com",
            "not a url",
            "",
        ] {
            assert!(!is_blocked_tracker_url(u), "{u}");
        }
    }

    #[test]
    fn noise_urls() {
        for u in [
            "about:blank",
            "https://youtube.com/embed/?enablejsapi=1",
            "https://ep2.adtrafficquality.google/sodar/sodar2.html",
            "https://google.com/goto?url=foo",
            "https://accounts.google.com/RotateCookies",
            "https://ogs.google.com/x",
            "https://www.gstatic.com/a",
            "https://doubleclick.net/x",
        ] {
            assert!(is_subframe_or_noise_url(u), "{u}");
        }
        for u in [
            "https://www.google.com/search?q=rust",
            "https://www.youtube.com/watch?v=1",
            "https://x.com/home",
        ] {
            assert!(!is_subframe_or_noise_url(u), "{u}");
        }
    }

    #[test]
    fn wraps_popup_urls_before_ignoring_iframe_telemetry() {
        let js = build_init_script(false);
        let wrapper = js
            .find("window.open = function(url, target, features)")
            .unwrap();
        let main_frame_only = js.find("window.top !== window").unwrap();
        assert!(wrapper < main_frame_only);
        assert!(js.contains("url === undefined || url === null || String(url).trim() === ''"));
        assert!(js.contains("? 'about:blank' : url"));
        assert!(js.contains("origOpen.call(this, safeUrl, target, features)"));
    }

    #[test]
    fn pane_focus_listener_is_passive_and_scoped_to_the_main_frame() {
        let (before, main_frame) = BASE_SCRIPT
            .split_once("if (window.top !== window) return;")
            .unwrap();
        assert!(!before.contains("pane_focus"));
        assert!(main_frame.contains(
            "window.addEventListener('pointerdown', () => P({type:'pane_focus'}), {capture:true, passive:true})"
        ));
    }

    #[test]
    fn audio_requires_audible_playback() {
        let js = build_init_script(false);
        assert!(js.contains("!m.paused && !m.ended && !m.muted && m.volume > 0"));
        assert!(js.contains("'volumechange'"));
    }

    #[test]
    fn pip_bridge_and_video_presence_are_scoped_to_the_top_frame() {
        let (_, guarded) = BASE_SCRIPT
            .split_once("if (window === window.top) {")
            .unwrap();
        let (pip, _) = guarded.split_once("\n}\nconst dirtyFields").unwrap();
        for hook in [
            "P({type: 'video', present})",
            "HTMLVideoElement.prototype.requestPictureInPicture = function()",
            "window.__imaginePip = {request, setFloating, setDetached, exit}",
        ] {
            assert!(pip.contains(hook), "{hook}");
        }
    }

    #[test]
    fn pip_rejects_shadow_videos_and_reports_failed_floating() {
        let (_, floating) = BASE_SCRIPT.split_once("function setFloating(on)").unwrap();
        let (guards, _) = floating.split_once("const style =").unwrap();
        assert!(guards.contains("if (!video || !video.isConnected || !body) {"));
        assert!(guards.contains("if (pipVideo) exit();\n            else pipAction('exit');"));
        assert!(guards.contains("if (rejectShadowVideo(video)) return;"));

        let (_, rejection) = BASE_SCRIPT
            .split_once("function rejectShadowVideo(video)")
            .unwrap();
        let (rejection, enter) = rejection.split_once("function enter(video)").unwrap();
        assert!(rejection.contains("if (video.getRootNode() !== document) {\n            exit();\n            pipAction('unavailable');"));
        assert!(enter
            .trim_start()
            .starts_with("{\n        if (rejectShadowVideo(video)) return false;"));
    }

    #[test]
    #[ignore = "requires Node.js and jsdom available in NODE_PATH"]
    fn pip_reports_native_dimensions_in_jsdom() {
        use std::io::Write;
        use std::process::{Command, Stdio};

        let test = r#"
const assert = require('node:assert/strict');
const {JSDOM} = require('jsdom');
const {window} = new JSDOM('<video></video><video></video>', {
    url: 'https://www.youtube.com/watch?v=test', runScripts: 'outside-only',
});
const messages = [];
window.ipc = {postMessage: json => {
    const message = JSON.parse(json);
    if (message.type === 'pip') messages.push(message);
}};
const [first, second] = window.document.querySelectorAll('video');
const dimensions = (video, width, height) => {
    Object.defineProperties(video, {
        videoWidth: {value: width, configurable: true},
        videoHeight: {value: height, configurable: true},
    });
};
const event = (video, name) => video.dispatchEvent(new window.Event(name));
const enter = {type: 'pip', action: 'enter'};
const exit = {type: 'pip', action: 'exit'};
const aspect = (width, height) => ({type: 'pip', action: 'aspect', width, height});
const expect = (...expected) => assert.deepEqual(messages.splice(0), expected);

try {
    window.eval(initScript);
    dimensions(first, 2560, 1080);
    first.requestPictureInPicture();
    expect(enter, aspect(2560, 1080));

    dimensions(first, 5120, 2160);
    event(first, 'resize');
    dimensions(first, 2561, 1080);
    event(first, 'resize');
    expect();
    dimensions(first, 1440, 1080);
    event(first, 'resize');
    expect(aspect(1440, 1080));

    dimensions(first, 1920, 1080);
    window.__imaginePip.setFloating(true);
    expect(aspect(1920, 1080));
    dimensions(second, 1920, 1080);
    second.requestPictureInPicture();
    expect(enter, aspect(1920, 1080));
    assert.equal(second.getAttribute('data-imagine-pip-video'), '1');
    dimensions(first, 1080, 1920);
    event(first, 'resize');
    expect();

    window.document.exitPictureInPicture();
    expect(exit);
    dimensions(second, 1920, 0);
    second.requestPictureInPicture();
    expect(enter);
    dimensions(second, 1080, 1920);
    event(second, 'loadedmetadata');
    expect(aspect(1080, 1920));
    window.document.exitPictureInPicture();
    expect(exit);
    dimensions(second, 1920, 1080);
    event(second, 'resize');
    expect();
} finally {
    window.close();
}
"#;
        let mut child = Command::new("node")
            .arg("-")
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("Node.js is required for the jsdom test");
        let script = serde_json::to_string(&build_init_script(false)).unwrap();
        writeln!(
            child.stdin.take().unwrap(),
            "const initScript = {script};\n{test}"
        )
        .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn floating_pip_uses_rounded_video_and_a_removable_control_frame() {
        let script = build_init_script(true);
        let (_, video_style) = script
            .split_once(r#"video[data-imagine-pip-video="1"] {"#)
            .unwrap();
        let (video_style, rest) = video_style.split_once('}').unwrap();
        for rule in [
            "border-radius: 12px !important;",
            "inset: 0 !important;",
            "top: 0 !important;",
            "left: 0 !important;",
            "right: 0 !important;",
            "bottom: 0 !important;",
            "width: 100vw !important;",
            "height: 100vh !important;",
            "object-fit: contain !important;",
        ] {
            assert!(video_style.contains(rule));
        }
        let (_, host_style) = rest
            .split_once(r#"div[data-imagine-pip-host="1"] {"#)
            .unwrap();
        let (host_style, _) = host_style.split_once('}').unwrap();
        for rule in [
            "border-radius: 12px;",
            "box-shadow: inset 0 0 0 1px rgba(255, 255, 255, 0.22);",
            "pointer-events: none;",
        ] {
            assert!(host_style.contains(rule));
        }
        let (_, cleanup) = script.split_once("removeOverlay = () => {").unwrap();
        let (cleanup, _) = cleanup.split_once("};").unwrap();
        assert!(cleanup.contains("style.remove();") && cleanup.contains("host.remove();"));
        assert!(!script.contains("innerHTML"));
    }

    #[test]
    fn floating_pip_has_captured_drag_and_eight_resize_handles() {
        let (_, overlay) = BASE_SCRIPT
            .split_once("const shadow = host.attachShadow({mode: 'closed'});")
            .unwrap();
        let (overlay, _) = overlay.split_once("function exit()").unwrap();
        for feature in [
            "bindGesture(dragSurface, 'move');",
            "for (const mode of ['n', 's', 'e', 'w', 'nw', 'ne', 'sw', 'se'])",
            "target.setPointerCapture(event.pointerId)",
            "Math.hypot(dx, dy) < 5",
            "['pointerup', 'pointercancel', 'lostpointercapture']",
            "requestAnimationFrame(sendMove)",
            "pipAction('drag-start'",
            "pipAction('drag-move'",
            "pipAction('drag-end'",
            "cursor: ns-resize;",
            "cursor: ew-resize;",
            "cursor: nwse-resize;",
            "cursor: nesw-resize;",
        ] {
            assert!(overlay.contains(feature), "{feature}");
        }
        assert!(!BASE_SCRIPT.contains("innerHTML"));
        assert!(!BASE_SCRIPT.contains("Changer de coin"));
    }

    #[test]
    fn floating_pip_exposes_detach_toggle_button_and_compact_controls() {
        let script = build_init_script(false);
        for expected in [
            "toggle-detach",
            "setDetached",
            "Détacher dans une fenêtre",
            "Rattacher au navigateur",
            "host.toggleAttribute('data-detached', detached)",
            "width: 26px;",
            "min-height: 26px;",
            "gap: 2px;",
            "padding: 3px;",
            "max-width: calc(100% - 16px);",
        ] {
            assert!(script.contains(expected), "missing {expected}");
        }
        let volume_pos = script.find("Couper le son").unwrap();
        let detach_pos = script.find("pipAction('toggle-detach')").unwrap();
        let focus_pos = script.find("pipAction('focus-tab')").unwrap();
        assert!(
            volume_pos < detach_pos && detach_pos < focus_pos,
            "le bouton détacher doit se situer entre Volume et Retour à l’onglet"
        );
        let (_, exit_fn) = script.split_once("function exit() {").unwrap();
        let (exit_fn, _) = exit_fn.split_once("function setDetached(next)").unwrap();
        assert!(exit_fn.contains("detached = false;"));
        assert!(exit_fn.contains("refreshDetach = null;"));
    }

    #[test]
    fn fullscreen_listeners_use_capture_and_reset_on_pagehide() {
        for listener in [
            "['fullscreenchange','webkitfullscreenchange'].forEach(n=>document.addEventListener(n,()=>fs(),true))",
            "document.addEventListener('webkitbeginfullscreen',()=>fs(true),true)",
            "document.addEventListener('webkitendfullscreen',()=>fs(false),true)",
            "window.addEventListener('pagehide',()=>fs(false))",
        ] {
            assert!(BASE_SCRIPT.contains(listener), "{listener}");
        }
        assert!(BASE_SCRIPT.contains("if(a!==lfs){lfs=a;P({type:'fullscreen',active:a})}"));
    }

    #[test]
    fn forwards_native_browser_shortcuts() {
        let keys = BASE_SCRIPT.split_once("'.indexOf(l)").unwrap().0;
        let keys = keys.rsplit_once('\'').unwrap().1;
        for key in ['n', 'p', 'b', 'd', 's'] {
            assert!(keys.contains(key), "{key}");
        }
        assert!(BASE_SCRIPT.contains("l==='o')h=c&&!m&&s"));
        assert!(BASE_SCRIPT.contains("k==='Backspace'||k==='Delete'"));
        assert!(BASE_SCRIPT.contains("key:'DismissPopups'"));
    }

    #[test]
    fn synthetic_keydown_never_reaches_browser_shortcuts() {
        assert!(BASE_SCRIPT.contains("if(!k||!e.isTrusted||!R)return;"));
    }

    #[test]
    fn ui_commands_use_the_native_main_frame_channel_only_for_file_and_about_blank() {
        let (_, main_frame) = BASE_SCRIPT
            .split_once("if (window.top !== window) return;")
            .unwrap();
        let (routing, _) = main_frame
            .split_once("window.addEventListener('pointerdown'")
            .unwrap();
        // Canal natif réservé à file: et about:blank ; http(s) reste sur le canal wry.
        assert!(routing.contains("const H = /^https?:$/.test(location.protocol);"));
        assert!(routing.contains(
            "const B = location.protocol === 'about:' && location.pathname === 'blank';"
        ));
        assert!(routing.contains("const F = location.protocol === 'file:';"));
        assert!(routing
            .contains("const N = F || B ? window.webkit?.messageHandlers?.imagineMain : null;"));
        assert!(routing.contains("if (N) N.postMessage(s); else window.ipc.postMessage(s);"));
        // WebView2 : file: et about:blank seulement si chrome.webview existe (canal natif ou wry).
        assert!(routing.contains("const R = H || !!N || ((B || F) && !!window.chrome?.webview);"));
        // Aucune URL ni origine déclarée par le script : seul le moteur décrit l'émetteur.
        assert!(!routing.contains("location.href") && !routing.contains("origin"));
        // Sans canal autorisé, ni raccourci ni menu contextuel n'est avalé.
        let (_, keydown) = BASE_SCRIPT
            .split_once("window.addEventListener('keydown',function(e)")
            .unwrap();
        let guard = keydown.find("if(!k||!e.isTrusted||!R)return;").unwrap();
        assert!(guard < keydown.find("preventDefault").unwrap());
        let (_, menu) = BASE_SCRIPT
            .split_once("window.addEventListener('contextmenu',function(e){")
            .unwrap();
        let guard = menu.find("if (e.shiftKey || !R) return;").unwrap();
        assert!(guard < menu.find("e.preventDefault();").unwrap());
        assert!(routing.contains(&format!(
            "messageHandlers?.{} : null;",
            crate::NATIVE_IPC_HANDLER
        )));
    }

    #[test]
    fn forwards_alt_f_menu_shortcut_outside_macos_only() {
        // Sans Cmd, Ctrl ni Maj, hors macOS et hors AltGr ; la répétition est avalée sans relais.
        assert!(BASE_SCRIPT.contains(
            "else if(a&&!x&&!s&&!navigator.platform.startsWith('Mac')&&\
             !e.getModifierState('AltGraph')&&l==='f'){h=true;\
             if(e.repeat){e.preventDefault();return}}"
        ));
    }

    #[test]
    fn forwards_devtools_shortcuts() {
        assert!(BASE_SCRIPT.contains("if(k==='F5'||k==='F6'||k==='F12')h=true;"));
        assert!(BASE_SCRIPT.contains("['KeyI','KeyJ','KeyC'].includes(e.code)"));
        assert!(BASE_SCRIPT.contains("['KeyB','KeyU','KeyL'].includes(e.code)"));
        assert!(BASE_SCRIPT.contains("((m&&a)||(x&&s&&!a))&&(l==='i'||l==='j'||l==='c'))h=true"));
        assert!(
            BASE_SCRIPT.contains("P({type:'shortcut',key:k,meta:!!m,ctrl:!!c,shift:!!s,alt:!!a})")
        );
    }

    #[test]
    fn forwards_f10_only_when_the_page_leaves_it_unused() {
        let (_, relay) = BASE_SCRIPT
            .split_once("const relayF10 = function(e){try{if(e.key!=='F10'")
            .unwrap();
        let (relay, registration) = relay.split_once("}catch(x){}};").unwrap();
        let (guard, action) = relay.split_once("return;").unwrap();
        for condition in [
            "!e.isTrusted",
            "!R",
            "e.defaultPrevented",
            "e.metaKey",
            "e.ctrlKey",
            "e.shiftKey",
            "e.altKey",
        ] {
            assert!(guard.contains(condition), "{condition}");
        }
        assert!(action.contains("if(!e.repeat)P({type:'shortcut',key:'F10',"));
        // Réinscrit en fin de liste pendant la capture : les écouteurs `window` de la page passent d'abord.
        assert!(registration.trim_start().starts_with(
            "listen('keydown',function(e){if(e.key==='F10'){unlisten('keydown',relayF10);listen('keydown',relayF10,{once:true})}},true);"
        ));
    }

    #[test]
    fn credentials_capture_keeps_the_identifier_across_steps() {
        assert!(BASE_SCRIPT.contains("sessionStorage.setItem('__im_last_u', field.value)"));
        assert!(BASE_SCRIPT.contains("sessionStorage.getItem('__im_last_u')"));
        assert!(BASE_SCRIPT.contains("['input','change','blur']"));
        assert!(BASE_SCRIPT.contains("captureCredentials(findPassword(e.target))"));
        assert!(BASE_SCRIPT.contains("e.key !== 'Enter'"));
        assert!(BASE_SCRIPT.contains("closest?.('button,[role=button]')"));
        assert!(BASE_SCRIPT.contains("now - entry.time < 3000"));
    }

    #[test]
    fn form_dirty_ignores_search_and_short_inputs_and_resets() {
        let js = build_init_script(false);
        assert!(js.contains(r#"input[type="search"], [role="searchbox"], input[type="checkbox"], input[type="radio"]"#));
        assert!(js.contains("field.tagName === 'TEXTAREA' || field.isContentEditable"));
        assert!(js.contains("val.length >= 20"));
        assert!(js.contains("dirtyFields.delete(field)"));
        assert!(js.contains("if (dirty === next) return"));
        assert!(js.contains("document.addEventListener('submit', resetDirty, true)"));
        assert!(js.contains("document.addEventListener('reset', resetDirty, true)"));
        assert!(js.contains("window.addEventListener('pagehide', resetDirty)"));
    }

    #[test]
    fn init_script_variants() {
        let off = build_init_script(false);
        let on = build_init_script(true);
        assert!(off.contains("form_dirty") && off.contains("'scroll'") && off.contains("'nav'"));
        assert!(off.contains("'audio'"));
        // Routes SPA : un signal de navigation, sans transmettre l'URL de la page.
        assert!(off.contains("currententrychange") && off.contains("'pushState','replaceState'"));
        assert!(off.contains("hashchange"));
        assert!(!on.contains("__imagineFind"));
        assert!(!off.contains("doubleclick.net"));
        assert!(on.contains("\"doubleclick.net\"") && on.contains("XMLHttpRequest"));
        assert!(!on.contains("__DOMAINS__"));
        assert!(off.contains("'credentials'"));
        assert!(off.contains("'shortcut'") && off.contains("'keydown'"));
        assert!(off.contains("'contextmenu'") && off.contains("shiftKey"));
        assert!(off.contains("'chrome_scroll'") && off.contains("requestAnimationFrame(cs)"));
        // Le script chargé par page inclut les contrôles PiP et l'édition orthographique.
        assert!(on.len() < 32 * 1024, "script trop gros : {}", on.len());
    }
}
