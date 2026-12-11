//! Moteur WebView hybride (Option C) basé sur `wry` en mode `build_as_child`.

pub mod adblock;
pub mod find;
pub mod ipc;
pub mod macos_ram;

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crossbeam_channel::Sender;
use imagine_core::{AppSettings, EngineKind, FontSizeSetting, SafeBrowsingMode, TabId};
use imagine_engine::{
    Composition, EngineError, EngineEvent, EngineResult, NavRequest, PipAction, ReaderDocument, Rect,
    TabRenderer, ThrottleOutcome,
};
#[cfg(any(target_os = "macos", target_os = "windows"))]
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use wry::dpi::{LogicalPosition, LogicalSize};
#[cfg(target_os = "windows")]
use wry::{MemoryUsageLevel, WebViewBuilderExtWindows, WebViewExtWindows};
use wry::{NewWindowResponse, PageLoadEvent, WebContext, WebView, WebViewBuilder};

pub use adblock::{build_init_script, is_blocked_tracker_url, is_subframe_or_noise_url};
pub use find::{build_clear_find_script, build_find_script};
pub use ipc::{parse_ipc_message, IpcMessage};
pub use macos_ram::build_content_rule_list_json;

/// Purge les caches mémoire WebView (sans toucher aux cookies ni aux sessions).
pub fn purge_memory_caches() {
    #[cfg(target_os = "macos")]
    macos_ram::purge_memory_caches();
}

/// UA Safari moderne (macOS) pour la compatibilité OAuth Google/YouTube/Twitter.
#[cfg(target_os = "macos")]
const MACOS_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15";

#[cfg(target_os = "windows")]
const WINDOWS_BROWSER_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI,BackForwardCache,SpareRendererForSitePerProcess";

#[cfg(any(target_os = "macos", target_os = "windows", test))]
const PIP_CORNER_RADIUS: f64 = 12.0;

#[cfg(any(target_os = "windows", test))]
fn pip_region_diameter(width: i32, height: i32, scale: f64) -> i32 {
    ((2.0 * PIP_CORNER_RADIUS * scale).round() as i32).clamp(0, width.min(height).max(0))
}

/// Conserve une fenêtre native pour les popups et les flux d'authentification.
pub fn should_allow_popup(url: &str, has_explicit_size: bool) -> bool {
    let url = url.trim();
    if has_explicit_size || url.is_empty() || url.eq_ignore_ascii_case("about:blank") {
        return true;
    }
    let url = url.to_ascii_lowercase();
    [
        "accounts.google.com",
        "oauth",
        "appleid.apple.com",
        "login.microsoftonline.com",
        "auth0.com",
        "/signin",
        "/authorize",
    ]
    .iter()
    .any(|flow| url.contains(flow))
}

fn to_wry_rect(b: Rect) -> wry::Rect {
    wry::Rect {
        position: LogicalPosition::new(f64::from(b.x), f64::from(b.y)).into(),
        size: LogicalSize::new(f64::from(b.width.max(1.0)), f64::from(b.height.max(1.0))).into(),
    }
}

fn other<E: std::fmt::Display>(e: E) -> EngineError {
    EngineError::Other(e.to_string())
}

/// Contexte partagé : un seul profil (cookies/sessions) et un seul environnement WebView2.
pub struct WebViewOptions<'a> {
    pub settings: &'a AppSettings,
    pub private: bool,
}

pub struct WebViewHub {
    context: WebContext,
    downloads_dir: PathBuf,
}

/// Nettoie un nom de fichier proposé : basename uniquement, sans caractères dangereux.
fn sanitize_filename(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = base
        .replace("..", "_")
        .chars()
        .map(|c| if c.is_control() || c == ':' { '_' } else { c })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').trim();
    if cleaned.is_empty() {
        "download".to_string()
    } else {
        cleaned.to_string()
    }
}

/// Chemin de destination sûr et unique dans `dir` (`nom (1).ext`, `nom (2).ext`…).
pub fn unique_download_path(dir: &Path, filename: &str) -> PathBuf {
    let name = sanitize_filename(filename);
    let first = dir.join(&name);
    if !first.exists() {
        return first;
    }
    let p = Path::new(&name);
    let stem = p
        .file_stem()
        .map_or_else(|| name.clone(), |s| s.to_string_lossy().into_owned());
    let ext = p.extension().map(|e| e.to_string_lossy().into_owned());
    let mut n: u32 = 1;
    loop {
        let candidate = match &ext {
            Some(e) => format!("{stem} ({n}).{e}"),
            None => format!("{stem} ({n})"),
        };
        let path = dir.join(candidate);
        if !path.exists() {
            return path;
        }
        n += 1;
    }
}

/// Script d'auto-remplissage (chaînes échappées en JSON : aucune injection possible).
pub fn build_autofill_script(username: &str, password: &str) -> String {
    let u = serde_json::to_string(username).unwrap_or_else(|_| "\"\"".into());
    let p = serde_json::to_string(password).unwrap_or_else(|_| "\"\"".into());
    format!("(function(){{var U={u},P={p};{AUTOFILL_SCRIPT}}})();")
}

const AUTOFILL_SCRIPT: &str = r#"
const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set;
const fillable = field => !field.matches(':disabled') && !field.readOnly &&
    field.getClientRects().length > 0 && getComputedStyle(field).visibility === 'visible';
