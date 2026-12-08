//! Moteur WebView hybride (Option C) basé sur `wry` en mode `build_as_child`.

pub mod adblock;
pub mod find;
pub mod ipc;
pub mod macos_ram;

use std::path::{Path, PathBuf};

use crossbeam_channel::Sender;
use imagine_core::{EngineKind, TabId};
use imagine_engine::{
    Composition, EngineError, EngineEvent, EngineResult, NavRequest, ReaderDocument, Rect,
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
const WINDOWS_BROWSER_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,BackForwardCache,SpareRendererForSitePerProcess --disable-background-networking";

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
    format!(
        "(function(){{var U={u},P={p};\
var S=Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set;\
var vis=function(e){{return e.getClientRects().length>0}};\
var set=function(e,v){{e.focus();S.call(e,v);e.dispatchEvent(new Event('input',{{bubbles:true}}));e.dispatchEvent(new Event('change',{{bubbles:true}}))}};\
var pw=Array.prototype.filter.call(document.querySelectorAll('input[type=password]'),vis)[0];\
if(!pw)return;\
var f=pw.form||document,us=Array.prototype.filter.call(f.querySelectorAll('input'),function(e){{var t=(e.type||'text').toLowerCase();return vis(e)&&(t==='text'||t==='email'||t==='tel')}}),un=null;\
for(var i=0;i<us.length;i++){{if(us[i].compareDocumentPosition(pw)&4)un=us[i]}}\
if(un&&U)set(un,U);set(pw,P)}})();"
    )
}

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
        adblock_enabled: bool,
        event_tx: Sender<EngineEvent>,
    ) -> EngineResult<WebViewTabRenderer> {
        let url = normalize_url(initial_url)?;

        let tx_ipc = event_tx.clone();
        let tx_title = event_tx.clone();
        let tx_load = event_tx.clone();
        let tx_nav = event_tx.clone();
        let tx_new = event_tx.clone();
        let tx_dl_start = event_tx.clone();
        let tx_dl_done = event_tx;
        let downloads_dir = self.downloads_dir.clone();

        let mut builder = WebViewBuilder::new_with_web_context(&mut self.context)
            .with_bounds(to_wry_rect(bounds))
            .with_autoplay(false)
            .with_devtools(cfg!(debug_assertions))
            .with_initialization_script_for_main_only(build_init_script(false), false)
            .with_ipc_handler(move |req| {
                if let Some(msg) = parse_ipc_message(req.body()) {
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
        #[cfg(not(target_os = "macos"))]
        {
            builder = builder.with_url(&url);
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
        let renderer = WebViewTabRenderer {
            webview,
            bounds,
            bounds_dirty: false,
            visible: true,
            content_fullscreen: false,
            throttled: false,
            loading: true,
            pending_scroll: None,
            #[cfg(target_os = "macos")]
            pending_navigation,
            #[cfg(target_os = "macos")]
            reattach_view: None,
        };
        #[cfg(target_os = "macos")]
        renderer.load_url(&url)?;
        Ok(renderer)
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
    bounds: Rect,
    bounds_dirty: bool,
    visible: bool,
    content_fullscreen: bool,
    throttled: bool,
    loading: bool,
    pending_scroll: Option<f64>,
    #[cfg(target_os = "macos")]
    pending_navigation: macos_ram::PendingNavigation,
    #[cfg(target_os = "macos")]
    reattach_view: Option<macos_ram::ReattachView>,
}

impl WebViewTabRenderer {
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
        self.loading = false;
        if let Some(y) = self.pending_scroll.take() {
            self.restore_scroll(y)?;
        }
        Ok(())
    }

    fn eval(&self, js: &str) -> EngineResult<()> {
        self.webview.evaluate_script(js).map_err(other)
    }

    fn load_url(&self, url: &str) -> EngineResult<()> {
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

    fn stop(&mut self) -> EngineResult<()> {
        #[cfg(target_os = "macos")]
        if self.pending_navigation.cancel() {
            self.loading = false;
        }
        self.eval("window.stop();")
    }

    fn set_bounds(&mut self, bounds: Rect) -> EngineResult<()> {
        if !self.bounds_dirty && bounds == self.bounds {
            return Ok(());
        }
        #[cfg(target_os = "macos")]
        if self.content_fullscreen || self.reattach_view.is_some() {
            self.bounds = bounds;
            self.bounds_dirty = true;
            return Ok(());
        }
        self.webview
            .set_bounds(to_wry_rect(bounds))
            .map_err(other)?;
        self.bounds = bounds;
        self.bounds_dirty = false;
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
