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
const P = o => { try { window.ipc.postMessage(JSON.stringify(o)); } catch (e) {} };
var lfs=null,fs=function(v){var a=typeof v==='boolean'?v:!!(document.fullscreenElement||document.webkitFullscreenElement);if(a!==lfs){lfs=a;P({type:'fullscreen',active:a})}};
['fullscreenchange','webkitfullscreenchange'].forEach(n=>document.addEventListener(n,()=>fs(),true));
document.addEventListener('webkitbeginfullscreen',()=>fs(true),true);
document.addEventListener('webkitendfullscreen',()=>fs(false),true);
window.addEventListener('pagehide',()=>fs(false));
const pl = () => Array.from(document.querySelectorAll('video,audio')).some(m => !m.paused && !m.ended && !m.muted && m.volume > 0);
var la=null,au=function(){var p=pl();if(p!==la){la=p;P({type:'audio',playing:p})}};
['play','playing','pause','ended','volumechange','emptied'].forEach(function(n){document.addEventListener(n,function(e){var t=e.target;if(t&&(t.tagName==='VIDEO'||t.tagName==='AUDIO'))setTimeout(au,0)},true)});
window.addEventListener('pageshow', au);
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
var nv=function(){var h=window.history,n=h.length;P({type:'nav',canBack:n>1,canForward:false})};
window.addEventListener('load',nv);window.addEventListener('popstate',nv);
document.addEventListener('submit',function(e){try{var f=e.target;if(!f||!f.querySelectorAll)return;var is=f.querySelectorAll('input'),p=null,i,t,u='';
for(i=0;i<is.length;i++){if(is[i].type==='password'&&is[i].value&&is[i].getClientRects().length){p=is[i];break}}
if(!p)return;
for(i=0;i<is.length;i++){t=(is[i].type||'text').toLowerCase();if(is[i]!==p&&(t==='text'||t==='email'||t==='tel')&&is[i].value&&(!u||is[i].compareDocumentPosition(p)&4))u=is[i].value}
if(u&&p.value)P({type:'credentials',origin:location.origin,username:u,password:p.value})}catch(x){}},true);
window.addEventListener('keydown',function(e){try{var k=e.key;if(!k)return;var l=k.length===1?k.toLowerCase():k,m=e.metaKey,c=e.ctrlKey,s=e.shiftKey,a=e.altKey,x=m||c,h=false,q=true;
if(k==='F5'||k==='F6')h=true;
else if(k==='Escape'){h=true;q=false}
else if(c&&k==='Tab')h=true;
else if(a&&!x&&(k==='ArrowLeft'||k==='ArrowRight'))h=true;
else if(m&&a&&!s&&['KeyB','KeyI','KeyU'].includes(e.code)){h=true;k=e.code.slice(-1).toLowerCase()}
else if(a&&s&&!x&&e.code==='KeyI'){h=true;k='i'}
else if(m&&a&&(k==='ArrowLeft'||k==='ArrowRight'))h=true;
else if(x&&!a){if(k==='ArrowLeft'||k==='ArrowRight')h=true;
else if(s&&(k==='Backspace'||k==='Delete'))h=true;
else if(l.length===1){if('fglktwrdybjqnps,[]+=-0123456789'.indexOf(l)>=0)h=true;
else if(l==='h')h=c&&!m;
else if(l==='o')h=c&&!m&&s;
else if(l==='i')h=c&&!m&&s;
else if(l==='u')h=c&&!m&&!s;
else if(l==='m')h=s}}
if(!h)return;if(q){e.preventDefault();e.stopPropagation()}
if(x&&(l==='l'||l==='k'||l==='t')){try{if(document.activeElement&&document.activeElement.blur)document.activeElement.blur()}catch(_){}}
P({type:'shortcut',key:k,meta:!!m,ctrl:!!c,shift:!!s,alt:!!a})}catch(x){}},true);
window.addEventListener('pointerdown',function(){P({type:'shortcut',key:'DismissPopups'})},true);
window.addEventListener('contextmenu',function(e){try{if(e.shiftKey)return;e.preventDefault();var t=e.target,a=t&&t.closest?t.closest('a[href]'):null,lk=a&&a.href?a.href:null,
sl=window.getSelection?window.getSelection().toString().trim().slice(0,500):'',
im=t&&t.tagName==='IMG'&&t.src?t.src:null,
ed=!!(t&&(t.isContentEditable||t.tagName==='INPUT'||t.tagName==='TEXTAREA'));
P({type:'contextmenu',x:e.clientX||0,y:e.clientY||0,link:lk,selection:sl||null,image:im,editable:ed})}catch(x){}},true);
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
    let mut s = String::from(BASE_SCRIPT);
    if adblock_enabled {
        s.push('\n');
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
    fn audio_requires_audible_playback() {
        let js = build_init_script(false);
        assert!(js.contains("!m.paused && !m.ended && !m.muted && m.volume > 0"));
        assert!(js.contains("'volumechange'"));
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
        assert!(!on.contains("__imagineFind"));
        assert!(!off.contains("doubleclick.net"));
        assert!(on.contains("\"doubleclick.net\"") && on.contains("XMLHttpRequest"));
        assert!(!on.contains("__DOMAINS__"));
        assert!(off.contains("'credentials'"));
        assert!(off.contains("'shortcut'") && off.contains("'keydown'"));
        assert!(off.contains("'contextmenu'") && off.contains("shiftKey"));
        assert!(on.len() < 6_656, "script trop gros : {}", on.len());
    }
}