const fill = (field, value) => {
    field.focus();
    setter.call(field, value);
    field.dispatchEvent(new Event('input', {bubbles:true}));
    field.dispatchEvent(new Event('change', {bubbles:true}));
};
const pw = Array.from(document.querySelectorAll('input[type=password]')).find(fillable);
const selectors = [
    'input[autocomplete~="username" i]',
    'input[type=email]',
    'input[name=identifier]',
    'input[name*=email i]',
    'input[name*=user i]',
    'input[type=text],input[type=tel],input:not([type])',
];
const findUsername = fields => {
    for (const selector of selectors) {
        const matches = fields.filter(field => field.matches(selector));
        const before = pw && matches.find(field =>
            field.compareDocumentPosition(pw) & Node.DOCUMENT_POSITION_FOLLOWING);
        if (before || matches.length) return before || matches[0];
    }
};
if (U) {
    const fields = Array.from(document.querySelectorAll('input')).filter(field =>
        ['text', 'email', 'tel'].includes(field.type) && fillable(field));
    const un = (pw?.form && findUsername(fields.filter(field => field.form === pw.form))) ||
        findUsername(fields);
    if (un) fill(un, U);
}
if (pw && P) fill(pw, P);
"#;

/// Script d'insertion de texte dans l'élément actif (texte échappé en JSON).
pub fn build_paste_script(text: &str) -> String {
    let t = serde_json::to_string(text).unwrap_or_else(|_| "\"\"".into());
    format!(
        "(function(){{var t={t},e=document.activeElement;if(!e)return;\
if(e.tagName==='INPUT'||e.tagName==='TEXTAREA'){{\
var p=e.tagName==='INPUT'?HTMLInputElement.prototype:HTMLTextAreaElement.prototype;\
var S=Object.getOwnPropertyDescriptor(p,'value').set;\
try{{e.setRangeText(t,e.selectionStart,e.selectionEnd,'end')}}catch(x){{S.call(e,(e.value||'')+t)}}\
S.call(e,e.value);\
e.dispatchEvent(new Event('input',{{bubbles:true}}))}}\
else if(e.isContentEditable){{document.execCommand('insertText',false,t)}}}})();"
    )
}

/// Script d'application des cookies importés via `document.cookie` (domaine courant).
pub fn build_inject_cookies_script(cookies: &[imagine_core::ImportedCookie]) -> String {
    fn clean(s: &str) -> String {
        s.chars()
            .filter(|c| !matches!(c, ';' | '\r' | '\n'))
            .collect()
    }
    let mut out = String::new();
    for c in cookies {
        let name = clean(&c.name);
        if name.trim().is_empty() {
            continue;
        }
        let path = clean(&c.path);
        let path = if path.is_empty() {
            "/".to_string()
        } else {
            path
        };
        let mut s = format!("{}={}; path={}", name, clean(&c.value), path);
        if c.expires_unix > 0 {
            s.push_str(&format!(
                "; max-age={}",
                c.expires_unix.saturating_sub(now_unix()).max(0)
            ));
        }
        if c.secure {
            s.push_str("; Secure");
        }
        let lit = serde_json::to_string(&s).unwrap_or_else(|_| "\"\"".into());
        out.push_str(&format!("try{{document.cookie={lit}}}catch(e){{}}\n"));
    }
    if out.is_empty() {
        return out;
    }
    format!("(function(){{\n{out}}})();")
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

impl WebViewHub {
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            context: WebContext::new(Some(data_dir)),
            downloads_dir: std::env::temp_dir(),
        }
    }

    #[cfg(target_os = "macos")]
    pub fn clear_browsing_data(&self) -> EngineResult<()> {
        use block2::RcBlock;
        use objc2::MainThreadMarker;
        use objc2_foundation::NSDate;
        use objc2_web_kit::WKWebsiteDataStore;

        let mtm = MainThreadMarker::new().ok_or_else(|| other("WebKit exige le thread principal"))?;
        // SAFETY: Le magasin persistant et les objets de la requête restent valides durant l'appel.
        unsafe {
            WKWebsiteDataStore::defaultDataStore(mtm).removeDataOfTypes_modifiedSince_completionHandler(
                &WKWebsiteDataStore::allWebsiteDataTypes(mtm),
                &NSDate::distantPast(),
                &RcBlock::new(|| {}),
            );
        }
        Ok(())
    }

    #[cfg(target_os = "windows")]
    pub fn temporary_profile_view(&mut self, window: &winit::window::Window) -> EngineResult<WebView> {
        WebViewBuilder::new_with_web_context(&mut self.context)
            .with_additional_browser_args(WINDOWS_BROWSER_ARGS)
            .with_visible(false)
            .build_as_child(window)
            .map_err(other)
    }

    /// Définit le dossier de destination des téléchargements.
    #[must_use]
    pub fn with_downloads_dir(mut self, dir: PathBuf) -> Self {
        self.downloads_dir = dir;
        self
    }

    pub fn create_tab(
        &mut self,
        tab: TabId,
        window: &winit::window::Window,
        initial_url: &str,
        bounds: Rect,
        options: WebViewOptions<'_>,
        event_tx: Sender<EngineEvent>,
    ) -> EngineResult<WebViewTabRenderer> {
        let WebViewOptions { settings, private } = options;
        #[cfg(not(target_os = "windows"))]
        let url = normalize_url(initial_url)?;
        #[cfg(target_os = "windows")]
        normalize_url(initial_url)?;
        let adblock_enabled = settings.adblock_enabled;
        let https_only = Rc::new(Cell::new(require_https(settings)));
        let nav_https_only = Rc::clone(&https_only);
        let popup_https_only = Rc::clone(&https_only);
        let pip_floating = Rc::new(Cell::new(false));
        let pip_ipc = Rc::clone(&pip_floating);
        let pip_load = Rc::clone(&pip_floating);

        let tx_ipc = event_tx.clone();
        let tx_title = event_tx.clone();
        let tx_load = event_tx.clone();
        let tx_nav = event_tx.clone();
        let tx_new = event_tx.clone();
        let tx_dl_start = event_tx.clone();
        let tx_dl_done = event_tx;
        let downloads_dir = self.downloads_dir.clone();

        let mut builder = WebViewBuilder::new_with_web_context(&mut self.context)
            .with_incognito(private)
            .with_bounds(to_wry_rect(bounds))
            .with_focused(false)
            .with_autoplay(false)
            .with_devtools(true)
            .with_initialization_script_for_main_only(build_init_script(false), false)
            .with_initialization_script_for_main_only(document_preferences(settings.font_size, settings.do_not_track), true)
            .with_ipc_handler(move |req| {
                if let Some(msg) = parse_ipc_message(req.body()) {
                    if msg == IpcMessage::Pip(PipAction::Exit) {
                        pip_ipc.set(false);
                    }
                    let _ = tx_ipc.send(msg.into_event(tab));
                }
            })
            .with_document_title_changed_handler(move |title| {
                if !title.trim().is_empty() && title != "about:blank" {
                    let _ = tx_title.send(EngineEvent::TitleChanged { tab, title });
                }
            })
            .with_on_page_load_handler(move |ev, url| {
                let noisy = is_subframe_or_noise_url(&url);
                match ev {
                    PageLoadEvent::Started => {
                        if !noisy {
                            pip_load.set(false);
                            let _ =
                                tx_load.send(EngineEvent::LoadStateChanged { tab, loading: true });
                        }
                    }
                    PageLoadEvent::Finished => {
                        let _ = tx_load.send(EngineEvent::LoadStateChanged {
                            tab,
                            loading: false,
                        });
                    }
                }
                if !noisy {
                    let _ = tx_load.send(EngineEvent::UrlChanged { tab, url });
                }
            })
            .with_navigation_handler(move |url| {
                if nav_https_only.get() {
                    if let Some(url) = secure_url(&url) {
                        let _ = tx_nav.send(EngineEvent::SecureNavigationRequested { tab, url });
                        return false;
                    }
                }
                if adblock_enabled && is_blocked_tracker_url(&url) {
                    return false;
                }
                if !is_subframe_or_noise_url(&url) {
                    let _ = tx_nav.send(EngineEvent::UrlChanged { tab, url });
                }
                true
            })
            .with_download_started_handler(move |url, path| {
                let suggested = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let dest = unique_download_path(&downloads_dir, &suggested);
                if let Some(parent) = dest.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                *path = dest.clone();
                let _ = tx_dl_start.send(EngineEvent::DownloadStarted {
                    tab,
                    url,
                    path: dest.to_string_lossy().into_owned(),
                });
                true
            })
            .with_download_completed_handler(move |url, path, success| {
                let _ = tx_dl_done.send(EngineEvent::DownloadCompleted {
                    tab,
                    url,
                    path: path
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    success,
                });
            })
            .with_new_window_req_handler(move |url, features| {
                if popup_https_only.get() {
                    if let Some(url) = secure_url(&url) {
                        let _ = tx_new.send(EngineEvent::NewWindowRequested { tab, url });
                        return NewWindowResponse::Deny;
                    }
                }
                if should_allow_popup(&url, features.size.is_some()) {
                    return NewWindowResponse::Allow;
                }
                if url.starts_with("http://") || url.starts_with("https://") {
                    let _ = tx_new.send(EngineEvent::NewWindowRequested { tab, url });
                }
                NewWindowResponse::Deny
            });

        if adblock_enabled {
            builder = builder.with_initialization_script(adblock::build_adblock_script());
        }

        #[cfg(target_os = "macos")]
        {
            builder = builder
                .with_user_agent(MACOS_UA)
                .with_background_throttling(wry::BackgroundThrottlingPolicy::Suspend);
        }
        #[cfg(target_os = "windows")]
        {
            builder = builder.with_additional_browser_args(WINDOWS_BROWSER_ARGS);
        }

        let webview = builder.build_as_child(window).map_err(other)?;
        #[cfg(target_os = "macos")]
        let pending_navigation = if adblock_enabled {
            macos_ram::attach_content_blocker(&webview)
        } else {
            macos_ram::PendingNavigation::default()
        };
        let mut renderer = WebViewTabRenderer {
            webview,
            #[cfg(target_os = "windows")]
            private,
            https_only,
            font_size: settings.font_size,
            do_not_track: settings.do_not_track,
            #[cfg(target_os = "macos")]
            cookie_rules: Rc::new(Default::default()),
            bounds,
            bounds_dirty: false,
            visible: true,
            content_fullscreen: false,
            pip_floating,
            #[cfg(target_os = "macos")]
            saved_masks_to_bounds: None,
            #[cfg(target_os = "windows")]
            native_pip_rounded: false,
            #[cfg(target_os = "windows")]
            native_pip_rgn_key: None,
            throttled: false,
            loading: true,
            pending_scroll: None,
            #[cfg(target_os = "macos")]
            pending_navigation,
            #[cfg(target_os = "macos")]
            reattach_view: None,
        };
        renderer.apply_preferences(settings);
        #[cfg(not(target_os = "windows"))]
        renderer.load_url(&url)?;

        Ok(renderer)
    }
}

fn require_https(settings: &AppSettings) -> bool {
    settings.always_https || settings.safe_browsing == SafeBrowsingMode::Enhanced
}

fn secure_url(raw: &str) -> Option<String> {
    let mut url = url::Url::parse(raw).ok()?;
    if url.scheme() != "http" {
        return None;
    }
    match url.host()? {
        url::Host::Domain(host) if host == "localhost" || host.ends_with(".localhost") => return None,
        url::Host::Ipv4(ip) if ip.is_loopback() => return None,
        url::Host::Ipv6(ip) if ip.is_loopback() => return None,
        _ => {}
    }
    url.set_scheme("https").ok()?;
    Some(url.into())
}

fn document_preferences(font: FontSizeSetting, do_not_track: bool) -> String {
    let px = match font {
        FontSizeSetting::Small => 13,
        FontSizeSetting::Medium => 0,
        FontSizeSetting::Large => 19,
        FontSizeSetting::VeryLarge => 22,
    };
    format!(r#"(() => {{
        const apply = () => {{
            const id = 'imagine-font-size';
            let style = document.getElementById(id);
            if ({px} === 0) {{ style?.remove(); return; }}
            if (!style) {{
                style = document.createElement('style');
                style.id = id;
                document.documentElement.append(style);
            }}
            style.textContent = 'html {{ font-size: {px}px !important }}';
        }};
        if (document.documentElement) apply();
        else document.addEventListener('DOMContentLoaded', apply, {{once: true}});
        Object.defineProperty(navigator, 'doNotTrack', {{value: {dnt}, configurable: true}});
    }})();"#, dnt = if do_not_track { "'1'" } else { "null" })
}

#[cfg(target_os = "macos")]
#[derive(Default)]
struct CookieRules {
    enabled: Cell<bool>,
    compiling: Cell<bool>,
    rule: std::cell::RefCell<Option<objc2::rc::Retained<objc2_web_kit::WKContentRuleList>>>,
}

#[cfg(target_os = "macos")]
impl CookieRules {
    fn apply(self: &Rc<Self>, webview: &WebView, enabled: bool) {
        use block2::RcBlock;
        use objc2::rc::{Retained, Weak};
        use objc2::MainThreadMarker;
        use objc2_foundation::{NSError, NSString};
        use objc2_web_kit::{WKContentRuleList, WKContentRuleListStore};
        use wry::WebViewExtMacOS;

        if self.enabled.replace(enabled) == enabled {
            return;
        }
        let manager = webview.manager();
        if let Some(rule) = self.rule.borrow().as_ref() {
            // SAFETY: Le contrôleur et la liste sont retenus, sur le thread principal.
            unsafe {
                if enabled { manager.addContentRuleList(rule) } else { manager.removeContentRuleList(rule) }
            }
            return;
        }
        let Some(mtm) = MainThreadMarker::new().filter(|_| enabled && !self.compiling.replace(true)) else { return };
        let weak_rules = Rc::downgrade(self);
        let manager = Weak::from_retained(&manager);
        let callback = RcBlock::new(move |list: *mut WKContentRuleList, error: *mut NSError| {
            let (Some(rules), Some(manager)) = (weak_rules.upgrade(), manager.load()) else { return };
            rules.compiling.set(false);
            // SAFETY: WebKit fournit la liste et l'erreur pour la durée du callback.
            unsafe {
                if let Some(rule) = Retained::retain(list) {
                    if rules.enabled.get() { manager.addContentRuleList(&rule); }
                    rules.rule.replace(Some(rule));
                } else if let Some(error) = error.as_ref() {
                    tracing::warn!("règles cookies WebKit : {}", error.localizedDescription());
                }
            }
        });
        // SAFETY: Cette API WebKit s'exécute sur le thread principal et retient le bloc.
        unsafe {
            if let Some(store) = WKContentRuleListStore::defaultStore(mtm) {
                store.compileContentRuleListForIdentifier_encodedContentRuleList_completionHandler(
                    Some(&NSString::from_str("imagine-third-party-cookies")),
                    Some(&NSString::from_str(r#"[{"trigger":{"url-filter":".*","load-type":["third-party"]},"action":{"type":"block-cookies"}}]"#)),
                    Some(&callback),
                );
            } else {
                self.compiling.set(false);
            }
        }
    }
}

/// Ajoute `https://` si aucun schéma n'est présent et valide l'URL.
pub fn normalize_url(input: &str) -> EngineResult<String> {
    let s = input.trim();
    if s.is_empty() {
        return Err(EngineError::InvalidUrl(input.to_string()));
    }
    let candidate = if s.contains("://") || s.starts_with("about:") || s.starts_with("data:") {
        s.to_string()
    } else {
        format!("https://{s}")
    };
    url::Url::parse(&candidate)
        .map(|u| u.to_string())
        .map_err(|_| EngineError::InvalidUrl(input.to_string()))
}

/// Script de restauration du scroll (valeur bornée et finie).
fn scroll_script(y: f64) -> Option<String> {
    (y.is_finite() && y > 1.0).then(|| format!("window.scrollTo(0, {});", y.round()))
}

const EXIT_FULLSCREEN_SCRIPT: &str = r#"(function() {
    try {
        if (document.fullscreenElement || document.webkitFullscreenElement) {
            const exit = document.exitFullscreen || document.webkitExitFullscreen;
            if (typeof exit === 'function') Promise.resolve(exit.call(document)).catch(() => {});
        }
    } catch (_) {}
    for (const video of document.querySelectorAll('video')) {
        try {
            if (video.webkitDisplayingFullscreen && typeof video.webkitExitFullscreen === 'function') {
                video.webkitExitFullscreen();
            }
        } catch (_) {}
    }
})();"#;

pub struct WebViewTabRenderer {
    webview: WebView,
    #[cfg(target_os = "windows")]
    private: bool,
    https_only: Rc<Cell<bool>>,
    font_size: FontSizeSetting,
    do_not_track: bool,
    #[cfg(target_os = "macos")]
    cookie_rules: Rc<CookieRules>,
    bounds: Rect,
    bounds_dirty: bool,
    visible: bool,
    content_fullscreen: bool,
    pip_floating: Rc<Cell<bool>>,
    // L'IPC et la navigation peuvent remettre `pip_floating` à zéro avant la remise en page.
    #[cfg(target_os = "macos")]
    saved_masks_to_bounds: Option<bool>,
    #[cfg(target_os = "windows")]
    native_pip_rounded: bool,
    #[cfg(target_os = "windows")]
    native_pip_rgn_key: Option<(i32, i32, i32)>,
    throttled: bool,
    loading: bool,
    pending_scroll: Option<f64>,
    #[cfg(target_os = "macos")]
    pending_navigation: macos_ram::PendingNavigation,
    #[cfg(target_os = "macos")]
    reattach_view: Option<macos_ram::ReattachView>,
}

impl WebViewTabRenderer {
    pub fn apply_preferences(&mut self, settings: &AppSettings) {
        self.https_only.set(require_https(settings));
        let changed = self.font_size != settings.font_size || self.do_not_track != settings.do_not_track;
        self.font_size = settings.font_size;
        self.do_not_track = settings.do_not_track;
        if changed {
            if let Err(e) = self.eval(&document_preferences(self.font_size, self.do_not_track)) {
                tracing::warn!("préférences de page : {e}");
            }
        }
        #[cfg(target_os = "macos")]
        {
            use wry::WebViewExtMacOS;
            // SAFETY: Les préférences sont celles de la WebView, sur le thread principal.
            unsafe {
                self.webview.webview().configuration().preferences()
                    .setFraudulentWebsiteWarningEnabled(settings.safe_browsing != SafeBrowsingMode::Off);
            }
            self.cookie_rules.apply(&self.webview, settings.block_third_party_cookies);
        }
    }

    #[cfg(target_os = "windows")]
    pub fn is_private(&self) -> bool {
        self.private
    }

    pub fn native_view(&self) -> &WebView {
        &self.webview
    }

    pub fn is_throttled(&self) -> bool {
        self.throttled
    }

    pub fn set_content_fullscreen(&mut self, active: bool) {
        if self.content_fullscreen == active {
            return;
        }
        self.content_fullscreen = active;
        #[cfg(target_os = "macos")]
        if !active && self.reattach_view.is_none() {
            self.bounds_dirty = true;
            let _ = self.set_bounds(self.bounds);
        }
    }

    pub fn is_content_fullscreen(&self) -> bool {
        self.content_fullscreen
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    pub fn reparent(&mut self, window: &winit::window::Window) -> EngineResult<()> {
        // La fermeture de rattachement référence encore l'ancienne fenêtre.
        #[cfg(target_os = "macos")]
        self.resume()?;

        let handle = window.window_handle().map_err(other)?;
        match handle.as_raw() {
            #[cfg(target_os = "macos")]
            RawWindowHandle::AppKit(handle) => {
                use objc2::{rc::Retained, ClassType, MainThreadMarker};
                use objc2_web_kit::WKWebView;
                use wry::WebViewExtMacOS;

                type NSView = <WKWebView as ClassType>::Super;

                let _mtm =
                    MainThreadMarker::new().ok_or_else(|| other("thread principal requis"))?;
                // SAFETY: le handle winit référence une NSView valide sur le thread principal.
                let view = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
                let ns_window = view.window().ok_or_else(|| other("NSView sans fenêtre"))?;
                WebViewExtMacOS::reparent(&self.webview, Retained::as_ptr(&ns_window).cast_mut())
                    .map_err(other)?;
            }
            #[cfg(target_os = "windows")]
            RawWindowHandle::Win32(handle) => {
                WebViewExtWindows::reparent(&self.webview, handle.hwnd.get()).map_err(other)?;
            }
            _ => return Err(EngineError::Unsupported("reparent")),
        }
        // Des bornes identiques doivent être recalculées dans la fenêtre de destination.
        self.bounds_dirty = true;
        self.visible = false;
        let _ = self.webview.set_visible(false);
        Ok(())
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    pub fn reparent(&mut self, _window: &winit::window::Window) -> EngineResult<()> {
        Err(EngineError::Unsupported("reparent"))
    }

    /// À appeler quand la page a fini de charger : applique le scroll en attente.
    pub fn on_load_finished(&mut self) -> EngineResult<()> {
        self.eval(&document_preferences(self.font_size, self.do_not_track))?;
        self.loading = false;
        if let Some(y) = self.pending_scroll.take() {
            self.restore_scroll(y)?;
        }
        Ok(())
    }

    fn eval(&self, js: &str) -> EngineResult<()> {
        self.webview.evaluate_script(js).map_err(other)
    }

    #[cfg(target_os = "macos")]
    fn sync_native_pip_mask(&mut self, floating: bool) {
        use wry::WebViewExtMacOS;

        if !floating && self.saved_masks_to_bounds.is_none() {
            return;
        }
        let view = self.webview.webview();
        if floating {
            view.setWantsLayer(true);
        }
        if let Some(layer) = view.layer() {
            if floating {
                self.saved_masks_to_bounds.get_or_insert_with(|| layer.masksToBounds());
                layer.setCornerRadius(PIP_CORNER_RADIUS);
                layer.setMasksToBounds(true);
            } else {
                layer.setCornerRadius(0.0);
                layer.setMasksToBounds(self.saved_masks_to_bounds.take().unwrap_or(false));
            }
        }
    }

    #[cfg(target_os = "windows")]
    fn sync_native_pip_mask(&mut self, floating: bool) {
        use std::ptr::null_mut;
        use windows_sys::Win32::Foundation::RECT;
        use windows_sys::Win32::Graphics::Gdi::{CreateRoundRectRgn, DeleteObject, SetWindowRgn};
        use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
        use windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect;

        let hwnd = WebViewExtWindows::hwnd(&self.webview).0;
        // SAFETY: HWND enfant vivant sur le thread de la WebView. SetWindowRgn
        // prend possession de la région uniquement en cas de succès.
        unsafe {
            if !floating {
                if self.native_pip_rounded && SetWindowRgn(hwnd, null_mut(), 1) != 0 {
                    self.native_pip_rounded = false;
                    self.native_pip_rgn_key = None;
                }
                return;
            }

            let mut rect = RECT::default();
            if GetClientRect(hwnd, &mut rect) == 0 {
                return;
            }
            let width = rect.right - rect.left;
            let height = rect.bottom - rect.top;
            if width <= 0 || height <= 0 {
                return;
            }

            let dpi = GetDpiForWindow(hwnd);
            let scale = f64::from(if dpi == 0 { 96 } else { dpi }) / 96.0;
            let diameter = pip_region_diameter(width, height, scale);
            let key = (width, height, diameter);
            if self.native_pip_rgn_key == Some(key) {
                return;
            }
            let region = CreateRoundRectRgn(0, 0, width, height, diameter, diameter);
            if !region.is_null() {
                if SetWindowRgn(hwnd, region, 1) == 0 {
                    DeleteObject(region);
                    self.native_pip_rgn_key = None;
                } else {
                    self.native_pip_rounded = true;
                    self.native_pip_rgn_key = Some(key);
                }
            }
        }
    }

    fn load_url(&self, url: &str) -> EngineResult<()> {
        let secure = self.https_only.get().then(|| secure_url(url)).flatten();
        let url = secure.as_deref().unwrap_or(url);
        #[cfg(target_os = "macos")]
        if self.do_not_track && (url.starts_with("https://") || url.starts_with("http://")) {
            self.pending_navigation.cancel();
            let mut headers = wry::http::HeaderMap::new();
            headers.insert("dnt", wry::http::HeaderValue::from_static("1"));
            return self.webview.load_url_with_headers(url, headers).map_err(other);
        }
        #[cfg(target_os = "macos")]
        if self.pending_navigation.defer(url)? {
            return Ok(());
        }
        self.webview.load_url(url).map_err(other)
    }
}

impl TabRenderer for WebViewTabRenderer {
    fn kind(&self) -> EngineKind {
        EngineKind::WebView
    }

    fn composition(&self) -> Composition {
        Composition::ChildView
    }

    fn navigate(&mut self, req: NavRequest) -> EngineResult<()> {
        let url = normalize_url(&req.url)?;
        self.loading = true;
        self.load_url(&url)
    }

    fn go_back(&mut self) -> EngineResult<()> {
        self.eval("window.history.back();")
    }

    fn go_forward(&mut self) -> EngineResult<()> {
        self.eval("window.history.forward();")
    }

    fn reload(&mut self) -> EngineResult<()> {
        self.eval("window.location.reload();")
    }

    fn print_page(&mut self) -> EngineResult<()> {
        self.eval("window.print();")
    }

    fn open_devtools(&mut self) -> EngineResult<()> {
        self.webview.open_devtools();
        Ok(())
    }

    fn toggle_devtools(&mut self) -> EngineResult<bool> {
        if self.webview.is_devtools_open() {
            self.webview.close_devtools();
            Ok(false)
        } else {
            self.open_devtools()?;
            Ok(true)
        }
    }

    fn stop(&mut self) -> EngineResult<()> {
        #[cfg(target_os = "macos")]
        if self.pending_navigation.cancel() {
            self.loading = false;
        }
        self.eval("window.stop();")
    }

    fn set_bounds(&mut self, bounds: Rect) -> EngineResult<()> {
        if self.bounds_dirty || bounds != self.bounds {
            #[cfg(target_os = "macos")]
            if self.content_fullscreen || self.reattach_view.is_some() {
                self.bounds = bounds;
                self.bounds_dirty = true;
                return Ok(());
            }
            self.webview.set_bounds(to_wry_rect(bounds)).map_err(other)?;
            self.bounds = bounds;
            self.bounds_dirty = false;
        }
        #[cfg(target_os = "windows")]
        if self.pip_floating.get() {
            self.sync_native_pip_mask(true);
        }
        Ok(())
    }

    fn set_visible(&mut self, visible: bool) -> EngineResult<()> {
        #[cfg(target_os = "macos")]
        if visible && self.reattach_view.is_some() {
            self.resume()?;
        }
        if visible == self.visible {
            return Ok(());
        }
        self.webview.set_visible(visible).map_err(other)?;
        self.visible = visible;
        Ok(())
    }

    fn raise_to_top(&self) {
        #[cfg(target_os = "macos")]
        {
            use objc2_app_kit::{NSView, NSWindowOrderingMode};
            use wry::WebViewExtMacOS;

            let view = self.webview.webview();
            let view: &NSView = &view;
            // SAFETY: La hiérarchie AppKit est consultée sur son thread principal.
            if let Some(parent) = unsafe { view.superview() } {
                if parent.subviews().lastObject().is_some_and(|last| std::ptr::eq(&*last, view)) {
                    return;
                }
                parent.addSubview_positioned_relativeTo(view, NSWindowOrderingMode::Above, None);
            }
        }
        #[cfg(target_os = "windows")]
        {
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                GetWindow, SetWindowPos, GW_HWNDPREV, HWND_TOP, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
            };

            let controller = self.webview.controller();
            let mut parent = Default::default();
            // SAFETY: Le contrôleur vit sur le thread de la WebView. Le handle est
            // utilisé immédiatement, et SetWindowPos échoue si la fenêtre n'existe plus.
            unsafe {
                if controller.ParentWindow(&mut parent).is_ok() && !parent.0.is_null() {
                    if GetWindow(parent.0, GW_HWNDPREV).is_null() {
                        return;
                    }
                    SetWindowPos(
                        parent.0,
                        HWND_TOP,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                }
            }
        }
    }

    fn set_pip_overlay(&mut self, floating: bool) {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        self.sync_native_pip_mask(floating);
        if self.pip_floating.get() == floating {
            return;
        }
        let script = if floating {
            "window.__imaginePip && window.__imaginePip.setFloating(true)"
        } else {
            "window.__imaginePip && window.__imaginePip.setFloating(false)"
        };
        match self.eval(script) {
            Ok(()) => self.pip_floating.set(floating),
            Err(e) => tracing::warn!("affichage de la vidéo PiP : {e}"),
        }
    }

    fn request_pip(&mut self) {
        if let Err(e) = self.eval("window.__imaginePip && window.__imaginePip.request()") {
            tracing::warn!("demande PiP : {e}");
        }
    }

    fn exit_pip(&mut self) {
        self.pip_floating.set(false);
        if let Err(e) = self.eval("window.__imaginePip && window.__imaginePip.exit()") {
            tracing::warn!("fermeture PiP : {e}");
        }
    }

    fn exit_fullscreen(&mut self) -> EngineResult<()> {
        self.eval(EXIT_FULLSCREEN_SCRIPT)
    }

    fn throttle(&mut self) -> EngineResult<ThrottleOutcome> {
        self.set_visible(false)?;
        self.throttled = true;
        #[cfg(target_os = "windows")]
        {
            let _ = self.webview.set_memory_usage_level(MemoryUsageLevel::Low);
            Ok(ThrottleOutcome::LowMemory)
        }
        #[cfg(target_os = "macos")]
        {
            if self.reattach_view.is_none() {
                macos_ram::pause_media(&self.webview);
                self.reattach_view = macos_ram::detach_inactive_view(&self.webview);
            }
            Ok(ThrottleOutcome::Suspended)
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            Ok(ThrottleOutcome::LowMemory)
        }
    }

    fn resume(&mut self) -> EngineResult<()> {
        // La visibilité est gérée par `set_visible` selon l'onglet actif.
        #[cfg(target_os = "windows")]
        let _ = self
            .webview
            .set_memory_usage_level(MemoryUsageLevel::Normal);
        #[cfg(target_os = "macos")]
        if let Some(reattach) = self.reattach_view.take() {
            reattach();
            self.bounds_dirty = true;
            self.set_bounds(self.bounds)?;
        }
        self.throttled = false;
        Ok(())
    }

    fn restore_scroll(&mut self, scroll_y: f64) -> EngineResult<()> {
        let Some(js) = scroll_script(scroll_y) else {
            return Ok(());
        };
        if self.loading {
            self.pending_scroll = Some(scroll_y);
            return Ok(());
        }
        self.eval(&js)
    }

    fn reader_document(&self) -> Option<&ReaderDocument> {
        None
    }

    fn set_zoom(&mut self, factor: f64) -> EngineResult<()> {
        let clamped = if factor.is_finite() {
            factor.clamp(0.5, 2.5)
        } else {
            1.0
        };
        self.webview.zoom(clamped).map_err(other)
    }

    fn find_in_page(&mut self, query: &str, forward: bool) -> EngineResult<()> {
        self.eval(&build_find_script(query, forward))
    }

    fn clear_find_in_page(&mut self) -> EngineResult<()> {
        self.eval(&build_clear_find_script())
    }

    fn autofill_credentials(&mut self, username: &str, password: &str) -> EngineResult<()> {
        self.eval(&build_autofill_script(username, password))
    }

    fn paste_text(&mut self, text: &str) -> EngineResult<()> {
        if text.is_empty() {
            return Ok(());
        }
        self.eval(&build_paste_script(text))
    }

    fn replace_spell_word(&mut self, replacement: &str) -> EngineResult<()> {
        let replacement = serde_json::to_string(replacement).map_err(other)?;
        self.webview.focus().map_err(other)?;
        self.eval(&format!("window.__imagineReplaceSpellWord?.({replacement});"))
    }

    fn inject_cookies(&mut self, cookies: &[imagine_core::ImportedCookie]) -> EngineResult<()> {
        let js = build_inject_cookies_script(cookies);
        if js.is_empty() {
            return Ok(());
        }
        self.eval(&js)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pip_region_diameter_scales_with_dpi_and_fits_the_client_rect() {
        for (scale, expected) in [(1.0, 24), (1.5, 36), (2.0, 48)] {
            assert_eq!(pip_region_diameter(384, 216, scale), expected);
        }
        assert_eq!(pip_region_diameter(20, 200, 2.0), 20);
        assert_eq!(pip_region_diameter(384, 16, 1.5), 16);
    }

    #[test]
    fn allows_native_popups_for_authentication_or_an_explicit_size() {
        for url in [
            "",
            " about:blank ",
            "https://accounts.google.com/gsi/select",
            "https://example.com/o/oauth2/start",
            "https://example.com/OAuth/start",
            "https://appleid.apple.com/auth",
            "https://login.microsoftonline.com/common/",
            "https://github.com/login/oauth/authorize",
            "https://discord.com/oauth2/authorize",
            "https://example.auth0.com/login",
            "https://example.com/signin",
            "https://example.com/authorize",
        ] {
            assert!(should_allow_popup(url, false), "{url}");
        }
        assert!(should_allow_popup("https://example.com/page", true));
        assert!(!should_allow_popup("https://example.com/page", false));
        assert!(!should_allow_popup(
            "https://github.com/rust-lang/rust",
            false
        ));
        assert!(!should_allow_popup("mailto:someone@example.com", false));
    }

    #[test]
    fn https_upgrade_handles_web_urls_and_preserves_local_development() {
        assert_eq!(secure_url("http://example.org/a?b=c#d").as_deref(), Some("https://example.org/a?b=c#d"));
        assert_eq!(secure_url("http://example.org:8080/a").as_deref(), Some("https://example.org:8080/a"));
        for url in ["https://example.org", "http://localhost:3000", "http://127.0.0.1",
            "http://[::1]:8080", "about:blank", "data:text/plain,bonjour"] {
            assert_eq!(secure_url(url), None, "{url}");
        }
    }

    #[test]
    fn privacy_and_font_preferences_control_the_document() {
        let config = document_preferences(FontSizeSetting::Large, true);
        assert!(config.contains("font-size: 19px !important"));
        assert!(config.contains("value: '1'"));
        let defaults = document_preferences(FontSizeSetting::Medium, false);
        assert!(defaults.contains("style?.remove()"));
        assert!(defaults.contains("value: null"));
    }

    #[test]
    fn normalizes_urls() {
        assert_eq!(
            normalize_url("example.com").unwrap(),
            "https://example.com/"
        );
        assert_eq!(
            normalize_url(" https://a.com/x ").unwrap(),
            "https://a.com/x"
        );
        assert!(normalize_url("").is_err());
        assert!(normalize_url("http://").is_err());
    }

    #[test]
    fn scroll_script_is_safe() {
        assert_eq!(
            scroll_script(250.4).as_deref(),
            Some("window.scrollTo(0, 250);")
        );
        assert!(scroll_script(0.5).is_none());
        assert!(scroll_script(f64::NAN).is_none());
        assert!(scroll_script(f64::INFINITY).is_none());
    }

    #[test]
    fn exit_fullscreen_script_handles_document_and_native_video() {
        let js = EXIT_FULLSCREEN_SCRIPT;
        assert!(js.contains("if (document.fullscreenElement || document.webkitFullscreenElement)"));
        assert!(js.contains("document.exitFullscreen || document.webkitExitFullscreen"));
        assert!(js.contains("Promise.resolve(exit.call(document)).catch(() => {})"));
        assert!(js.contains("document.querySelectorAll('video')"));
        assert!(js.contains("video.webkitDisplayingFullscreen"));
        assert!(js.contains("typeof video.webkitExitFullscreen === 'function'"));
        assert!(js.contains("video.webkitExitFullscreen();"));
    }

    #[test]
    fn autofill_script_escapes() {
        let js = build_autofill_script("a\"b\n</script>", "p\\'\"; alert(1);//");
        assert!(js.contains(r#"var U="a\"b\n</script>""#));
        assert!(js.contains(r#"P="p\\'\"; alert(1);//""#));
        assert!(js.contains("getOwnPropertyDescriptor(HTMLInputElement.prototype,'value')"));
        assert!(js.contains("'input'") && js.contains("'change'"));
        assert!(!js.contains("a\"b\n<"));
    }

    #[test]
    fn autofill_handles_independent_username_and_password_steps() {
        let js = build_autofill_script("user@example.com", "secret");
        let username = js.find("if (U) {").unwrap();
        let password = js.find("if (pw && P) fill(pw, P);").unwrap();
        assert!(!js[..username].contains("if (!pw)"));
        assert!(js[username..password].contains("findUsername(fields)"));
        assert!(js[username..password].contains("if (un) fill(un, U);"));
        assert!(js.contains("input[name=identifier]"));
        assert!(js.contains("Node.DOCUMENT_POSITION_FOLLOWING"));
    }

    #[test]
    fn paste_script_escapes() {
        let js = build_paste_script("a\"b\n</script>';alert(1)");
        assert!(js.contains(r#"t="a\"b\n</script>';alert(1)""#));
        assert!(js.contains("setRangeText") && js.contains("execCommand('insertText'"));
        assert!(js.contains("new Event('input',{bubbles:true})"));
    }

    #[test]
    fn inject_cookies_script_is_safe() {
        assert_eq!(build_inject_cookies_script(&[]), "");
        let c = imagine_core::ImportedCookie {
            domain: "a.com".into(),
            path: "/x".into(),
            name: "n;evil".into(),
            value: "v\r\nSet-Cookie: z;q".into(),
            secure: true,
            expires_unix: 0,
        };
        let js = build_inject_cookies_script(&[c]);
        assert!(js.contains("document.cookie="));
        assert!(js.contains("nevil=vSet-Cookie: zq; path=/x; Secure"));
        assert!(!js.contains("n;evil"));
        let plain = imagine_core::ImportedCookie {
            domain: String::new(),
            path: String::new(),
            name: "a".into(),
            value: "b".into(),
            secure: false,
            expires_unix: 0,
        };
        let js = build_inject_cookies_script(&[plain]);
        assert!(js.contains("a=b; path=/\"") && !js.contains("Secure"));
    }

    #[test]
    fn download_path_sanitized_and_numbered() {
        let dir = std::env::temp_dir().join(format!("imagine-dl-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = unique_download_path(&dir, "../../etc/passwd");
        assert_eq!(p, dir.join("passwd"));
        assert_eq!(unique_download_path(&dir, ""), dir.join("download"));
        assert_eq!(
            unique_download_path(&dir, "..\\..\\x.txt"),
            dir.join("x.txt")
        );
        std::fs::write(dir.join("a.txt"), b"1").unwrap();
        assert_eq!(unique_download_path(&dir, "a.txt"), dir.join("a (1).txt"));
        std::fs::write(dir.join("a (1).txt"), b"1").unwrap();
        assert_eq!(unique_download_path(&dir, "a.txt"), dir.join("a (2).txt"));
        std::fs::write(dir.join("noext"), b"1").unwrap();
        assert_eq!(unique_download_path(&dir, "noext"), dir.join("noext (1)"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wry_rect_clamps_size() {
        let r = to_wry_rect(Rect {
            x: 1.0,
            y: 2.0,
            width: 0.0,
            height: -5.0,
        });
        let s: LogicalSize<f64> = r.size.to_logical(1.0);
        assert_eq!((s.width, s.height), (1.0, 1.0));
    }
}
